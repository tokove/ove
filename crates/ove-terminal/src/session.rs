use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{self, EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use anyhow::{Context, Result};
use parking_lot::Mutex;

use crate::platform::{ProcessCleanupGuard, build_tty_options, default_shell_label};

/// Resolved RGB color for terminal rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCellColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub is_default_bg: bool,
}

impl TerminalCellColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r,
            g,
            b,
            is_default_bg: false,
        }
    }

    pub const fn default_bg(r: u8, g: u8, b: u8) -> Self {
        Self {
            r,
            g,
            b,
            is_default_bg: true,
        }
    }
}

/// A contiguous styled text span inside a single terminal row.
/// Narrow 1-column runs are merged horizontally for fast shaping; wide 2-column cells
/// (e.g. CJK / full-width glyphs) are emitted individually (`is_wide = true`) so each
/// wide glyph anchors at its exact grid column without overlapping adjacent ASCII text.
#[derive(Debug, Clone)]
pub struct TerminalRenderRun {
    pub start_col: usize,
    pub col_span: usize,
    pub is_wide: bool,
    pub text: String,
    pub fg: TerminalCellColor,
    pub bg: TerminalCellColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub dim: bool,
}

#[derive(Debug, Clone)]
pub struct TerminalRenderRow {
    pub runs: Vec<TerminalRenderRun>,
}

#[derive(Debug, Clone, Copy)]
pub struct TerminalCursor {
    pub row: usize,
    pub col: usize,
    pub shape: CursorShape,
    pub visible: bool,
}

/// Immutable snapshot of the visible terminal grid extracted under a brief `FairMutex` lock.
#[derive(Debug, Clone)]
pub struct TerminalRenderSnapshot {
    pub rows: Vec<TerminalRenderRow>,
    pub cols: usize,
    pub screen_lines: usize,
    pub display_offset: usize,
    pub cursor: Option<TerminalCursor>,
    pub alt_screen: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: bool,
    pub mouse_motion: bool,
    pub mouse_drag: bool,
    pub sgr_mouse: bool,
    pub title: String,
    pub exited: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalThroughput {
    pub wakeups_total: u64,
    pub wakeups_coalesced: u64,
    pub approx_lines_per_sec: u64,
}

struct TermSize {
    cols: usize,
    lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

struct SessionSharedState {
    dirty: AtomicBool,
    wakeups_total: AtomicU64,
    wakeups_coalesced: AtomicU64,
    wakeups_window_count: AtomicU64,
    last_rate_tick: Mutex<Instant>,
    approx_lines_per_sec: AtomicU64,
    title: Mutex<String>,
    exited: AtomicBool,
    pty_write_tx: Mutex<Option<EventLoopSender>>,
}

#[derive(Clone)]
pub struct OveEventProxy {
    shared: Arc<SessionSharedState>,
}

impl EventListener for OveEventProxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                self.shared.wakeups_total.fetch_add(1, Ordering::Relaxed);
                self.shared
                    .wakeups_window_count
                    .fetch_add(1, Ordering::Relaxed);
                // Coalesce burst wakeups: if already dirty, UI will consume all queued lines
                // in a single frame without queuing duplicate repaints.
                if self.shared.dirty.swap(true, Ordering::AcqRel) {
                    self.shared
                        .wakeups_coalesced
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
            Event::Title(title) => {
                *self.shared.title.lock() = title;
                self.shared.dirty.store(true, Ordering::Release);
            }
            Event::ResetTitle => {
                *self.shared.title.lock() = default_shell_label().to_string();
                self.shared.dirty.store(true, Ordering::Release);
            }
            Event::PtyWrite(data) => {
                if let Some(tx) = self.shared.pty_write_tx.lock().as_ref() {
                    let _ = tx.send(Msg::Input(Cow::Owned(data.into_bytes())));
                }
            }
            Event::Exit | Event::ChildExit(_) => {
                self.shared.exited.store(true, Ordering::Release);
                self.shared.dirty.store(true, Ordering::Release);
            }
            _ => {}
        }
    }
}

