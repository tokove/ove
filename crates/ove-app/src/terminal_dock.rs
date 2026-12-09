use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::vte::ansi::CursorShape;
use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ove_core::{SplitAxis, TerminalLayoutNode};
use ove_terminal::keymap::KeyModifiers;
use ove_terminal::{
    TerminalCellColor, TerminalMouseButton, TerminalRenderSnapshot, TerminalSession,
    TerminalThroughput, encode_bracketed_paste, encode_key, encode_mouse_event,
    extract_selected_text, is_plain_text_key, normalize_selection, word_bounds_at,
};

use crate::theme::{OvePalette, ove_icon};

const DEFAULT_TERMINAL_FONT_SIZE: f32 = 11.0;

/// Events emitted from an individual terminal pane up to the workbench.
#[derive(Debug, Clone)]
pub enum TerminalPaneEvent {
    Focused(u64),
    SplitRequested { pane_id: u64, axis: SplitAxis },
    CloseRequested(u64),
    FocusAdjacent { pane_id: u64, next: bool },
}

/// Interactive GPU-rendered terminal pane backed by `ove_terminal::TerminalSession`
/// (warm `#FAF9F5` canvas, `#D97757` focused dot, solid `#2D2A24` / hollow `#B8B2A6` cursor).
pub struct TerminalPaneView {
    pub pane_id: u64,
    cwd: PathBuf,
    cwd_label: String,
    shell_name: String,
    session: Option<TerminalSession>,
    spawn_error: Option<String>,
    snapshot: Option<TerminalRenderSnapshot>,
    throughput: TerminalThroughput,
    focus_handle: FocusHandle,
    palette: OvePalette,
    font_size: f32,
    dock_zoom: u16,
    selection: Option<((usize, usize), (usize, usize))>,
    selecting: bool,
    selection_click_only: bool,
    show_pane_menu: bool,
    ime_marked_text: Option<String>,
    last_grid_dims: Rc<Cell<(u16, u16, u16, u16)>>,
    grid_bounds: Rc<Cell<Bounds<Pixels>>>,
    cell_metrics: Rc<Cell<(f32, f32)>>,
}

impl EventEmitter<TerminalPaneEvent> for TerminalPaneView {}

