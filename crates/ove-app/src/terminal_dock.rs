use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::vte::ansi::CursorShape;
use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::*;
use ove_core::{SplitAxis, TerminalLayoutNode};
use ove_terminal::keymap::KeyModifiers;
use ove_terminal::{
    TerminalCellColor, TerminalRenderSnapshot, TerminalSession, TerminalThroughput,
    encode_bracketed_paste, encode_key,
};

use crate::theme::{OvePalette, ove_icon};

/// Events emitted from an individual terminal pane up to the workbench.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum TerminalPaneEvent {
    Focused(u64),
    SplitRequested { pane_id: u64, axis: SplitAxis },
    CloseRequested(u64),
}

/// Interactive GPU-rendered terminal pane backed by `ove_terminal::TerminalSession`
/// (warm `#FAF9F5` canvas, `#D97757` focused dot, solid `#2D2A24` / hollow `#B8B2A6` cursor).
pub struct TerminalPaneView {
    pub pane_id: u64,
    cwd_label: String,
    shell_name: String,
    session: Option<TerminalSession>,
    spawn_error: Option<String>,
    snapshot: Option<TerminalRenderSnapshot>,
    throughput: TerminalThroughput,
    focus_handle: FocusHandle,
    palette: OvePalette,
    font_size: f32,
    last_grid_dims: Rc<Cell<(u16, u16, u16, u16)>>,
}

impl EventEmitter<TerminalPaneEvent> for TerminalPaneView {}