/// Manages a single real shell session backed by `alacritty_terminal` (ConPTY on Windows,
/// Unix PTY on Linux/macOS).
pub struct TerminalSession {
    pub id: u64,
    pub cwd: PathBuf,
    term: Arc<FairMutex<Term<OveEventProxy>>>,
    sender: EventLoopSender,
    shared: Arc<SessionSharedState>,
    _cleanup_guard: Option<ProcessCleanupGuard>,
    _io_thread: Option<JoinHandle<(EventLoop<tty::Pty, OveEventProxy>, event_loop::State)>>,
    window_size: WindowSize,
    shutdown_sent: bool,
}

impl TerminalSession {
    /// Spawns a new interactive shell session rooted at `cwd`.
    pub fn spawn(id: u64, cwd: PathBuf, cols: u16, rows: u16) -> Result<Self> {
        let cols = cols.max(20);
        let rows = rows.max(4);
        let window_size = WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width: 8,
            cell_height: 18,
        };

        let shared = Arc::new(SessionSharedState {
            dirty: AtomicBool::new(true),
            wakeups_total: AtomicU64::new(0),
            wakeups_coalesced: AtomicU64::new(0),
            wakeups_window_count: AtomicU64::new(0),
            last_rate_tick: Mutex::new(Instant::now()),
            approx_lines_per_sec: AtomicU64::new(0),
            title: Mutex::new(format!("{} #{id}", default_shell_label())),
            exited: AtomicBool::new(false),
            pty_write_tx: Mutex::new(None),
        });

        let proxy = OveEventProxy {
            shared: shared.clone(),
        };

        let term_config = term::Config {
            scrolling_history: 10_000,
            ..Default::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(
            term_config,
            &TermSize {
                cols: cols as usize,
                lines: rows as usize,
            },
            proxy.clone(),
        )));

        let options = build_tty_options(cwd.clone());
        let pty = tty::new(&options, window_size, id)
            .with_context(|| format!("failed to spawn PTY for terminal pane {id}"))?;
        let cleanup_guard = ProcessCleanupGuard::attach(&pty);

        let event_loop = EventLoop::new(term.clone(), proxy, pty, false, false)
            .context("failed to initialize alacritty_terminal EventLoop")?;
        let sender = event_loop.channel();
        *shared.pty_write_tx.lock() = Some(sender.clone());

        let io_thread = event_loop.spawn();

        Ok(Self {
            id,
            cwd,
            term,
            sender,
            shared,
            _cleanup_guard: cleanup_guard,
            _io_thread: Some(io_thread),
            window_size,
            shutdown_sent: false,
        })
    }

    /// Writes raw VT bytes (keystrokes, Ctrl+C, pasted text) to the PTY.
    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() && !self.shared.exited.load(Ordering::Acquire) {
            let _ = self.sender.send(Msg::Input(Cow::Owned(bytes)));
        }
    }

    /// Sends a command string followed by carriage return (useful for stress-test helpers).
    pub fn send_command_line(&self, line: &str) {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\r');
        self.write_bytes(bytes);
    }

    /// Resizes both the `Term` grid and the underlying ConPTY/PTY when dimensions change.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        let cols = cols.max(10);
        let rows = rows.max(2);
        let cell_width = cell_width.max(4);
        let cell_height = cell_height.max(8);

        if self.window_size.num_cols == cols
            && self.window_size.num_lines == rows
            && self.window_size.cell_width == cell_width
            && self.window_size.cell_height == cell_height
        {
            return;
        }

        self.window_size = WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width,
            cell_height,
        };

        {
            let mut term = self.term.lock();
            term.resize(TermSize {
                cols: cols as usize,
                lines: rows as usize,
            });
        }
        let _ = self.sender.send(Msg::Resize(self.window_size));
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Scrolls the terminal scrollback viewport by `delta_lines` (positive = scroll up into history).
    pub fn scroll_lines(&self, delta_lines: i32) {
        if delta_lines == 0 {
            return;
        }
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Delta(delta_lines));
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Jumps the scrollback viewport back to the live bottom line.
    pub fn scroll_to_bottom(&self) {
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Returns true if new PTY output arrived since the last UI snapshot.
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn is_exited(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire)
    }

    pub fn title(&self) -> String {
        self.shared.title.lock().clone()
    }

    /// Updates rolling throughput estimate once per sampling window (~500ms).
    pub fn sample_throughput(&self) -> TerminalThroughput {
        let mut last = self.shared.last_rate_tick.lock();
        let elapsed = last.elapsed();
        if elapsed.as_millis() >= 500 {
            let wakeups = self.shared.wakeups_window_count.swap(0, Ordering::AcqRel);
            let secs = elapsed.as_secs_f64().max(0.001);
            // Each wakeup batch typically carries multiple lines under sustained output;
            // report wakeups/sec scaled conservatively as activity rate.
            let rate = ((wakeups as f64) / secs).round() as u64;
            self.shared
                .approx_lines_per_sec
                .store(rate, Ordering::Relaxed);
            *last = Instant::now();
        }

        TerminalThroughput {
            wakeups_total: self.shared.wakeups_total.load(Ordering::Relaxed),
            wakeups_coalesced: self.shared.wakeups_coalesced.load(Ordering::Relaxed),
            approx_lines_per_sec: self.shared.approx_lines_per_sec.load(Ordering::Relaxed),
        }
    }

    /// Extracts an immutable render snapshot of the visible viewport under a short lock.
    pub fn snapshot(&self) -> TerminalRenderSnapshot {
        let term = self.term.lock();
        extract_snapshot_from_term(
            &term,
            self.shared.title.lock().clone(),
            self.shared.exited.load(Ordering::Acquire),
        )
    }

    /// Cleanly requests PTY loop shutdown (called on pane close or application quit).
    pub fn shutdown(&mut self) {
        if !self.shutdown_sent {
            self.shutdown_sent = true;
            let _ = self.sender.send(Msg::Shutdown);
        }
    }
}