impl Focusable for TerminalPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TerminalPaneView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.ime_marked_text.as_deref().unwrap_or("");
        let utf16: Vec<u16> = marked.encode_utf16().collect();
        let start = range.start.min(utf16.len());
        let end = range.end.min(utf16.len());
        *adjusted_range = Some(start..end);
        Some(String::from_utf16_lossy(&utf16[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .ime_marked_text
            .as_deref()
            .map(|s| s.encode_utf16().count())
            .unwrap_or(0);
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked_text
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| 0..s.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_marked_text.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = None;
        if !text.is_empty()
            && let Some(session) = self.session.as_ref()
        {
            self.selection = None;
            if self.snapshot.as_ref().is_some_and(|s| s.display_offset > 0) {
                session.scroll_to_bottom();
            }
            session.write_bytes(text.as_bytes().to_vec());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = if new_text.is_empty() {
            None
        } else {
            Some(new_text.to_string())
        };
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bounds = self.grid_bounds.get();
        let (cw, lh) = self.cell_metrics.get();
        let (row, col) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.cursor)
            .map(|c| (c.row, c.col))
            .unwrap_or((0, 0));
        let x = bounds.origin.x + px(cw * (col as f32));
        let y = bounds.origin.y + px(lh * (row as f32));
        Some(Bounds::new(
            point(x, y),
            size(px(cw.max(7.0)), px(lh.max(14.0))),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl TerminalPaneView {
    pub fn new(pane_id: u64, cwd: PathBuf, dock_zoom: u16, cx: &mut Context<Self>) -> Self {
        let cwd_label = compact_cwd(&cwd);
        let shell_name = ove_terminal::platform::default_shell_label().to_string();

        let (session, spawn_error, snapshot) =
            match TerminalSession::spawn(pane_id, cwd.clone(), 80, 24) {
                Ok(session) => {
                    let snap = session.snapshot();
                    (Some(session), None, Some(snap))
                }
                Err(err) => (None, Some(format!("{err:#}")), None),
            };

        Self {
            pane_id,
            cwd,
            cwd_label,
            shell_name,
            session,
            spawn_error,
            snapshot,
            throughput: TerminalThroughput::default(),
            focus_handle: cx.focus_handle(),
            palette: OvePalette::warm_paper(),
            font_size: DEFAULT_TERMINAL_FONT_SIZE,
            dock_zoom,
            selection: None,
            selecting: false,
            selection_click_only: false,
            show_pane_menu: false,
            ime_marked_text: None,
            last_grid_dims: Rc::new(Cell::new((80, 24, 7, 17))),
            grid_bounds: Rc::new(Cell::new(Bounds::default())),
            cell_metrics: Rc::new(Cell::new((7.0, 17.0))),
        }
    }

    /// Respawns a fresh shell session in the same working directory (used after a shell exits).
    pub fn restart_session(&mut self, cx: &mut Context<Self>) {
        self.shutdown();
        self.selection = None;
        self.selecting = false;
        self.selection_click_only = false;
        self.ime_marked_text = None;
        let (cols, rows, _, _) = self.last_grid_dims.get();
        match TerminalSession::spawn(self.pane_id, self.cwd.clone(), cols, rows) {
            Ok(session) => {
                self.snapshot = Some(session.snapshot());
                self.session = Some(session);
                self.spawn_error = None;
            }
            Err(err) => {
                self.session = None;
                self.snapshot = None;
                self.spawn_error = Some(format!("{err:#}"));
            }
        }
        cx.notify();
    }

    pub fn set_dock_scale(&mut self, percent: u16, cx: &mut Context<Self>) {
        if self.dock_zoom != percent {
            self.dock_zoom = percent;
            cx.notify();
        }
    }

    pub fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.as_ref() {
            session.scroll_to_bottom();
            self.snapshot = Some(session.snapshot());
            cx.notify();
        }
    }

    /// Consumes coalesced PTY wakeups at the workbench frame cadence (~60Hz max).
    pub fn poll_updates(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };

        let (cols, rows, cw, ch) = self.last_grid_dims.get();
        session.resize(cols, rows, cw, ch);

        self.throughput = session.sample_throughput();
        if session.take_dirty() {
            self.snapshot = Some(session.snapshot());
            cx.notify();
            return true;
        }
        false
    }

    pub fn throughput(&self) -> TerminalThroughput {
        self.throughput
    }

    pub fn shutdown(&mut self) {
        if let Some(session) = self.session.as_mut() {
            session.shutdown();
        }
        self.session = None;
    }

    fn point_to_cell(&self, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let bounds = self.grid_bounds.get();
        let (cw, lh) = self.cell_metrics.get();
        if cw <= 0.0
            || lh <= 0.0
            || f32::from(bounds.size.width) <= 0.0
            || f32::from(bounds.size.height) <= 0.0
        {
            return None;
        }
        let max_cols = self
            .snapshot
            .as_ref()
            .map(|s| s.cols)
            .unwrap_or_else(|| self.last_grid_dims.get().0 as usize)
            .max(1);
        let max_rows = self
            .snapshot
            .as_ref()
            .map(|s| s.screen_lines)
            .unwrap_or_else(|| self.last_grid_dims.get().1 as usize)
            .max(1);

        let dx = (f32::from(pos.x - bounds.origin.x)).max(0.0);
        let dy = (f32::from(pos.y - bounds.origin.y)).max(0.0);
        let col = ((dx / cw).floor() as usize).min(max_cols - 1);
        let row = ((dy / lh).floor() as usize).min(max_rows - 1);
        Some((row, col))
    }

    fn modifiers_from_gpui(mods: &Modifiers) -> KeyModifiers {
        KeyModifiers {
            control: mods.control,
            alt: mods.alt,
            shift: mods.shift,
        }
    }

    fn copy_selection_to_clipboard(&self, cx: &mut Context<Self>) -> bool {
        let (Some((a, b)), Some(snap)) = (self.selection, self.snapshot.as_ref()) else {
            return false;
        };
        let text = extract_selected_text(snap, a, b);
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            self.selection = None;
            if self.snapshot.as_ref().is_some_and(|s| s.display_offset > 0) {
                session.scroll_to_bottom();
            }
            let bracketed = self.snapshot.as_ref().is_some_and(|s| s.bracketed_paste);
            session.write_bytes(encode_bracketed_paste(&text, bracketed));
            cx.notify();
        }
    }

    fn handle_grid_mouse_down(
        &mut self,
        button: MouseButton,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_pane_menu = false;
        window.focus(&self.focus_handle, cx);
        cx.emit(TerminalPaneEvent::Focused(self.pane_id));

        let Some(cell) = self.point_to_cell(event.position) else {
            cx.notify();
            return;
        };

        // Hold Shift to bypass application mouse reporting and perform local text selection.
        let forward_mouse = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.mouse_mode && !event.modifiers.shift);
        if forward_mouse {
            if let (Some(session), Some(snap)) = (self.session.as_ref(), self.snapshot.as_ref()) {
                let btn = match button {
                    MouseButton::Left => Some(TerminalMouseButton::Left),
                    MouseButton::Middle => Some(TerminalMouseButton::Middle),
                    MouseButton::Right => Some(TerminalMouseButton::Right),
                    _ => None,
                };
                if let Some(btn) = btn
                    && let Some(bytes) = encode_mouse_event(
                        btn,
                        cell.1,
                        cell.0,
                        true,
                        false,
                        Self::modifiers_from_gpui(&event.modifiers),
                        snap.sgr_mouse,
                    )
                {
                    session.write_bytes(bytes);
                    cx.stop_propagation();
                }
            }
            cx.notify();
            return;
        }

        match button {
            MouseButton::Left => {
                if event.click_count >= 2 {
                    if let Some(snap) = self.snapshot.as_ref() {
                        self.selection = word_bounds_at(snap, cell.0, cell.1);
                    }
                    self.selecting = false;
                    self.selection_click_only = false;
                } else {
                    self.selection = Some((cell, cell));
                    self.selecting = true;
                    self.selection_click_only = true;
                }
                cx.stop_propagation();
            }
            MouseButton::Middle => {
                self.paste_from_clipboard(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
        cx.notify();
    }

    fn handle_grid_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cell) = self.point_to_cell(event.position) else {
            return;
        };

        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            if let Some((anchor, _)) = self.selection {
                if cell != anchor {
                    self.selection_click_only = false;
                }
                self.selection = Some((anchor, cell));
                cx.notify();
            }
            return;
        }

        if let (Some(session), Some(snap)) = (self.session.as_ref(), self.snapshot.as_ref())
            && snap.mouse_mode
            && !event.modifiers.shift
            && (snap.mouse_motion || (snap.mouse_drag && event.pressed_button.is_some()))
        {
            let btn = match event.pressed_button {
                Some(MouseButton::Middle) => TerminalMouseButton::Middle,
                Some(MouseButton::Right) => TerminalMouseButton::Right,
                _ => TerminalMouseButton::Left,
            };
            if let Some(bytes) = encode_mouse_event(
                btn,
                cell.1,
                cell.0,
                true,
                true,
                Self::modifiers_from_gpui(&event.modifiers),
                snap.sgr_mouse,
            ) {
                session.write_bytes(bytes);
            }
        }
    }

    fn handle_grid_mouse_up(
        &mut self,
        button: MouseButton,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if button == MouseButton::Left && self.selecting {
            self.selecting = false;
            if self.selection_click_only {
                self.selection = None;
            }
            self.selection_click_only = false;
            cx.notify();
        }

        if let (Some(session), Some(snap), Some(cell)) = (
            self.session.as_ref(),
            self.snapshot.as_ref(),
            self.point_to_cell(event.position),
        ) && snap.mouse_mode
            && !event.modifiers.shift
        {
            let btn = match button {
                MouseButton::Left => Some(TerminalMouseButton::Left),
                MouseButton::Middle => Some(TerminalMouseButton::Middle),
                MouseButton::Right => Some(TerminalMouseButton::Right),
                _ => None,
            };
            if let Some(btn) = btn
                && let Some(bytes) = encode_mouse_event(
                    btn,
                    cell.1,
                    cell.0,
                    false,
                    false,
                    Self::modifiers_from_gpui(&event.modifiers),
                    snap.sgr_mouse,
                )
            {
                session.write_bytes(bytes);
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = KeyModifiers {
            control: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
        };

        if !mods.control && !mods.alt && ks.key.as_str() == "escape" && self.show_pane_menu {
            self.show_pane_menu = false;
            cx.notify();
            cx.stop_propagation();
            return;
        }

        // While an IME preedit composition is active, let plain/navigation keys flow to the IME.
        if self.ime_marked_text.is_some() && !mods.control && !mods.alt {
            return;
        }

        // Terminal pane management & clipboard shortcuts (work even if shell exited):
        // - Ctrl+Shift+D -> Split Right (Horizontal)
        // - Ctrl+Shift+E -> Split Down (Vertical)
        // - Ctrl+Shift+W -> Close current pane
        // - Ctrl+Shift+] / Ctrl+Shift+[ -> Focus next / previous terminal pane
        // - Ctrl+Shift+C -> Copy selected terminal text
        if mods.control && mods.shift && !mods.alt {
            if ks.key.eq_ignore_ascii_case("d") {
                cx.emit(TerminalPaneEvent::SplitRequested {
                    pane_id: self.pane_id,
                    axis: SplitAxis::Horizontal,
                });
                cx.stop_propagation();
                return;
            }
            if ks.key.eq_ignore_ascii_case("e") {
                cx.emit(TerminalPaneEvent::SplitRequested {
                    pane_id: self.pane_id,
                    axis: SplitAxis::Vertical,
                });
                cx.stop_propagation();
                return;
            }
            if ks.key.eq_ignore_ascii_case("w") {
                cx.emit(TerminalPaneEvent::CloseRequested(self.pane_id));
                cx.stop_propagation();
                return;
            }
            if ks.key == "]" || ks.key == "}" {
                cx.emit(TerminalPaneEvent::FocusAdjacent {
                    pane_id: self.pane_id,
                    next: true,
                });
                cx.stop_propagation();
                return;
            }
            if ks.key == "[" || ks.key == "{" {
                cx.emit(TerminalPaneEvent::FocusAdjacent {
                    pane_id: self.pane_id,
                    next: false,
                });
                cx.stop_propagation();
                return;
            }
            if ks.key.eq_ignore_ascii_case("c") {
                if self.copy_selection_to_clipboard(cx) {
                    cx.stop_propagation();
                }
                return;
            }
        }

        // Terminal font zoom: Ctrl+= / Ctrl+- / Ctrl+0.
        if mods.control && !mods.alt {
            if matches!(ks.key.as_str(), "=" | "+") {
                self.font_size = (self.font_size + 1.0).min(24.0);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if ks.key == "-" {
                self.font_size = (self.font_size - 1.0).max(8.0);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if ks.key == "0" && !mods.shift {
                self.font_size = DEFAULT_TERMINAL_FONT_SIZE;
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        // Ctrl+Shift+V -> Bracketed paste into PTY.
        if mods.control && mods.shift && ks.key.eq_ignore_ascii_case("v") {
            self.paste_from_clipboard(cx);
            cx.stop_propagation();
            return;
        }

        // Allow global workbench focus/search/save/split/tab shortcuts to bubble.
        if mods.control && !mods.alt {
            if ks.key.as_str() == "\\" || ks.key.as_str() == "tab" {
                return;
            }
            if !mods.shift && matches!(ks.key.as_str(), "1" | "2" | "3" | "k" | "p" | "s") {
                return;
            }
        }

        // Let plain printable text (and space) propagate through GPUI's native IME /
        // `EntityInputHandler::replace_text_in_range` so ASCII and CJK IME never double-type.
        if is_plain_text_key(&ks.key, ks.key_char.as_deref(), mods) {
            return;
        }

        let Some(session) = self.session.as_ref() else {
            return;
        };
        let app_cursor = self.snapshot.as_ref().is_some_and(|s| s.app_cursor);
        if let Some(bytes) = encode_key(&ks.key, ks.key_char.as_deref(), mods, app_cursor) {
            self.selection = None;
            if self.snapshot.as_ref().is_some_and(|s| s.display_offset > 0) {
                session.scroll_to_bottom();
            }
            session.write_bytes(bytes);
            cx.stop_propagation();
        }
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let (_, lh) = self.cell_metrics.get();
        let delta_lines = match event.delta {
            ScrollDelta::Lines(point) => (point.y * 3.0).round() as i32,
            ScrollDelta::Pixels(point) => (f32::from(point.y) / lh.max(12.0)).round() as i32,
        };
        if delta_lines == 0 {
            return;
        }

        if let Some(snap) = self.snapshot.as_ref()
            && snap.mouse_mode
            && !event.modifiers.shift
            && let Some(cell) = self.point_to_cell(event.position)
        {
            let btn = if delta_lines > 0 {
                TerminalMouseButton::WheelUp
            } else {
                TerminalMouseButton::WheelDown
            };
            let steps = delta_lines.unsigned_abs().min(5);
            for _ in 0..steps {
                if let Some(bytes) = encode_mouse_event(
                    btn,
                    cell.1,
                    cell.0,
                    true,
                    false,
                    Self::modifiers_from_gpui(&event.modifiers),
                    snap.sgr_mouse,
                ) {
                    session.write_bytes(bytes);
                }
            }
            cx.stop_propagation();
            return;
        }

        session.scroll_lines(delta_lines);
        self.snapshot = Some(session.snapshot());
        cx.notify();
        cx.stop_propagation();
    }
}

impl Drop for TerminalPaneView {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Render for TerminalPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let is_focused = self.focus_handle.is_focused(window);
        let pane_id = self.pane_id;
        let alt_screen = self.snapshot.as_ref().is_some_and(|s| s.alt_screen);
        let exited = self.snapshot.as_ref().is_some_and(|s| s.exited);
        let display_offset = self.snapshot.as_ref().map(|s| s.display_offset).unwrap_or(0);

        let snapshot_for_paint = self.snapshot.clone();
        let selection_for_paint = self.selection;
        let ime_preedit = self.ime_marked_text.clone();
        let last_grid_dims = self.last_grid_dims.clone();
        let grid_bounds = self.grid_bounds.clone();
        let cell_metrics = self.cell_metrics.clone();
        let dock_scale = f32::from(self.dock_zoom) / 100.0;
        let font_size = self.font_size * dock_scale;
        let scaled = |value| px(value * dock_scale);
        let focus_for_click = self.focus_handle.clone();
        let focus_for_ime = self.focus_handle.clone();
        let pane_entity = cx.entity();

        let meta_text = if alt_screen {
            format!("{} · TUI", self.cwd_label)
        } else if exited {
            format!("{} · exited", self.cwd_label)
        } else {
            self.cwd_label.clone()
        };

        div()
            .id(("terminal-pane", pane_id))
            .key_context("OveTerminal")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    window.focus(&focus_for_click, cx);
                    cx.emit(TerminalPaneEvent::Focused(this.pane_id));
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            // Pane header: fixed `⋯` menu on the right; title truncates gracefully in narrow panes
            .child({
                let full_title = format!("{} · {}", self.shell_name, meta_text);
                let title_tip = full_title.clone();
                let menu_open = self.show_pane_menu;
                div()
                    .h(scaled(24.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .w_full()
                    .overflow_hidden()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .bg(p.bg)
                    .child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .flex_none()
                            .bg(if exited || self.spawn_error.is_some() {
                                p.red
                            } else if is_focused {
                                p.accent
                            } else {
                                p.dim
                            }),
                    )
                    .child(
                        div()
                            .id(("term-pane-title", pane_id))
                            .flex_1()
                            .min_w_0()
                            .text_size(scaled(11.5))
                            .font_weight(if is_focused {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_focused { p.text } else { p.muted })
                            .truncate()
                            .tooltip(move |window, cx| {
                                Tooltip::new(title_tip.clone()).build(window, cx)
                            })
                            .child(full_title),
                    )
                    .when(display_offset > 0, |hdr| {
                        hdr.child(
                            div()
                                .id(("term-scroll-bottom", pane_id))
                                .flex_none()
                                .px(px(5.))
                                .h(px(18.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .bg(p.accent_soft)
                                .text_size(scaled(10.5))
                                .text_color(p.accent2)
                                .flex()
                                .items_center()
                                .hover(move |s| s.bg(p.hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scroll_to_bottom(cx);
                                }))
                                .child(format!("↑ {display_offset}")),
                        )
                    })
                    .child(
                        div()
                            .id(("term-pane-menu-btn", pane_id))
                            .w(px(22.))
                            .h(px(20.))
                            .flex_none()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if menu_open {
                                p.hover
                            } else {
                                rgba(0x00000000).into()
                            })
                            .hover(move |s| s.bg(p.hover))
                            .tooltip(|window, cx| Tooltip::new("Pane actions").build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_pane_menu = !this.show_pane_menu;
                                cx.notify();
                            }))
                            .child(ove_icon(IconName::Ellipsis, 12.5, p.muted)),
                    )
            })
            // Per-pane `⋯` action menu (vertical stack stays legible and unclipped even in narrow panes)
            .when(self.show_pane_menu, |col| {
                let show_restart = exited || self.spawn_error.is_some();
                col.child(
                    div()
                        .id(("term-pane-menu", pane_id))
                        .w_full()
                        .flex_none()
                        .px(px(6.))
                        .py(px(4.))
                        .bg(p.panel)
                        .border_y_1()
                        .border_color(p.border)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            pane_menu_row(
                                ("term-menu-split-h", pane_id),
                                IconName::Columns2,
                                "Split Right",
                                p.text,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_pane_menu = false;
                                cx.emit(TerminalPaneEvent::SplitRequested {
                                    pane_id: this.pane_id,
                                    axis: SplitAxis::Horizontal,
                                });
                                cx.notify();
                            })),
                        )
                        .child(
                            pane_menu_row(
                                ("term-menu-split-v", pane_id),
                                IconName::Rows2,
                                "Split Down",
                                p.text,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_pane_menu = false;
                                cx.emit(TerminalPaneEvent::SplitRequested {
                                    pane_id: this.pane_id,
                                    axis: SplitAxis::Vertical,
                                });
                                cx.notify();
                            })),
                        )
                        .when(show_restart, |menu| {
                            menu.child(
                                pane_menu_row(
                                    ("term-menu-restart", pane_id),
                                    IconName::RefreshCw,
                                    "Restart Terminal",
                                    p.text,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_pane_menu = false;
                                    this.restart_session(cx);
                                })),
                            )
                        })
                        .child(
                            pane_menu_row(
                                ("term-menu-close", pane_id),
                                IconName::X,
                                "Close Pane",
                                p.red,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_pane_menu = false;
                                cx.emit(TerminalPaneEvent::CloseRequested(this.pane_id));
                                cx.notify();
                            })),
                        ),
                )
            })
            // Terminal viewport: padding 2px 10px 8px, bg `#FAF9F5`
            .child(if let Some(err) = &self.spawn_error {
                div()
                    .flex_1()
                    .px(px(10.))
                    .py(px(6.))
                    .text_xs()
                    .text_color(p.red)
                    .child(format!("Failed to start terminal session: {err}"))
                    .into_any_element()
            } else {
                div()
                    .id(("terminal-viewport", pane_id))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pt(px(2.))
                    .px(px(10.))
                    .pb(px(8.))
                    .bg(p.bg)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_down(MouseButton::Left, event, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_down(MouseButton::Middle, event, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_down(MouseButton::Right, event, window, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(Self::handle_grid_mouse_move))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_up(MouseButton::Left, event, window, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_up(MouseButton::Middle, event, window, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Right,
                        cx.listener(|this, event, window, cx| {
                            this.handle_grid_mouse_up(MouseButton::Right, event, window, cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |_bounds, _window, _cx| (),
                            move |bounds, (), window, cx| {
                                window.handle_input(
                                    &focus_for_ime,
                                    ElementInputHandler::new(bounds, pane_entity.clone()),
                                    cx,
                                );
                                paint_terminal_grid(
                                    bounds,
                                    snapshot_for_paint.as_ref(),
                                    selection_for_paint,
                                    ime_preedit.as_deref(),
                                    is_focused,
                                    font_size,
                                    p,
                                    &last_grid_dims,
                                    &grid_bounds,
                                    &cell_metrics,
                                    window,
                                    cx,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            })
    }
}

fn pane_menu_row(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    color: Hsla,
    p: OvePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .h(px(24.))
        .px(px(6.))
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(11.5))
        .text_color(color)
        .hover(move |s| s.bg(p.hover))
        .child(ove_icon(icon, 12., color))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

#[allow(clippy::too_many_arguments)]
fn paint_terminal_grid(
    bounds: Bounds<Pixels>,
    snapshot: Option<&TerminalRenderSnapshot>,
    selection: Option<((usize, usize), (usize, usize))>,
    ime_preedit: Option<&str>,
    is_focused: bool,
    font_size_f32: f32,
    palette: OvePalette,
    last_grid_dims: &Cell<(u16, u16, u16, u16)>,
    grid_bounds: &Cell<Bounds<Pixels>>,
    cell_metrics: &Cell<(f32, f32)>,
    window: &mut Window,
    cx: &mut App,
) {
    let font_size = px(font_size_f32);
    let line_height_f32 = (font_size_f32 * 1.54).round().max(12.0);
    let line_height = px(line_height_f32);

    let mono_font = Font {
        #[cfg(target_os = "windows")]
        family: "Cascadia Mono".into(),
        #[cfg(not(target_os = "windows"))]
        family: "monospace".into(),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            "Cascadia Code".to_string(),
            "JetBrains Mono".to_string(),
            "Consolas".to_string(),
            "Microsoft YaHei UI".to_string(),
            "NSimSun".to_string(),
            "DejaVu Sans Mono".to_string(),
        ])),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    };

    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&mono_font);
    let cell_width = text_system
        .advance(font_id, font_size, 'm')
        .map(|s| s.width)
        .unwrap_or(px((font_size_f32 * 0.62).max(6.0)))
        .max(px(5.));

    let cw_f32 = f32::from(cell_width);
    grid_bounds.set(bounds);
    cell_metrics.set((cw_f32, line_height_f32));

    let cols = ((f32::from(bounds.size.width) / cw_f32).floor() as u16).max(12);
    let rows = ((f32::from(bounds.size.height) / line_height_f32).floor() as u16).max(3);
    last_grid_dims.set((
        cols,
        rows,
        cw_f32.round() as u16,
        line_height_f32.round() as u16,
    ));

    let Some(snap) = snapshot else {
        return;
    };

    let norm_sel = selection.map(|(a, b)| normalize_selection(a, b));

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for (row_idx, row) in snap.rows.iter().enumerate() {
            let y = bounds.origin.y + line_height * (row_idx as f32);
            if y >= bounds.bottom() {
                break;
            }

            for run in &row.runs {
                let x = bounds.origin.x + cell_width * (run.start_col as f32);
                let run_width = cell_width * (run.col_span as f32);

                if !run.bg.is_default_bg {
                    window.paint_quad(fill(
                        Bounds::new(point(x, y), size(run_width, line_height)),
                        cell_to_hsla(run.bg, false),
                    ));
                }

                if run.text.is_empty() || run.text.chars().all(|c| c == ' ') {
                    if run.underline {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(x, y + line_height - px(2.)),
                                size(run_width, px(1.)),
                            ),
                            cell_to_hsla(run.fg, run.dim),
                        ));
                    }
                    continue;
                }

                let mut run_font = mono_font.clone();
                if run.bold {
                    run_font.weight = FontWeight::SEMIBOLD;
                }
                if run.italic {
                    run_font.style = FontStyle::Italic;
                }

                let fg = cell_to_hsla(run.fg, run.dim);
                let text_run = TextRun {
                    len: run.text.len(),
                    font: run_font,
                    color: fg,
                    background_color: None,
                    underline: run.underline.then_some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(fg),
                        wavy: false,
                    }),
                    strikethrough: None,
                };

                // Wide cells (e.g. CJK / full-width glyphs) are isolated as 1-char runs anchored
                // at exact `start_col * cell_width`; skip `force_width` for them so GPUI never
                // compresses a 2-column CJK glyph into a 1-column slot.
                let forced_width = (!run.is_wide).then_some(cell_width);
                let shaped = window.text_system().shape_line(
                    SharedString::from(run.text.clone()),
                    font_size,
                    &[text_run],
                    forced_width,
                );
                let _ = shaped.paint(
                    point(x, y),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }

            // Warm terracotta translucent selection highlight overlay
            if let Some(((s_row, s_col), (e_row, e_col))) = norm_sel
                && row_idx >= s_row
                && row_idx <= e_row
            {
                let c0 = if row_idx == s_row { s_col } else { 0 };
                let c1 = if row_idx == e_row {
                    e_col.min(snap.cols.saturating_sub(1))
                } else {
                    snap.cols.saturating_sub(1)
                };
                if c1 >= c0 {
                    let sx = bounds.origin.x + cell_width * (c0 as f32);
                    let sw = cell_width * ((c1 - c0 + 1) as f32);
                    window.paint_quad(fill(
                        Bounds::new(point(sx, y), size(sw, line_height)),
                        rgba(0xD9775740),
                    ));
                }
            }
        }

        // Terminal cursor: solid block (#2D2A24) when focused, hollow outline (#B8B2A6) when unfocused
        if let Some(cursor) = snap.cursor
            && cursor.visible
            && snap.display_offset == 0
        {
            let cx_pos = bounds.origin.x + cell_width * (cursor.col as f32);
            let cy_pos = bounds.origin.y + line_height * (cursor.row as f32) + px(1.5);
            let cursor_h = (line_height - px(3.)).max(px(10.));

            if is_focused {
                let cursor_bounds = match cursor.shape {
                    CursorShape::Beam => Bounds::new(point(cx_pos, cy_pos), size(px(2.), cursor_h)),
                    CursorShape::Underline => Bounds::new(
                        point(cx_pos, cy_pos + cursor_h - px(2.)),
                        size(cell_width, px(2.)),
                    ),
                    _ => Bounds::new(point(cx_pos, cy_pos), size(cell_width, cursor_h)),
                };
                let fill_color =
                    if matches!(cursor.shape, CursorShape::Block | CursorShape::HollowBlock) {
                        rgba(0x2D2A24CC).into()
                    } else {
                        palette.term_cursor_solid
                    };
                window.paint_quad(fill(cursor_bounds, fill_color));
            } else {
                window.paint_quad(outline(
                    Bounds::new(point(cx_pos, cy_pos), size(cell_width, cursor_h)),
                    palette.term_cursor_hollow,
                    BorderStyle::Solid,
                ));
            }

            // Inline underlined IME composition preedit right at the terminal cursor
            if is_focused
                && let Some(preedit) = ime_preedit
                && !preedit.is_empty()
            {
                let py = bounds.origin.y + line_height * (cursor.row as f32);
                let preedit_run = TextRun {
                    len: preedit.len(),
                    font: mono_font.clone(),
                    color: palette.text,
                    background_color: None,
                    underline: Some(UnderlineStyle {
                        thickness: px(1.5),
                        color: Some(palette.accent),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(preedit.to_string()),
                    font_size,
                    &[preedit_run],
                    None,
                );
                let bg_w = shaped.width.max(cell_width) + px(4.);
                window.paint_quad(fill(
                    Bounds::new(point(cx_pos, py), size(bg_w, line_height)),
                    palette.panel,
                ));
                let _ = shaped.paint(
                    point(cx_pos + px(2.), py),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    });
}

fn cell_to_hsla(c: TerminalCellColor, dim: bool) -> Hsla {
    let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
    let mut color: Hsla = rgb(hex).into();
    if dim {
        color.a = 0.65;
    }
    color
}

fn compact_cwd(path: &PathBuf) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return "~".to_string();
        }
        return format!("~/{rel_str}");
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub(crate) fn compute_split_first_px(avail: f32, ratio: f32, min_pane: f32) -> f32 {
    let r = ratio.clamp(0.15, 0.85);
    let max_first = (avail - min_pane).max(min_pane);
    (avail * r).clamp(min_pane, max_first)
}

/// Recursively renders the terminal split tree using GPUI Kit's `h_resizable` / `v_resizable`
/// with crisp 1px dividers, applying and persisting each split node's ratio.
#[allow(clippy::too_many_arguments)]
pub fn render_terminal_split_tree(
    node: &TerminalLayoutNode,
    panes: &HashMap<u64, Entity<TerminalPaneView>>,
    path_tag: String,
    path: Vec<bool>,
    avail_w: f32,
    avail_h: f32,
    workspace_gen: u64,
    on_ratio_change: Arc<dyn Fn(&[bool], f32, &mut App)>,
) -> AnyElement {
    match node {
        TerminalLayoutNode::Leaf { pane_id } => {
            if let Some(pane) = panes.get(pane_id) {
                div().size_full().child(pane.clone()).into_any_element()
            } else {
                div().size_full().into_any_element()
            }
        }
        TerminalLayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let mut left_path = path.clone();
            left_path.push(false);
            let mut right_path = path.clone();
            right_path.push(true);

            let (first_px, first_dims, second_dims) = match axis {
                SplitAxis::Horizontal => {
                    let w0 = compute_split_first_px(avail_w, *ratio, 80.0);
                    let w1 = (avail_w - w0).max(80.0);
                    (w0, (w0, avail_h), (w1, avail_h))
                }
                SplitAxis::Vertical => {
                    let h0 = compute_split_first_px(avail_h, *ratio, 80.0);
                    let h1 = (avail_h - h0).max(80.0);
                    (h0, (avail_w, h0), (avail_w, h1))
                }
            };

            let left_el = render_terminal_split_tree(
                first,
                panes,
                format!("{path_tag}-0"),
                left_path,
                first_dims.0,
                first_dims.1,
                workspace_gen,
                on_ratio_change.clone(),
            );
            let right_el = render_terminal_split_tree(
                second,
                panes,
                format!("{path_tag}-1"),
                right_path,
                second_dims.0,
                second_dims.1,
                workspace_gen,
                on_ratio_change.clone(),
            );

            let group = match axis {
                SplitAxis::Horizontal => h_resizable(SharedString::from(format!(
                    "term-h-{workspace_gen}-{path_tag}"
                ))),
                SplitAxis::Vertical => v_resizable(SharedString::from(format!(
                    "term-v-{workspace_gen}-{path_tag}"
                ))),
            };

            let path_for_cb = path;
            let cb = on_ratio_change;
            group
                .on_resize(move |state, _window, cx| {
                    let sizes = state.read(cx).sizes();
                    if sizes.len() >= 2 {
                        let s0 = f32::from(sizes[0]);
                        let s1 = f32::from(sizes[1]);
                        let total = s0 + s1;
                        if total > 1.0 {
                            cb(&path_for_cb, s0 / total, cx);
                        }
                    }
                })
                .child(
                    resizable_panel()
                        .size(px(first_px))
                        .size_range(px(80.)..px(2000.))
                        .child(left_el),
                )
                .child(
                    resizable_panel()
                        .size_range(px(80.)..px(2000.))
                        .child(right_el),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::compute_split_first_px;

    #[::core::prelude::v1::test]
    fn split_first_px_honors_saved_ratio_within_container_bounds() {
        assert!((compute_split_first_px(600.0, 0.3, 80.0) - 180.0).abs() < 0.01);
        assert!((compute_split_first_px(600.0, 0.7, 80.0) - 420.0).abs() < 0.01);
        assert!((compute_split_first_px(200.0, 0.1, 80.0) - 80.0).abs() < 0.01);
        assert!((compute_split_first_px(200.0, 0.95, 80.0) - 120.0).abs() < 0.01);
    }
}