impl Focusable for TerminalPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalPaneView {
    pub fn new(pane_id: u64, cwd: PathBuf, cx: &mut Context<Self>) -> Self {
        let cwd_label = compact_cwd(&cwd);
        let shell_name = ove_terminal::platform::default_shell_label().to_string();

        let (session, spawn_error, snapshot) = match TerminalSession::spawn(pane_id, cwd, 80, 24) {
            Ok(session) => {
                let snap = session.snapshot();
                (Some(session), None, Some(snap))
            }
            Err(err) => (None, Some(format!("{err:#}")), None),
        };

        Self {
            pane_id,
            cwd_label,
            shell_name,
            session,
            spawn_error,
            snapshot,
            throughput: TerminalThroughput::default(),
            focus_handle: cx.focus_handle(),
            palette: OvePalette::warm_paper(),
            font_size: 11.0,
            last_grid_dims: Rc::new(Cell::new((80, 24, 7, 17))),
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

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.as_ref() else {
            return;
        };

        let ks = &event.keystroke;
        let mods = KeyModifiers {
            control: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
        };

        // tmux-style pane split & close shortcuts:
        // - Ctrl+Shift+D -> Split Right (Horizontal)
        // - Ctrl+Shift+E -> Split Down (Vertical)
        // - Ctrl+Shift+W -> Close current pane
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
        }

        // Ctrl+Shift+V -> Bracketed paste into PTY.
        if mods.control && mods.shift && ks.key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                let bracketed = self.snapshot.as_ref().is_some_and(|s| s.bracketed_paste);
                session.write_bytes(encode_bracketed_paste(&text, bracketed));
                cx.stop_propagation();
            }
            return;
        }

        // Allow global workbench focus/search/save/split shortcuts to bubble.
        if mods.control && !mods.alt {
            if ks.key.as_str() == "\\" {
                return;
            }
            if !mods.shift && matches!(ks.key.as_str(), "1" | "2" | "3" | "k" | "p" | "s") {
                return;
            }
        }

        let app_cursor = self.snapshot.as_ref().is_some_and(|s| s.app_cursor);
        if let Some(bytes) = encode_key(&ks.key, ks.key_char.as_deref(), mods, app_cursor) {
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
        let delta_lines = match event.delta {
            ScrollDelta::Lines(point) => (point.y * 3.0).round() as i32,
            ScrollDelta::Pixels(point) => (f32::from(point.y) / 17.0).round() as i32,
        };
        if delta_lines != 0 {
            session.scroll_lines(delta_lines);
            self.snapshot = Some(session.snapshot());
            cx.notify();
            cx.stop_propagation();
        }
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
        let rate = self.throughput.approx_lines_per_sec;

        let snapshot_for_paint = self.snapshot.clone();
        let last_grid_dims = self.last_grid_dims.clone();
        let font_size = self.font_size;
        let focus_for_click = self.focus_handle.clone();
        let meta_text = if rate > 0 {
            format!("{} · {rate}/s", self.cwd_label)
        } else if alt_screen {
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
            // Pane header: height 24px, padding 0 6px 0 10px, 6px focus dot + bold shell + cwd + close
            .child(
                div()
                    .h(px(24.))
                    .pl(px(10.))
                    .pr(px(6.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .bg(p.bg)
                    .child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .flex_none()
                            .bg(if exited {
                                p.red
                            } else if is_focused {
                                p.accent
                            } else {
                                p.dim
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_focused { p.text } else { p.muted })
                            .child(self.shell_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(if is_focused { p.muted } else { p.dim })
                            .truncate()
                            .child(meta_text),
                    )
                    // Per-pane tmux-style split right / split down / close controls
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                pane_icon_btn(("term-split-h", pane_id), IconName::Columns2, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.emit(TerminalPaneEvent::SplitRequested {
                                            pane_id: this.pane_id,
                                            axis: SplitAxis::Horizontal,
                                        });
                                    })),
                            )
                            .child(
                                pane_icon_btn(("term-split-v", pane_id), IconName::Rows2, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.emit(TerminalPaneEvent::SplitRequested {
                                            pane_id: this.pane_id,
                                            axis: SplitAxis::Vertical,
                                        });
                                    })),
                            )
                            .child(
                                pane_icon_btn(("term-close", pane_id), IconName::X, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.emit(TerminalPaneEvent::CloseRequested(this.pane_id));
                                    })),
                            ),
                    ),
            )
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
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pt(px(2.))
                    .px(px(10.))
                    .pb(px(8.))
                    .bg(p.bg)
                    .child(
                        canvas(
                            move |_bounds, _window, _cx| (),
                            move |bounds, (), window, cx| {
                                paint_terminal_grid(
                                    bounds,
                                    snapshot_for_paint.as_ref(),
                                    is_focused,
                                    font_size,
                                    p,
                                    &last_grid_dims,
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

fn pane_icon_btn(id: impl Into<ElementId>, icon: IconName, p: OvePalette) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(20.))
        .h(px(20.))
        .rounded(px(5.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(p.hover))
        .child(ove_icon(icon, 11.5, p.muted))
}

#[allow(clippy::too_many_arguments)]
fn paint_terminal_grid(
    bounds: Bounds<Pixels>,
    snapshot: Option<&TerminalRenderSnapshot>,
    is_focused: bool,
    font_size_f32: f32,
    palette: OvePalette,
    last_grid_dims: &Cell<(u16, u16, u16, u16)>,
    window: &mut Window,
    cx: &mut App,
) {
    let font_size = px(font_size_f32);
    let line_height = px(17.0);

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
        .unwrap_or(px(7.0))
        .max(px(6.));

    let cols = ((f32::from(bounds.size.width) / f32::from(cell_width)).floor() as u16).max(12);
    let rows = ((f32::from(bounds.size.height) / f32::from(line_height)).floor() as u16).max(3);
    last_grid_dims.set((
        cols,
        rows,
        f32::from(cell_width).round() as u16,
        f32::from(line_height).round() as u16,
    ));

    let Some(snap) = snapshot else {
        return;
    };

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
        }

        // Terminal cursor: solid block (#2D2A24) when focused, hollow outline (#B8B2A6) when unfocused
        if let Some(cursor) = snap.cursor
            && cursor.visible
            && snap.display_offset == 0
        {
            let cx_pos = bounds.origin.x + cell_width * (cursor.col as f32);
            let cy_pos = bounds.origin.y + line_height * (cursor.row as f32) + px(1.5);
            let cursor_h = (line_height - px(3.)).max(px(12.));

            if is_focused {
                let cursor_bounds = match cursor.shape {
                    CursorShape::Beam => Bounds::new(point(cx_pos, cy_pos), size(px(2.), cursor_h)),
                    CursorShape::Underline => Bounds::new(
                        point(cx_pos, cy_pos + cursor_h - px(2.)),
                        size(cell_width, px(2.)),
                    ),
                    _ => Bounds::new(point(cx_pos, cy_pos), size(cell_width, cursor_h)),
                };
                let fill_color = if matches!(cursor.shape, CursorShape::Block | CursorShape::HollowBlock) {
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

/// Recursively renders the terminal split tree using GPUI Kit's `h_resizable` / `v_resizable`
/// with crisp 1px dividers, applying and persisting each split node's ratio.
pub fn render_terminal_split_tree(
    node: &TerminalLayoutNode,
    panes: &HashMap<u64, Entity<TerminalPaneView>>,
    path_tag: String,
    path: Vec<bool>,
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

            let left_el = render_terminal_split_tree(
                first,
                panes,
                format!("{path_tag}-0"),
                left_path,
                on_ratio_change.clone(),
            );
            let right_el = render_terminal_split_tree(
                second,
                panes,
                format!("{path_tag}-1"),
                right_path,
                on_ratio_change.clone(),
            );

            let r = ratio.clamp(0.15, 0.85);
            let group = match axis {
                SplitAxis::Horizontal => h_resizable(SharedString::from(format!("term-h-{path_tag}"))),
                SplitAxis::Vertical => v_resizable(SharedString::from(format!("term-v-{path_tag}"))),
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
                        .size(px(r * 1000.))
                        .size_range(px(80.)..px(2000.))
                        .child(left_el),
                )
                .child(
                    resizable_panel()
                        .size(px((1.0 - r) * 1000.))
                        .size_range(px(80.)..px(2000.))
                        .child(right_el),
                )
                .into_any_element()
        }
    }
}