fn extract_snapshot_from_term<T: EventListener>(
    term: &Term<T>,
    title: String,
    exited: bool,
) -> TerminalRenderSnapshot {
    let content = term.renderable_content();
    let mode = content.mode;
    let display_offset = content.display_offset;
    let cols = term.columns();
    let screen_lines = term.screen_lines();

    let mut rows = Vec::with_capacity(screen_lines);
    let grid = term.grid();

    for row_idx in 0..screen_lines {
        let grid_line = Line(row_idx as i32 - display_offset as i32);
        let row = &grid[grid_line];
        let mut runs: Vec<TerminalRenderRun> = Vec::with_capacity(8);

        let mut current_run: Option<TerminalRenderRun> = None;

        for col_idx in 0..cols {
            let cell = &row[Column(col_idx)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }

            let mut fg = resolve_color(cell.fg, content.colors, false);
            let mut bg = resolve_color(cell.bg, content.colors, true);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                bg.is_default_bg = false;
            }

            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let dim = cell.flags.contains(Flags::DIM);
            let ch = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            let is_wide = cell.flags.contains(Flags::WIDE_CHAR);
            let span = if is_wide { 2 } else { 1 };

            // Never merge wide (2-cell) characters with narrow (1-cell) characters or with
            // consecutive wide characters: anchoring each wide glyph at `start_col * cell_width`
            // prevents GPUI `force_width` from crushing CJK glyphs into single-cell slots.
            let can_merge = !is_wide
                && current_run.as_ref().is_some_and(|run| {
                    !run.is_wide
                        && run.start_col + run.col_span == col_idx
                        && run.fg == fg
                        && run.bg == bg
                        && run.bold == bold
                        && run.italic == italic
                        && run.underline == underline
                        && run.dim == dim
                });

            if can_merge {
                if let Some(run) = current_run.as_mut() {
                    run.text.push(ch);
                    if let Some(extra) = cell.zerowidth() {
                        for &zw in extra {
                            run.text.push(zw);
                        }
                    }
                    run.col_span += span;
                }
            } else {
                if let Some(run) = current_run.take() {
                    runs.push(run);
                }
                let mut text = String::with_capacity(if is_wide { 4 } else { 16 });
                text.push(ch);
                if let Some(extra) = cell.zerowidth() {
                    for &zw in extra {
                        text.push(zw);
                    }
                }
                current_run = Some(TerminalRenderRun {
                    start_col: col_idx,
                    col_span: span,
                    is_wide,
                    text,
                    fg,
                    bg,
                    bold,
                    italic,
                    underline,
                    dim,
                });
            }
        }

        if let Some(run) = current_run {
            runs.push(run);
        }

        // Trim trailing empty default-background spaces to cut GPU text shaping work.
        while let Some(last) = runs.last_mut() {
            if last.bg.is_default_bg && !last.underline && !last.is_wide {
                let trimmed_len = last.text.trim_end_matches(' ').len();
                let removed = last.text.len() - trimmed_len;
                if trimmed_len == 0 {
                    runs.pop();
                    continue;
                } else if removed > 0 {
                    last.text.truncate(trimmed_len);
                    last.col_span -= removed;
                }
            }
            break;
        }

        rows.push(TerminalRenderRow { runs });
    }

    let cursor_point = content.cursor.point;
    let viewport_row = cursor_point.line.0 + display_offset as i32;
    let cursor = if viewport_row >= 0 && (viewport_row as usize) < screen_lines {
        Some(TerminalCursor {
            row: viewport_row as usize,
            col: cursor_point.column.0.min(cols.saturating_sub(1)),
            shape: content.cursor.shape,
            visible: mode.contains(TermMode::SHOW_CURSOR)
                && content.cursor.shape != CursorShape::Hidden,
        })
    } else {
        None
    };

    TerminalRenderSnapshot {
        rows,
        cols,
        screen_lines,
        display_offset,
        cursor,
        alt_screen: mode.contains(TermMode::ALT_SCREEN),
        app_cursor: mode.contains(TermMode::APP_CURSOR),
        bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
        mouse_mode: mode.intersects(TermMode::MOUSE_MODE),
        mouse_motion: mode.contains(TermMode::MOUSE_MOTION),
        mouse_drag: mode.contains(TermMode::MOUSE_DRAG),
        sgr_mouse: mode.contains(TermMode::SGR_MOUSE),
        title,
        exited,
    }
}

/// Orders two `(row, col)` selection endpoints into `(start, end)` with `start <= end`.
pub fn normalize_selection(
    a: (usize, usize),
    b: (usize, usize),
) -> ((usize, usize), (usize, usize)) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Reconstructs per-cell `(start_col, end_col_inclusive, text)` spans for a single rendered row.
fn row_cells(row: &TerminalRenderRow) -> Vec<(usize, usize, String)> {
    let mut cells = Vec::new();
    for run in &row.runs {
        if run.is_wide {
            let end_col = run.start_col + run.col_span.saturating_sub(1);
            cells.push((run.start_col, end_col, run.text.clone()));
            continue;
        }
        let mut col = run.start_col;
        let max_col = run.start_col + run.col_span;
        for ch in run.text.chars() {
            if col < max_col {
                cells.push((col, col, ch.to_string()));
                col += 1;
            } else if let Some(last) = cells.last_mut() {
                // Combining zero-width character attaches to the previous narrow cell.
                last.2.push(ch);
            }
        }
    }
    cells
}

/// Extracts plain text covered by the inclusive `(row, col)` selection range `[start, end]`,
/// accurately preserving multi-line breaks and 2-column wide CJK cells while trimming trailing spaces.
pub fn extract_selected_text(
    snapshot: &TerminalRenderSnapshot,
    a: (usize, usize),
    b: (usize, usize),
) -> String {
    if snapshot.rows.is_empty() || snapshot.cols == 0 {
        return String::new();
    }
    let ((start_row, start_col), (end_row, end_col)) = normalize_selection(a, b);
    let last_row = end_row.min(snapshot.rows.len().saturating_sub(1));
    if start_row > last_row {
        return String::new();
    }

    let mut out_lines = Vec::with_capacity(last_row - start_row + 1);
    for row_idx in start_row..=last_row {
        let sel_from = if row_idx == start_row { start_col } else { 0 };
        let sel_to = if row_idx == end_row {
            end_col
        } else {
            snapshot.cols.saturating_sub(1)
        };
        if sel_from > sel_to {
            out_lines.push(String::new());
            continue;
        }

        let cells = row_cells(&snapshot.rows[row_idx]);
        let mut line = String::new();
        let mut cursor_col = sel_from;

        for (c_start, c_end, text) in cells {
            if c_end < sel_from {
                continue;
            }
            if c_start > sel_to {
                break;
            }
            if c_start > cursor_col {
                for _ in cursor_col..c_start {
                    line.push(' ');
                }
            }
            line.push_str(&text);
            cursor_col = c_end + 1;
        }
        out_lines.push(line.trim_end_matches(' ').to_string());
    }

    out_lines.join("\n")
}

/// Computes double-click word selection bounds `((row, start_col), (row, end_col))` at `(row, col)`.
pub fn word_bounds_at(
    snapshot: &TerminalRenderSnapshot,
    row: usize,
    col: usize,
) -> Option<((usize, usize), (usize, usize))> {
    let render_row = snapshot.rows.get(row)?;
    let cells = row_cells(render_row);
    let hit_idx = cells.iter().position(|(s, e, _)| col >= *s && col <= *e)?;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Class {
        Word,
        Space,
        Punct,
    }
    let classify = |s: &str| {
        let Some(ch) = s.chars().next() else {
            return Class::Space;
        };
        if ch.is_whitespace() {
            Class::Space
        } else if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':' | '~') {
            Class::Word
        } else {
            Class::Punct
        }
    };

    let target_class = classify(&cells[hit_idx].2);
    let mut left = hit_idx;
    while left > 0
        && cells[left - 1].1 + 1 == cells[left].0
        && classify(&cells[left - 1].2) == target_class
    {
        left -= 1;
    }

    let mut right = hit_idx;
    while right + 1 < cells.len()
        && cells[right].1 + 1 == cells[right + 1].0
        && classify(&cells[right + 1].2) == target_class
    {
        right += 1;
    }

    Some(((row, cells[left].0), (row, cells[right].1)))
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Calibrated warm-paper light ANSI 16-color + 256-color + TrueColor resolver.
fn resolve_color(
    color: Color,
    palette: &alacritty_terminal::term::color::Colors,
    is_bg: bool,
) -> TerminalCellColor {
    match color {
        Color::Spec(Rgb { r, g, b }) => TerminalCellColor::rgb(r, g, b),
        Color::Indexed(idx) => {
            if let Some(Rgb { r, g, b }) = palette[idx as usize] {
                TerminalCellColor::rgb(r, g, b)
            } else {
                indexed_256_color(idx)
            }
        }
        Color::Named(named) => {
            if let Some(Rgb { r, g, b }) = palette[named] {
                return TerminalCellColor::rgb(r, g, b);
            }
            match named {
                NamedColor::Foreground => TerminalCellColor::rgb(0x4A, 0x46, 0x3F),
                NamedColor::BrightForeground => TerminalCellColor::rgb(0x1F, 0x1D, 0x1A),
                NamedColor::DimForeground => TerminalCellColor::rgb(0xA1, 0x9C, 0x91),
                NamedColor::Background => {
                    if is_bg {
                        TerminalCellColor::default_bg(0xFA, 0xF9, 0xF5)
                    } else {
                        TerminalCellColor::rgb(0xFA, 0xF9, 0xF5)
                    }
                }
                NamedColor::Cursor => TerminalCellColor::rgb(0x2D, 0x2A, 0x24),
                NamedColor::Black | NamedColor::DimBlack => {
                    TerminalCellColor::rgb(0x1F, 0x1D, 0x1A)
                }
                NamedColor::Red | NamedColor::DimRed => TerminalCellColor::rgb(0xCC, 0x4B, 0x3F),
                NamedColor::Green | NamedColor::DimGreen => {
                    TerminalCellColor::rgb(0x23, 0x84, 0x5A)
                }
                NamedColor::Yellow | NamedColor::DimYellow => {
                    TerminalCellColor::rgb(0xC7, 0x7A, 0x12)
                }
                NamedColor::Blue | NamedColor::DimBlue => TerminalCellColor::rgb(0x3E, 0x6D, 0xB5),
                NamedColor::Magenta | NamedColor::DimMagenta => {
                    TerminalCellColor::rgb(0x8A, 0x5D, 0x99)
                }
                NamedColor::Cyan | NamedColor::DimCyan => TerminalCellColor::rgb(0x3F, 0x6A, 0x8A),
                NamedColor::White | NamedColor::DimWhite => {
                    TerminalCellColor::rgb(0x85, 0x7F, 0x72)
                }
                NamedColor::BrightBlack => TerminalCellColor::rgb(0xA1, 0x9C, 0x91),
                NamedColor::BrightRed => TerminalCellColor::rgb(0xD9, 0x60, 0x4E),
                NamedColor::BrightGreen => TerminalCellColor::rgb(0x4E, 0x8A, 0x6E),
                NamedColor::BrightYellow => TerminalCellColor::rgb(0xB4, 0x7A, 0x22),
                NamedColor::BrightBlue => TerminalCellColor::rgb(0x73, 0x93, 0xC7),
                NamedColor::BrightMagenta => TerminalCellColor::rgb(0x9A, 0x72, 0xB5),
                NamedColor::BrightCyan => TerminalCellColor::rgb(0x55, 0x7A, 0x99),
                NamedColor::BrightWhite => TerminalCellColor::rgb(0x2D, 0x2A, 0x24),
            }
        }
    }
}

fn indexed_256_color(idx: u8) -> TerminalCellColor {
    match idx {
        0 => TerminalCellColor::rgb(0x1F, 0x1D, 0x1A),
        1 => TerminalCellColor::rgb(0xCC, 0x4B, 0x3F),
        2 => TerminalCellColor::rgb(0x23, 0x84, 0x5A),
        3 => TerminalCellColor::rgb(0xC7, 0x7A, 0x12),
        4 => TerminalCellColor::rgb(0x3E, 0x6D, 0xB5),
        5 => TerminalCellColor::rgb(0x8A, 0x5D, 0x99),
        6 => TerminalCellColor::rgb(0x3F, 0x6A, 0x8A),
        7 => TerminalCellColor::rgb(0x85, 0x7F, 0x72),
        8 => TerminalCellColor::rgb(0xA1, 0x9C, 0x91),
        9 => TerminalCellColor::rgb(0xD9, 0x60, 0x4E),
        10 => TerminalCellColor::rgb(0x4E, 0x8A, 0x6E),
        11 => TerminalCellColor::rgb(0xB4, 0x7A, 0x22),
        12 => TerminalCellColor::rgb(0x73, 0x93, 0xC7),
        13 => TerminalCellColor::rgb(0x9A, 0x72, 0xB5),
        14 => TerminalCellColor::rgb(0x55, 0x7A, 0x99),
        15 => TerminalCellColor::rgb(0x2D, 0x2A, 0x24),
        16..=231 => {
            let n = idx - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let map = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            TerminalCellColor::rgb(map(r), map(g), map(b))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            TerminalCellColor::rgb(gray, gray, gray)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn spawns_real_pty_and_captures_output() {
        let cwd = std::env::current_dir().unwrap();
        let mut session = TerminalSession::spawn(1, cwd, 80, 24).expect("spawn real PTY");
        session.send_command_line("echo OVE_TERMINAL_OK");

        let mut saw_marker = false;
        for tick in 0..200 {
            if tick == 40 {
                // Re-send once in case a cold-starting Windows PowerShell/ConPTY session
                // had not finished initializing PSReadLine yet.
                session.send_command_line("echo OVE_TERMINAL_OK");
            }
            std::thread::sleep(Duration::from_millis(50));
            let snap = session.snapshot();
            if snap.rows.iter().any(|row| {
                let line: String = row.runs.iter().map(|r| r.text.as_str()).collect();
                line.contains("OVE_TERMINAL_OK")
            }) {
                saw_marker = true;
                break;
            }
        }
        session.shutdown();
        assert!(saw_marker, "expected shell output marker in terminal grid");
    }

    #[test]
    fn isolates_wide_cjk_cells_from_ascii_runs_with_exact_column_spans() {
        use alacritty_terminal::vte::ansi::Processor;

        let shared = Arc::new(SessionSharedState {
            dirty: AtomicBool::new(false),
            wakeups_total: AtomicU64::new(0),
            wakeups_coalesced: AtomicU64::new(0),
            wakeups_window_count: AtomicU64::new(0),
            last_rate_tick: Mutex::new(Instant::now()),
            approx_lines_per_sec: AtomicU64::new(0),
            title: Mutex::new("test".to_string()),
            exited: AtomicBool::new(false),
            pty_write_tx: Mutex::new(None),
        });
        let mut term = Term::new(
            term::Config::default(),
            &TermSize { cols: 40, lines: 4 },
            OveEventProxy { shared },
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "中文abc测试123".as_bytes());

        let snap = extract_snapshot_from_term(&term, "test".to_string(), false);
        let runs: Vec<(usize, usize, bool, String)> = snap.rows[0]
            .runs
            .iter()
            .map(|r| (r.start_col, r.col_span, r.is_wide, r.text.clone()))
            .collect();

        assert_eq!(
            runs,
            vec![
                (0, 2, true, "中".to_string()),
                (2, 2, true, "文".to_string()),
                (4, 3, false, "abc".to_string()),
                (7, 2, true, "测".to_string()),
                (9, 2, true, "试".to_string()),
                (11, 3, false, "123".to_string()),
            ]
        );
    }

    #[test]
    fn extracts_selected_text_across_multiline_and_wide_cjk_cells() {
        use alacritty_terminal::vte::ansi::Processor;

        let shared = Arc::new(SessionSharedState {
            dirty: AtomicBool::new(false),
            wakeups_total: AtomicU64::new(0),
            wakeups_coalesced: AtomicU64::new(0),
            wakeups_window_count: AtomicU64::new(0),
            last_rate_tick: Mutex::new(Instant::now()),
            approx_lines_per_sec: AtomicU64::new(0),
            title: Mutex::new("test".to_string()),
            exited: AtomicBool::new(false),
            pty_write_tx: Mutex::new(None),
        });
        let mut term = Term::new(
            term::Config::default(),
            &TermSize { cols: 40, lines: 4 },
            OveEventProxy { shared },
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "hello 中文 world\r\nsecond line".as_bytes());

        let snap = extract_snapshot_from_term(&term, "test".to_string(), false);
        // Columns on row 0: "hello " (0..6), "中" (6..8), "文" (8..10), " world" (10..16)
        assert_eq!(extract_selected_text(&snap, (0, 6), (0, 9)), "中文");
        assert_eq!(
            extract_selected_text(&snap, (0, 11), (1, 5)),
            "world\nsecond"
        );
        // Reversed endpoints normalize identically.
        assert_eq!(
            extract_selected_text(&snap, (1, 5), (0, 11)),
            "world\nsecond"
        );
    }

    #[test]
    fn finds_word_bounds_for_shell_identifiers_and_paths() {
        use alacritty_terminal::vte::ansi::Processor;

        let shared = Arc::new(SessionSharedState {
            dirty: AtomicBool::new(false),
            wakeups_total: AtomicU64::new(0),
            wakeups_coalesced: AtomicU64::new(0),
            wakeups_window_count: AtomicU64::new(0),
            last_rate_tick: Mutex::new(Instant::now()),
            approx_lines_per_sec: AtomicU64::new(0),
            title: Mutex::new("test".to_string()),
            exited: AtomicBool::new(false),
            pty_write_tx: Mutex::new(None),
        });
        let mut term = Term::new(
            term::Config::default(),
            &TermSize { cols: 50, lines: 3 },
            OveEventProxy { shared },
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "git diff src/main.rs --stat".as_bytes());

        let snap = extract_snapshot_from_term(&term, "test".to_string(), false);
        // Clicking inside `src/main.rs` (columns 9..=19) selects the entire path token.
        let bounds = word_bounds_at(&snap, 0, 14).expect("word bounds");
        assert_eq!(bounds, ((0, 9), (0, 19)));
        assert_eq!(
            extract_selected_text(&snap, bounds.0, bounds.1),
            "src/main.rs"
        );
    }
}
