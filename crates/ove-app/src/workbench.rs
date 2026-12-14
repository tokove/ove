use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{EditorState, InputEvent, InputState, Position, TextareaState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ove_core::git::{
    GitCommitSummary, GitPatchResult, collect_git_summary, compute_hunk_diff, git_checkout_branch,
    git_commit, git_create_branch, git_history, git_init, git_pull, git_push, git_stage_all,
    git_stage_file, git_unstage_all, git_unstage_file, read_git_working_diff,
};
use ove_core::{
    ChangedPathsBatch, CodeTab, DiffLine, DiffLineKind, DiffSourceKind, DiffTab, DiskSyncAction,
    EditSavepointTracker, FileOpenResult, FormatOutcome, GitDiffSummary, LineEnding, ProjectIndex,
    SaveCheckOutcome, SearchIntent, SearchMatch, SplitAxis, TabId, TabKind, TabManager,
    TelemetryTracker, WebSearchTarget, WorkspaceLayoutState, WorkspaceWatcher,
    canonicalize_workspace_path, chunks_match_disk_snapshot, create_dir_in_workspace,
    create_file_in_workspace, delete_in_workspace, extract_web_search_query, format_code,
    format_url_host_and_exact_path, format_url_host_and_path, format_web_search_all_extra_params,
    format_web_search_disambiguator, is_transient_file_lock_error, language_from_path,
    language_has_formatter_candidates, logical_line_end_col_and_indent, parse_file_line_query,
    read_code_file, rename_in_workspace, resolve_web_search_input, save_code_file_checked,
};
use ove_web::{WebLifecycleCoordinator, WebSurfaceHost, normalize_address_bar_url};
use parking_lot::Mutex;

use crate::center_stage::render_center_stage;
use crate::sidebar::{files_context_menu_bounds, render_files_context_menu, render_left_sidebar};
use crate::terminal_dock::{TerminalPaneEvent, TerminalPaneView, render_terminal_split_tree};
use crate::theme::{OvePalette, file_icon_asset, ove_color_icon, ove_custom_svg, ove_icon};

pub(crate) enum GitAction {
    Initialize,
    CreateBranch(String),
    History,
    Pull,
    Push,
}

enum GitActionResult {
    Initialized,
    BranchCreated(String),
    History(Vec<GitCommitSummary>),
    Pulled,
    Pushed,
}

impl GitAction {
    fn run(self, root: &std::path::Path) -> anyhow::Result<GitActionResult> {
        Ok(match self {
            Self::Initialize => {
                git_init(root)?;
                GitActionResult::Initialized
            }
            Self::CreateBranch(branch) => {
                git_create_branch(root, &branch)?;
                GitActionResult::BranchCreated(branch)
            }
            Self::History => GitActionResult::History(git_history(root)?),
            Self::Pull => {
                git_pull(root)?;
                GitActionResult::Pulled
            }
            Self::Push => {
                git_push(root)?;
                GitActionResult::Pushed
            }
        })
    }
}

#[derive(Clone, Copy)]
enum ZoomRegion {
    Sidebar,
    Center,
    Terminal,
}

fn next_panel_zoom(current: u16, increase: bool) -> u16 {
    const LEVELS: [u16; 8] = [75, 80, 90, 100, 110, 125, 150, 175];
    if increase {
        LEVELS
            .iter()
            .copied()
            .find(|&level| level > current)
            .unwrap_or(175)
    } else {
        LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&level| level < current)
            .unwrap_or(75)
    }
}

fn zoomable_panel(
    content: impl IntoElement,
    region: ZoomRegion,
    workbench: WeakEntity<OveWorkbench>,
) -> impl IntoElement {
    div().relative().size_full().child(content).child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let workbench = workbench.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || !event.modifiers.control
                        || event.modifiers.alt
                        || !bounds.contains(&event.position)
                    {
                        return;
                    }
                    let delta = match event.delta {
                        ScrollDelta::Lines(delta) => delta.y,
                        ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    };
                    if delta != 0.0 {
                        let _ = workbench.update(cx, |workbench, cx| {
                            workbench.zoom_region(region, delta > 0.0, cx);
                        });
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftTab {
    Files,
    Diff,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Files,
    Web,
}

impl SearchMode {
    fn placeholder(self) -> &'static str {
        match self {
            Self::Files => "Search files",
            Self::Web => "Search or enter a URL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusZone {
    Files,
    Search,
    Editor,
    WebView,
    AddressBar,
    Terminal(u64),
}

#[allow(dead_code)]
impl FocusZone {
    pub fn label(&self) -> String {
        match self {
            Self::Files => "Files".to_string(),
            Self::Search => "Search".to_string(),
            Self::Editor => "Editor".to_string(),
            Self::WebView => "WebView".to_string(),
            Self::AddressBar => "AddressBar".to_string(),
            Self::Terminal(id) => format!("Terminal #{id}"),
        }
    }
}

pub(crate) fn should_refocus_editor(
    current_epoch: u64,
    expected_epoch: u64,
    active_tab_id: Option<TabId>,
    target_tab_id: TabId,
    focus_zone: &FocusZone,
) -> bool {
    current_epoch == expected_epoch
        && active_tab_id == Some(target_tab_id)
        && matches!(focus_zone, FocusZone::Editor)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressBarSyncAction {
    Noop,
    Apply,
    DeferUntilBlur,
}

pub(crate) fn plan_address_bar_sync(
    input_focused: bool,
    current_input: &str,
    nav_url: &str,
) -> AddressBarSyncAction {
    if nav_url.is_empty() || current_input == nav_url {
        AddressBarSyncAction::Noop
    } else if input_focused {
        AddressBarSyncAction::DeferUntilBlur
    } else {
        AddressBarSyncAction::Apply
    }
}

pub(crate) fn derive_web_tab_title(document_title: Option<&str>, url: &str) -> String {
    if let Some(title) = document_title.map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_string();
    }
    url.trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .filter(|h| !h.is_empty())
        .unwrap_or(url)
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentWebEntry {
    pub url: String,
    pub title: Option<String>,
    pub search_query: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecentHistory {
    pub files: Vec<String>,
    pub webs: Vec<RecentWebEntry>,
}

fn normalize_recent_title(title: Option<&str>) -> Option<String> {
    title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[derive(Clone, Copy)]
enum FileOpenSource {
    Direct,
    Search(Option<usize>),
}

// Workspace-relative paths use '/' even on Windows. Keep the separator in the suffix.
fn path_suffix<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    path.strip_prefix(base)
        .filter(|suffix| suffix.is_empty() || suffix.starts_with('/'))
}

impl RecentHistory {
    const MAX_PER_GROUP: usize = 10;

    fn on_file_opened(&mut self, path: &str, source: FileOpenSource) {
        if matches!(source, FileOpenSource::Search(_)) {
            self.record_file(path);
        }
    }

    fn rename_path(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        // A previous occupant of the destination may have been deleted externally.
        self.remove_file(new);
        for path in &mut self.files {
            if let Some(suffix) = path_suffix(path, old) {
                *path = format!("{new}{suffix}");
            }
        }
    }

    pub fn record_file(&mut self, rel_path: &str) {
        self.files.retain(|p| p != rel_path);
        self.files.insert(0, rel_path.to_string());
        self.files.truncate(Self::MAX_PER_GROUP);
    }

    /// Records or promotes a completed web navigation in Recent history.
    /// Every entry is keyed strictly by its exact full URL (preserving pagination, filters,
    /// trailing slashes, and all query parameters verbatim); two entries merge ONLY when their
    /// full URLs are identical. Search keywords are derived purely for display.
    pub fn record_web(&mut self, url: String, title: Option<String>) {
        if !is_http_url(&url) {
            return;
        }
        let search_query = extract_web_search_query(&url);
        let existing_title = self
            .webs
            .iter()
            .find(|w| w.url == url)
            .and_then(|w| w.title.clone());
        let resolved_title = if search_query.is_some() {
            None
        } else {
            normalize_recent_title(title.as_deref()).or(existing_title)
        };
        self.webs.retain(|w| w.url != url);
        self.webs.insert(
            0,
            RecentWebEntry {
                url,
                title: resolved_title,
                search_query,
            },
        );
        self.webs.truncate(Self::MAX_PER_GROUP);
    }

    /// Updates the cached webpage title for an existing Recent entry matching exact `url`.
    /// Never adds or resurrects deleted entries, and never overwrites search-query entries.
    pub fn update_web_title(&mut self, url: &str, document_title: Option<&str>) {
        let Some(clean_title) = normalize_recent_title(document_title) else {
            return;
        };
        if let Some(entry) = self.webs.iter_mut().find(|w| w.url == url)
            && entry.search_query.is_none()
        {
            entry.title = Some(clean_title);
        }
    }

    /// Computes display labels for `self.webs`:
    /// - Search-query entries display the bare query (e.g. `rust`), adding a compact engine-free
    ///   disambiguator (e.g. `(page 2)` or `(as_epq=ownership)`) when multiple entries share the
    ///   same query.
    /// - Regular pages prefer the webpage title when present and unique across `self.webs`.
    /// - When a title is missing or shared by another Recent entry, regular pages fall back to
    ///   `host[/path][?query][#fragment]` (e.g. `github.com/tokove/ove`).
    /// - If entries still collide (e.g. `/api` vs `/api/`, `http://` vs `https://`, or search URLs
    ///   differing only by remaining query params), progressively escalates so distinct entries
    ///   stay visually distinguishable.
    pub fn web_display_labels(&self) -> Vec<String> {
        let mut label_counts: HashMap<String, usize> = HashMap::new();
        for entry in &self.webs {
            if let Some(q) = entry
                .search_query
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *label_counts.entry(q.to_lowercase()).or_insert(0) += 1;
            } else if let Some(t) = entry
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *label_counts.entry(t.to_lowercase()).or_insert(0) += 1;
            }
        }
        let mut labels: Vec<String> = self
            .webs
            .iter()
            .map(|entry| {
                if let Some(q) = entry
                    .search_query
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if label_counts.get(&q.to_lowercase()).copied().unwrap_or(0) > 1
                        && let Some(extra) = format_web_search_disambiguator(&entry.url)
                    {
                        return format!("{q} ({extra})");
                    }
                    return q.to_string();
                }
                if let Some(t) = entry
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && label_counts.get(&t.to_lowercase()).copied().unwrap_or(0) == 1
                {
                    return t.to_string();
                }
                format_url_host_and_path(&entry.url)
            })
            .collect();

        // Pass 2: disambiguate remaining collisions:
        // - Non-search entries preserve exact non-root trailing slashes (`/api` vs `/api/`).
        // - Search entries surface all non-`q` query parameters while remaining engine-free.
        let mut pass2_counts: HashMap<String, usize> = HashMap::new();
        for lbl in &labels {
            *pass2_counts.entry(lbl.to_lowercase()).or_insert(0) += 1;
        }
        for (idx, entry) in self.webs.iter().enumerate() {
            if pass2_counts
                .get(&labels[idx].to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                if let Some(q) = entry
                    .search_query
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(extra) = format_web_search_all_extra_params(&entry.url) {
                        labels[idx] = format!("{q} ({extra})");
                    }
                } else {
                    labels[idx] = format_url_host_and_exact_path(&entry.url);
                }
            }
        }

        // Pass 3: if non-search entries still collide after preserving trailing slashes (e.g.
        // `http://docs.local/api` vs `https://docs.local/api`), show the full URL.
        let mut pass3_counts: HashMap<String, usize> = HashMap::new();
        for lbl in &labels {
            *pass3_counts.entry(lbl.to_lowercase()).or_insert(0) += 1;
        }
        for (idx, entry) in self.webs.iter().enumerate() {
            if entry.search_query.is_none()
                && pass3_counts
                    .get(&labels[idx].to_lowercase())
                    .copied()
                    .unwrap_or(0)
                    > 1
            {
                labels[idx] = entry.url.clone();
            }
        }

        labels
    }

    pub fn remove_file(&mut self, rel_path: &str) -> bool {
        let before = self.files.len();
        self.files.retain(|p| path_suffix(p, rel_path).is_none());
        self.files.len() != before
    }

    pub fn remove_web(&mut self, url: &str) -> bool {
        let before = self.webs.len();
        self.webs.retain(|w| w.url != url);
        self.webs.len() != before
    }

    pub fn clear(&mut self) {
        self.files.clear();
        self.webs.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorHistoryOp {
    Undo,
    Redo,
}

/// Computes the post-change dirty state for a code editor tab without copying document text.
///
/// Updates `EditSavepointTracker` for edit / undo / redo transitions, and whenever the buffer
/// byte length matches the saved snapshot (O(1) prefilter), verifies equality with a zero-copy
/// chunk comparison so undoing or reverting back to the savepoint always clears the dirty flag.
pub(crate) fn reconcile_editor_dirty_after_change<'a>(
    tracker: &mut EditSavepointTracker,
    history_op: Option<EditorHistoryOp>,
    cur_buf_bytes: usize,
    chunks: impl Iterator<Item = &'a str> + Clone,
    disk_snapshot: &str,
    eol: LineEnding,
) -> bool {
    let mut dirty = match history_op {
        None => tracker.record_edit(),
        Some(EditorHistoryOp::Undo) => tracker.record_undo(),
        Some(EditorHistoryOp::Redo) => tracker.record_redo(),
    };
    if tracker.could_match_saved_len(cur_buf_bytes) {
        if chunks_match_disk_snapshot(chunks, disk_snapshot, eol) {
            tracker.snap_to_savepoint();
            dirty = false;
        } else if !dirty {
            // Tracked step landed on saved rev while buffer still differs (e.g. grouped edits).
            dirty = tracker.record_edit();
        }
    } else if !dirty {
        // Byte length disagrees with savepoint: cannot be clean yet.
        dirty = tracker.record_edit();
    }
    dirty
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesContextMenuTarget {
    Root,
    Dir(String),
    File(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTreeAction {
    NewFile { parent_dir: Option<String> },
    NewFolder { parent_dir: Option<String> },
    Rename { target: String },
}

/// Flattened, cacheable row descriptor for the virtualized `Files` tree.
/// Stores only a lightweight index into `ProjectIndex::tree` instead of duplicating paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisibleTreeRow {
    Root,
    Entry { tree_idx: usize },
    InlineInput { depth: usize, is_dir: bool },
    InlineError { depth: usize },
    IndexingPlaceholder,
}

/// Builds the flattened visible row list for the `Files` tree in a single O(N) pass using
/// preorder directory prefix skipping (zero per-entry path allocations).
pub(crate) fn build_visible_tree_rows(
    tree: &[ove_core::FileEntry],
    root_collapsed: bool,
    collapsed_dirs: &HashSet<String>,
    index_ready: bool,
    file_action: Option<&FileTreeAction>,
    has_action_error: bool,
) -> Vec<VisibleTreeRow> {
    let mut rows = Vec::with_capacity(if root_collapsed {
        4
    } else {
        tree.len().min(512) + 4
    });
    rows.push(VisibleTreeRow::Root);

    if let Some(action) = file_action
        && let FileTreeAction::NewFile { parent_dir: None }
        | FileTreeAction::NewFolder { parent_dir: None } = action
    {
        let is_dir = matches!(action, FileTreeAction::NewFolder { .. });
        rows.push(VisibleTreeRow::InlineInput { depth: 1, is_dir });
        if has_action_error {
            rows.push(VisibleTreeRow::InlineError { depth: 1 });
        }
    }

    if root_collapsed {
        return rows;
    }

    if !index_ready && tree.is_empty() {
        rows.push(VisibleTreeRow::IndexingPlaceholder);
        return rows;
    }

    let mut skipped_prefix: Option<&str> = None;

    for (tree_idx, entry) in tree.iter().enumerate() {
        if let Some(prefix) = skipped_prefix {
            let rel = entry.relative_path.as_str();
            if rel.len() > prefix.len()
                && rel.starts_with(prefix)
                && rel.as_bytes()[prefix.len()] == b'/'
            {
                continue;
            }
            skipped_prefix = None;
        }

        let depth = entry.depth + 1;
        if let Some(FileTreeAction::Rename { target }) = file_action
            && target == &entry.relative_path
        {
            rows.push(VisibleTreeRow::InlineInput {
                depth,
                is_dir: entry.is_dir,
            });
            if has_action_error {
                rows.push(VisibleTreeRow::InlineError { depth });
            }
            if entry.is_dir && collapsed_dirs.contains(&entry.relative_path) {
                skipped_prefix = Some(entry.relative_path.as_str());
            }
            continue;
        }

        rows.push(VisibleTreeRow::Entry { tree_idx });

        let child_create = match file_action {
            Some(FileTreeAction::NewFile {
                parent_dir: Some(dir),
            }) if dir == &entry.relative_path => Some(false),
            Some(FileTreeAction::NewFolder {
                parent_dir: Some(dir),
            }) if dir == &entry.relative_path => Some(true),
            _ => None,
        };
        if let Some(is_dir) = child_create {
            rows.push(VisibleTreeRow::InlineInput {
                depth: depth + 1,
                is_dir,
            });
            if has_action_error {
                rows.push(VisibleTreeRow::InlineError { depth: depth + 1 });
            }
        }

        if entry.is_dir && collapsed_dirs.contains(&entry.relative_path) {
            skipped_prefix = Some(entry.relative_path.as_str());
        }
    }

    rows
}

pub(crate) fn compute_git_status_caches(
    diff: &GitDiffSummary,
) -> (
    HashMap<String, ove_core::FileChangeKind>,
    HashMap<String, ove_core::FileChangeKind>,
) {
    let mut file_map = HashMap::with_capacity(diff.files.len());
    let mut dir_dots = HashMap::new();
    for stat in &diff.files {
        file_map.insert(stat.path.clone(), stat.kind);
        let mut cur = stat.path.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            dir_dots.entry(parent.to_string()).or_insert(stat.kind);
            cur = parent;
        }
    }
    (file_map, dir_dots)
}

struct BgDiffResult {
    tab_id: TabId,
    seq: u64,
    workspace_gen: u64,
    notify_on_error: bool,
    outcome: Result<(Vec<DiffLine>, usize, usize), String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiffJobSpec {
    HeadVsWorking {
        relative_path: String,
        notify_on_error: bool,
    },
    BufferVsDisk {
        full_path: PathBuf,
        relative_path: String,
        buffer_text: String,
        notify_on_error: bool,
    },
}

/// Single-lock state machine coordinating background `collect_git_summary` refreshes.
/// Publishes completed results and transitions `inflight` / `rerun_needed` atomically under one
/// mutex so a UI tick reading a result can never race with worker completion and lose a queued refresh.
#[derive(Debug, Default)]
pub(crate) struct BgGitSyncState {
    inflight: bool,
    rerun_needed: bool,
    desired_root: PathBuf,
    desired_gen: u64,
    latest_summary: Option<(u64, GitDiffSummary)>,
}

impl BgGitSyncState {
    pub fn request(&mut self, root: PathBuf, workspace_gen: u64) -> Option<(PathBuf, u64)> {
        self.desired_root = root;
        self.desired_gen = workspace_gen;
        if self.inflight {
            self.rerun_needed = true;
            None
        } else {
            self.inflight = true;
            self.rerun_needed = false;
            Some((self.desired_root.clone(), self.desired_gen))
        }
    }

    pub fn finish_and_next(
        &mut self,
        run_gen: u64,
        summary: GitDiffSummary,
    ) -> Option<(PathBuf, u64)> {
        if run_gen == self.desired_gen {
            self.latest_summary = Some((run_gen, summary));
        }
        if self.rerun_needed {
            self.rerun_needed = false;
            Some((self.desired_root.clone(), self.desired_gen))
        } else {
            self.inflight = false;
            None
        }
    }

    pub fn take_completed(&mut self, current_workspace_gen: u64) -> Option<GitDiffSummary> {
        let (run_gen, summary) = self.latest_summary.take()?;
        (run_gen == current_workspace_gen).then_some(summary)
    }

    pub fn on_spawn_failed(&mut self) {
        self.inflight = false;
        self.rerun_needed = false;
    }
}

/// Per-tab single-flight scheduler for background Diff jobs.
/// Ensures at most one Diff worker runs per tab at any time; overlapping refresh requests
/// coalesce into a single trailing rerun so rapid saves never spawn concurrent `git diff` storms.
#[derive(Debug, Default)]
pub(crate) struct DiffTaskScheduler {
    next_seq: u64,
    latest_seq: HashMap<TabId, u64>,
    inflight: HashSet<TabId>,
    pending: HashMap<TabId, DiffJobSpec>,
}

impl DiffTaskScheduler {
    /// Enqueues a Diff job for `tab_id`.
    /// Returns `Some(seq)` if a worker should spawn now, or `None` if a worker for `tab_id`
    /// is already running (the latest request is queued to run once it completes).
    pub fn schedule(&mut self, tab_id: TabId, job: DiffJobSpec) -> Option<u64> {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.latest_seq.insert(tab_id, seq);
        if self.inflight.contains(&tab_id) {
            self.pending.insert(tab_id, job);
            None
        } else {
            self.inflight.insert(tab_id);
            self.pending.remove(&tab_id);
            Some(seq)
        }
    }

    /// Completes an in-flight worker for `tab_id`.
    /// Returns `(should_apply_result, next_trailing_job_to_spawn)`.
    pub fn complete(
        &mut self,
        tab_id: TabId,
        finished_seq: u64,
        result_workspace_gen: u64,
        current_workspace_gen: u64,
    ) -> (bool, Option<(u64, DiffJobSpec)>) {
        if result_workspace_gen != current_workspace_gen {
            return (false, None);
        }
        self.inflight.remove(&tab_id);
        let is_latest = self.latest_seq.get(&tab_id).copied() == Some(finished_seq);
        if let Some(next_job) = self.pending.remove(&tab_id)
            && let Some(&latest) = self.latest_seq.get(&tab_id)
        {
            self.inflight.insert(tab_id);
            return (false, Some((latest, next_job)));
        }
        (is_latest, None)
    }

    pub fn cancel_tab(&mut self, tab_id: TabId) {
        self.latest_seq.remove(&tab_id);
        self.inflight.remove(&tab_id);
        self.pending.remove(&tab_id);
    }

    pub fn clear(&mut self) {
        self.latest_seq.clear();
        self.inflight.clear();
        self.pending.clear();
    }
}

const WEB_ZOOM_TOAST_TICKS: u64 = 188;

/// Tracks transient per-tab web zoom percentage indicators shown briefly beside the toolbar
/// whenever the user zooms with `Ctrl + wheel`, expiring automatically or upon reset to 100%.
#[derive(Debug, Default)]
pub(crate) struct WebZoomToastTracker {
    last_zoom: HashMap<TabId, u16>,
    visible_until: HashMap<TabId, u64>,
}

impl WebZoomToastTracker {
    pub fn init_tab(&mut self, tab_id: TabId) {
        self.last_zoom.insert(tab_id, 100);
        self.visible_until.remove(&tab_id);
    }

    pub fn on_zoom_observed(&mut self, tab_id: TabId, zoom_percent: u16, now_tick: u64) -> bool {
        let prev = self.last_zoom.get(&tab_id).copied().unwrap_or(100);
        if zoom_percent != prev {
            self.last_zoom.insert(tab_id, zoom_percent);
            self.visible_until
                .insert(tab_id, now_tick.saturating_add(WEB_ZOOM_TOAST_TICKS));
            true
        } else {
            false
        }
    }

    pub fn on_reset(&mut self, tab_id: TabId) {
        self.last_zoom.insert(tab_id, 100);
        self.visible_until.remove(&tab_id);
    }

    pub fn expire(&mut self, now_tick: u64) -> bool {
        let before = self.visible_until.len();
        self.visible_until.retain(|_, &mut until| now_tick < until);
        self.visible_until.len() != before
    }

    pub fn visible_percent(&self, tab_id: TabId, now_tick: u64) -> Option<u16> {
        let &until = self.visible_until.get(&tab_id)?;
        if now_tick < until {
            self.last_zoom.get(&tab_id).copied()
        } else {
            None
        }
    }

    pub fn remove_tab(&mut self, tab_id: TabId) {
        self.last_zoom.remove(&tab_id);
        self.visible_until.remove(&tab_id);
    }

    pub fn clear(&mut self) {
        self.last_zoom.clear();
        self.visible_until.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BgDiskSyncItem {
    pub relative_path: String,
    pub content: String,
    pub eol: LineEnding,
}

/// Single-flight coordinator for off-UI-thread disk reads of externally modified open files.
///
/// Tracks per-path invalidation epochs using exact `CodeTab::relative_path` keys so
/// case-only differing paths (e.g. `Foo.rs` and `foo.rs` on case-sensitive filesystems)
/// never collide, while an in-flight read started before a local save/reload/open cannot
/// overwrite the freshly saved buffer.
#[derive(Debug, Default)]
pub(crate) struct BgDiskSyncState {
    inflight: bool,
    active_gen: u64,
    epoch: u64,
    invalidated_epochs: HashMap<String, u64>,
    pending: HashMap<String, PathBuf>,
    completed: HashMap<String, BgDiskSyncItem>,
}

impl BgDiskSyncState {
    fn next_epoch(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }

    pub fn queue_targets(
        &mut self,
        workspace_gen: u64,
        targets: Vec<(String, PathBuf)>,
    ) -> Option<(u64, u64, Vec<(String, PathBuf)>)> {
        if targets.is_empty() {
            return None;
        }
        if workspace_gen != self.active_gen {
            self.active_gen = workspace_gen;
            self.invalidated_epochs.clear();
            self.pending.clear();
            self.completed.clear();
        }
        for (rel, path) in targets {
            self.pending.insert(rel, path);
        }
        if self.inflight {
            None
        } else {
            self.inflight = true;
            let batch_epoch = self.next_epoch();
            let batch: Vec<(String, PathBuf)> = self.pending.drain().collect();
            Some((self.active_gen, batch_epoch, batch))
        }
    }

    /// Invalidates any in-flight, queued, or unconsumed disk sync result for `relative_path`
    /// that started before this authoritative local save / reload / open.
    pub fn invalidate_path(&mut self, relative_path: &str) {
        let inv_epoch = self.next_epoch();
        self.invalidated_epochs
            .insert(relative_path.to_string(), inv_epoch);
        self.pending.remove(relative_path);
        self.completed.remove(relative_path);
    }

    pub fn finish_batch(
        &mut self,
        run_gen: u64,
        batch_epoch: u64,
        items: Vec<BgDiskSyncItem>,
    ) -> Option<(u64, u64, Vec<(String, PathBuf)>)> {
        if run_gen == self.active_gen {
            for item in items {
                if self
                    .invalidated_epochs
                    .get(&item.relative_path)
                    .is_some_and(|&inv| inv > batch_epoch)
                {
                    continue;
                }
                self.completed.insert(item.relative_path.clone(), item);
            }
        }
        if !self.pending.is_empty() {
            let next_epoch = self.next_epoch();
            let batch: Vec<(String, PathBuf)> = self.pending.drain().collect();
            Some((self.active_gen, next_epoch, batch))
        } else {
            self.inflight = false;
            None
        }
    }

    pub fn take_completed(&mut self, current_gen: u64) -> Vec<BgDiskSyncItem> {
        if self.active_gen != current_gen {
            self.completed.clear();
            return Vec::new();
        }
        self.completed.drain().map(|(_, v)| v).collect()
    }

    pub fn reset_for_workspace(&mut self, new_gen: u64) {
        self.active_gen = new_gen;
        self.invalidated_epochs.clear();
        self.pending.clear();
        self.completed.clear();
    }

    pub fn on_spawn_failed(&mut self) {
        self.inflight = false;
    }
}

/// Filters currently open code tabs down to ONLY those matching `changed_paths` (or all open
/// code tabs when `changed_paths` is `None`, e.g. on branch checkout or event burst overflow).
pub(crate) fn filter_open_code_tabs_for_changed_paths(
    tabs: &[ove_core::Tab],
    changed_paths: Option<&HashSet<String>>,
) -> Vec<(String, PathBuf)> {
    filter_open_code_tabs_for_changed_paths_with_case(tabs, changed_paths, cfg!(windows))
}

pub(crate) fn filter_open_code_tabs_for_changed_paths_with_case(
    tabs: &[ove_core::Tab],
    changed_paths: Option<&HashSet<String>>,
    case_insensitive: bool,
) -> Vec<(String, PathBuf)> {
    let lower_set: Option<HashSet<String>> = if case_insensitive {
        changed_paths.map(|set| set.iter().map(|p| p.to_ascii_lowercase()).collect())
    } else {
        None
    };

    tabs.iter()
        .filter_map(|t| match &t.kind {
            TabKind::Code(c) => {
                let matches = match (changed_paths, &lower_set) {
                    (None, _) => true,
                    (Some(exact), Some(lower)) => {
                        exact.contains(&c.relative_path)
                            || lower.contains(&c.relative_path.to_ascii_lowercase())
                    }
                    (Some(exact), None) => exact.contains(&c.relative_path),
                };
                matches.then(|| (c.relative_path.clone(), c.path.clone()))
            }
            _ => None,
        })
        .collect()
}

fn remove_pending_changed_path(pending: &mut HashSet<String>, relative_path: &str) {
    if cfg!(windows) {
        pending.retain(|p| !p.eq_ignore_ascii_case(relative_path));
    } else {
        pending.remove(relative_path);
    }
}

/// ~1.0 s idle delay (63 × 16 ms ticks) before auto-saving dirty code buffers, matching VS Code `afterDelay`.
const AUTO_SAVE_DELAY_TICKS: u64 = 63;
/// Maximum automatic retries when a file is transiently locked by another process (e.g. Windows
/// sharing violation while an external tool briefly holds a write handle). Covers ~27s total.
const AUTO_SAVE_MAX_LOCK_RETRIES: u32 = 20;
const AUTO_SAVE_WAITING_NOTICE: &str = "Auto-save waiting: file is busy, retrying…";
const SAVE_WAITING_NOTICE: &str = "Save waiting: file is busy, retrying…";

/// Explicit outcome returned by every code-tab save attempt so close and quit flows make
/// decisions directly from verified disk results instead of inferring from UI flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveAttemptResult {
    /// Bytes were written to disk, or the current buffer was verified already on disk.
    Saved,
    /// Save is waiting on an in-flight formatter or a transient file-lock backoff retry.
    WaitingRetry,
    /// Disk file was externally modified, deleted, or replaced; buffer & pending format kept.
    DiskConflict,
    /// Write failed permanently or lock retries were exhausted; buffer & pending format kept.
    Failed,
}

/// Follow-up tab/window action produced by [`CloseIntentTracker`] once a save attempt settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostSaveCloseAction {
    None,
    CloseTab(TabId),
    QuitWindow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CloseChoice {
    Discard,
    Cancel,
    Save,
}

impl CloseChoice {
    fn next(self, backwards: bool) -> Self {
        match (self, backwards) {
            (Self::Discard, false) | (Self::Save, true) => Self::Cancel,
            (Self::Cancel, false) | (Self::Discard, true) => Self::Save,
            (Self::Save, false) | (Self::Cancel, true) => Self::Discard,
        }
    }
}

/// Tracks deferred "Save & Close" and "Save All & Quit" intents while files are formatting or
/// waiting for transient OS file locks to clear.
#[derive(Debug, Default)]
pub(crate) struct CloseIntentTracker {
    waiting_close_tabs: HashSet<TabId>,
    // Several format jobs or lock retries can fail in one frame. Show one prompt at a time.
    failed_closes: VecDeque<TabId>,
    waiting_quit_tabs: Option<HashSet<TabId>>,
}

impl CloseIntentTracker {
    fn close_prompt(&self) -> Option<TabId> {
        self.failed_closes.front().copied()
    }

    pub fn apply_single_tab_save_and_close(
        &mut self,
        tab_id: TabId,
        result: SaveAttemptResult,
    ) -> PostSaveCloseAction {
        self.cancel_tab_close(tab_id);
        match result {
            SaveAttemptResult::Saved => PostSaveCloseAction::CloseTab(tab_id),
            SaveAttemptResult::WaitingRetry => {
                self.waiting_close_tabs.insert(tab_id);
                PostSaveCloseAction::None
            }
            SaveAttemptResult::DiskConflict | SaveAttemptResult::Failed => {
                self.failed_closes.push_back(tab_id);
                PostSaveCloseAction::None
            }
        }
    }

    pub fn begin_save_all_and_quit(
        &mut self,
        outcomes: &[(TabId, SaveAttemptResult)],
        has_remaining_dirty_tabs: bool,
    ) -> PostSaveCloseAction {
        let mut waiting = HashSet::new();
        let mut any_failed_or_conflicted = false;
        for &(tab_id, result) in outcomes {
            match result {
                SaveAttemptResult::Saved => {
                    self.waiting_close_tabs.remove(&tab_id);
                }
                SaveAttemptResult::WaitingRetry => {
                    waiting.insert(tab_id);
                }
                SaveAttemptResult::DiskConflict | SaveAttemptResult::Failed => {
                    self.waiting_close_tabs.remove(&tab_id);
                    any_failed_or_conflicted = true;
                }
            }
        }
        if any_failed_or_conflicted {
            self.waiting_quit_tabs = None;
            return PostSaveCloseAction::None;
        }
        if !waiting.is_empty() {
            self.waiting_quit_tabs = Some(waiting);
            return PostSaveCloseAction::None;
        }
        self.waiting_quit_tabs = None;
        if has_remaining_dirty_tabs {
            PostSaveCloseAction::None
        } else {
            PostSaveCloseAction::QuitWindow
        }
    }

    pub fn on_tab_save_attempt(
        &mut self,
        tab_id: TabId,
        result: SaveAttemptResult,
        has_remaining_dirty_tabs: bool,
    ) -> PostSaveCloseAction {
        if let Some(waiting) = self.waiting_quit_tabs.as_mut() {
            match result {
                SaveAttemptResult::Saved => {
                    waiting.remove(&tab_id);
                    self.waiting_close_tabs.remove(&tab_id);
                    if waiting.is_empty() {
                        self.waiting_quit_tabs = None;
                        if !has_remaining_dirty_tabs {
                            self.waiting_close_tabs.clear();
                            return PostSaveCloseAction::QuitWindow;
                        }
                    }
                    return PostSaveCloseAction::None;
                }
                SaveAttemptResult::WaitingRetry => {
                    return PostSaveCloseAction::None;
                }
                SaveAttemptResult::DiskConflict | SaveAttemptResult::Failed => {
                    self.waiting_quit_tabs = None;
                    self.waiting_close_tabs.remove(&tab_id);
                    return PostSaveCloseAction::None;
                }
            }
        }

        if self.is_waiting_to_close_tab(tab_id) {
            self.apply_single_tab_save_and_close(tab_id, result)
        } else {
            PostSaveCloseAction::None
        }
    }

    /// Editing, renaming, or reloading a buffer invalidates a pending window quit.
    pub fn cancel_for_tab(&mut self, tab_id: TabId) {
        self.cancel_tab_close(tab_id);
        self.waiting_quit_tabs = None;
    }

    pub fn cancel_tab_close(&mut self, tab_id: TabId) {
        self.failed_closes.retain(|&id| id != tab_id);
        self.waiting_close_tabs.remove(&tab_id);
    }

    pub fn on_tab_closed(&mut self, tab_id: TabId) {
        self.cancel_tab_close(tab_id);
        if self
            .waiting_quit_tabs
            .as_ref()
            .is_some_and(|waiting| waiting.contains(&tab_id))
        {
            // This tab disappeared before its save completed.
            self.waiting_quit_tabs = None;
        }
    }

    pub fn cancel_all(&mut self) {
        self.failed_closes.clear();
        self.waiting_close_tabs.clear();
        self.waiting_quit_tabs = None;
    }

    pub fn clear(&mut self) {
        self.cancel_all();
    }

    pub fn is_waiting_to_close_tab(&self, tab_id: TabId) -> bool {
        self.waiting_close_tabs.contains(&tab_id)
    }

    pub fn waiting_close_tab(&self, preferred: Option<TabId>) -> Option<TabId> {
        if let Some(id) = preferred
            && self.waiting_close_tabs.contains(&id)
        {
            return Some(id);
        }
        self.waiting_close_tabs.iter().copied().min()
    }

    pub fn is_waiting_to_quit(&self) -> bool {
        self.waiting_quit_tabs.is_some()
    }

    pub fn waiting_quit_count(&self) -> usize {
        self.waiting_quit_tabs.as_ref().map_or(0, HashSet::len)
    }

    pub fn tracks_tab(&self, tab_id: TabId) -> bool {
        self.waiting_close_tabs.contains(&tab_id)
            || self
                .waiting_quit_tabs
                .as_ref()
                .is_some_and(|set| set.contains(&tab_id))
    }

    pub fn has_any_waiting(&self) -> bool {
        self.waiting_quit_tabs.is_some() || !self.waiting_close_tabs.is_empty()
    }
}

/// Cached `Ctrl+S` formatted buffer awaiting disk write retry (or preserved on conflict/failure).
/// Reused across lock retries while BOTH `edit_version` and `target_path` are unchanged so retries
/// only perform disk verification + write without re-running the external formatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingFormattedSave {
    pub edit_version: u64,
    pub target_path: PathBuf,
    pub candidate_raw: String,
    pub formatted_by: Option<&'static str>,
    pub skipped_formatter: Option<&'static str>,
}

/// Per-tab debounced auto-save scheduler (VS Code `afterDelay` style) with bounded backoff retries
/// for transient OS file locks and cached `Ctrl+S` formatted-save takeover.
#[derive(Debug, Default)]
pub(crate) struct AutoSaveScheduler {
    due_ticks: HashMap<TabId, u64>,
    retry_counts: HashMap<TabId, u32>,
    pending_formatted: HashMap<TabId, PendingFormattedSave>,
}

impl AutoSaveScheduler {
    /// Schedules a ~1s idle auto-save after a user edit, discarding any cached formatted result
    /// computed for an earlier buffer version.
    pub fn schedule(&mut self, tab_id: TabId, now_tick: u64) {
        self.retry_counts.remove(&tab_id);
        self.pending_formatted.remove(&tab_id);
        self.due_ticks
            .insert(tab_id, now_tick.saturating_add(AUTO_SAVE_DELAY_TICKS));
    }

    /// Cancels any queued auto-save timer when `Ctrl+S` takes over saving a tab, while preserving
    /// BOTH `retry_counts` (so lock backoff progress continues) and `pending_formatted` (so `Ctrl+S`
    /// can reuse a valid cached formatted result when buffer content and target path match).
    pub fn take_over_for_manual_save(&mut self, tab_id: TabId) {
        self.due_ticks.remove(&tab_id);
    }

    /// Stops automatic retries (e.g. on disk conflict, permanent write error, or retry exhaustion)
    /// while PRESERVING any cached `pending_formatted` result so unsaved formatted work is never
    /// dropped.
    pub fn stop_retrying(&mut self, tab_id: TabId) {
        self.due_ticks.remove(&tab_id);
        self.retry_counts.remove(&tab_id);
    }

    /// Stops automatic retries while storing/preserving `pending` so the pending formatted result
    /// remains available after a conflict, write failure, or retry exhaustion.
    pub fn stop_retrying_with_formatted(&mut self, tab_id: TabId, pending: PendingFormattedSave) {
        self.due_ticks.remove(&tab_id);
        self.retry_counts.remove(&tab_id);
        self.pending_formatted.insert(tab_id, pending);
    }

    /// Re-schedules auto-save after a transient file lock (such as Windows sharing violation)
    /// using stepped backoff (250ms, 500ms, 1s, then 2s). Returns `false` once retries expire,
    /// preserving any cached `pending_formatted` result.
    pub fn schedule_retry(&mut self, tab_id: TabId, now_tick: u64) -> bool {
        let attempt = self.retry_counts.get(&tab_id).copied().unwrap_or(0) + 1;
        if attempt > AUTO_SAVE_MAX_LOCK_RETRIES {
            self.stop_retrying(tab_id);
            return false;
        }
        let delay_ticks = match attempt {
            1 => 16,      // ~250 ms
            2 => 32,      // ~500 ms
            3..=12 => 63, // ~1.0 s
            _ => 125,     // ~2.0 s
        };
        self.retry_counts.insert(tab_id, attempt);
        self.due_ticks
            .insert(tab_id, now_tick.saturating_add(delay_ticks));
        true
    }

    /// Schedules a lock retry while caching a pre-computed `Ctrl+S` formatted save so retries
    /// reuse the formatted text without re-invoking the external formatter. Even if lock retries
    /// are exhausted (`false`), `pending` is preserved so it is never silently lost.
    pub fn schedule_retry_with_formatted(
        &mut self,
        tab_id: TabId,
        now_tick: u64,
        pending: PendingFormattedSave,
    ) -> bool {
        self.pending_formatted.insert(tab_id, pending);
        self.schedule_retry(tab_id, now_tick)
    }

    /// Takes a cached formatted save if and only if BOTH its `edit_version` and `target_path`
    /// match the tab's current buffer version and file path; stale entries are discarded.
    pub fn take_valid_pending_formatted(
        &mut self,
        tab_id: TabId,
        current_edit_version: u64,
        current_target_path: &std::path::Path,
    ) -> Option<PendingFormattedSave> {
        let pending = self.pending_formatted.remove(&tab_id)?;
        if pending.edit_version == current_edit_version
            && pending.target_path == current_target_path
        {
            Some(pending)
        } else {
            None
        }
    }

    /// Returns `true` if `tab_id` has a cached formatted save matching its current `edit_version`
    /// and `target_path` (even when `code.dirty` is `false` because the pre-format buffer was
    /// already auto-saved).
    pub fn has_pending_formatted_save(
        &self,
        tab_id: TabId,
        current_edit_version: u64,
        current_target_path: &std::path::Path,
    ) -> bool {
        self.pending_formatted.get(&tab_id).is_some_and(|p| {
            p.edit_version == current_edit_version && p.target_path == current_target_path
        })
    }

    pub fn has_scheduled_save(&self, tab_id: TabId) -> bool {
        self.due_ticks.contains_key(&tab_id)
    }

    pub fn discard_pending_formatted(&mut self, tab_id: TabId) {
        self.pending_formatted.remove(&tab_id);
    }

    pub fn retry_count(&self, tab_id: TabId) -> u32 {
        self.retry_counts.get(&tab_id).copied().unwrap_or(0)
    }

    pub fn cancel(&mut self, tab_id: TabId) {
        self.due_ticks.remove(&tab_id);
        self.retry_counts.remove(&tab_id);
        self.pending_formatted.remove(&tab_id);
    }

    pub fn clear(&mut self) {
        self.due_ticks.clear();
        self.retry_counts.clear();
        self.pending_formatted.clear();
    }

    pub fn take_due(&mut self, now_tick: u64) -> Vec<TabId> {
        let mut ready = Vec::new();
        self.due_ticks.retain(|&tab_id, &mut due| {
            if now_tick >= due {
                ready.push(tab_id);
                false
            } else {
                true
            }
        });
        ready.sort_unstable();
        ready
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveOrigin {
    Auto,
    ManualDirect,
    ForceOverwrite,
}

#[derive(Debug)]
struct BgFormatResult {
    tab_id: TabId,
    workspace_gen: u64,
    edit_version: u64,
    format_seq: u64,
    target_path: PathBuf,
    outcome: FormatOutcome,
}

pub(crate) fn should_apply_bg_format_result(
    result_workspace_gen: u64,
    current_workspace_gen: u64,
    result_edit_version: u64,
    current_edit_version: u64,
    result_format_seq: u64,
    latest_format_seq: Option<u64>,
    result_target_path: &std::path::Path,
    current_target_path: &std::path::Path,
) -> bool {
    result_workspace_gen == current_workspace_gen
        && result_edit_version == current_edit_version
        && latest_format_seq == Some(result_format_seq)
        && result_target_path == current_target_path
}

pub(crate) fn clamp_cursor_position(pos: Position, text: &str) -> Position {
    let mut line_count = 0u32;
    let mut target_line_len = 0u32;
    for (idx, line) in text.split('\n').enumerate() {
        let idx_u32 = idx as u32;
        line_count = idx_u32 + 1;
        if idx_u32 == pos.line {
            target_line_len = line.trim_end_matches('\r').chars().count() as u32;
        }
    }
    let max_line = line_count.saturating_sub(1);
    if pos.line > max_line {
        let last_len = text
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .trim_end_matches('\r')
            .chars()
            .count() as u32;
        Position {
            line: max_line,
            character: pos.character.min(last_len),
        }
    } else {
        Position {
            line: pos.line,
            character: pos.character.min(target_line_len),
        }
    }
}

/// Computes the minimal UTF-16 code-unit range in `old` and the replacement slice in `new`
/// needed to transform `old` into `new`, preserving undo history via `replace_text_in_range`.
pub(crate) fn compute_minimal_utf16_edit<'a>(
    old: &str,
    new: &'a str,
) -> Option<(std::ops::Range<usize>, &'a str)> {
    let mut prefix_bytes = 0usize;
    let mut prefix_utf16 = 0usize;
    for (oc, nc) in old.chars().zip(new.chars()) {
        if oc != nc {
            break;
        }
        prefix_bytes += oc.len_utf8();
        prefix_utf16 += oc.len_utf16();
    }

    let old_rem = &old[prefix_bytes..];
    let new_rem = &new[prefix_bytes..];
    let mut suffix_bytes = 0usize;
    for (oc, nc) in old_rem.chars().rev().zip(new_rem.chars().rev()) {
        if oc != nc {
            break;
        }
        suffix_bytes += oc.len_utf8();
    }

    let old_mid_end = old.len().saturating_sub(suffix_bytes);
    let new_mid_end = new.len().saturating_sub(suffix_bytes);
    let old_mid = &old[prefix_bytes..old_mid_end];
    let new_mid = &new[prefix_bytes..new_mid_end];
    if old_mid.is_empty() && new_mid.is_empty() {
        return None;
    }

    let old_mid_utf16 = old_mid.encode_utf16().count();
    Some((prefix_utf16..(prefix_utf16 + old_mid_utf16), new_mid))
}

pub(crate) fn files_mode_search_intent(query: &str) -> SearchIntent {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        SearchIntent::Empty
    } else {
        SearchIntent::FindFiles {
            query: trimmed.to_string(),
        }
    }
}

pub struct LaunchConfig {
    pub workspace_root: PathBuf,
    pub open_url: Option<String>,
    pub dump_telemetry_path: Option<PathBuf>,
}

pub struct OveWorkbench {
    pub palette: OvePalette,
    pub workspace_root: PathBuf,
    pub layout_state_path: PathBuf,
    pub dump_telemetry_path: Option<PathBuf>,

    pub left_tab: LeftTab,
    pub show_sidebar: bool,
    pub show_terminals: bool,
    pub focus_zone: FocusZone,
    pub focus_epoch: u64,
    pub active_terminal_id: u64,

    // Search & project index
    pub search_input: Entity<InputState>,
    pub search_mode: SearchMode,
    pub search_intent: SearchIntent,
    pub web_search_target: WebSearchTarget,
    pub search_matches: Vec<SearchMatch>,
    pub search_selected_idx: usize,
    pub project_index: ProjectIndex,
    pub index_ready: bool,
    pub root_collapsed: bool,
    pub collapsed_dirs: HashSet<String>,
    pub visible_tree_rows: Vec<VisibleTreeRow>,
    pub files_tree_scroll_handle: UniformListScrollHandle,
    pub selected_tree_path: Option<String>,
    pub files_context_menu: Option<(FilesContextMenuTarget, Point<Pixels>)>,
    pub file_action: Option<FileTreeAction>,
    pub file_action_error: Option<String>,
    pub file_action_input: Entity<InputState>,
    pub(crate) suppress_blank_create_mouse_up: bool,
    pub recent_history: RecentHistory,

    // Git diff
    pub git_summary: GitDiffSummary,
    pub git_file_status_map: HashMap<String, ove_core::FileChangeKind>,
    pub git_dir_status_dots: HashMap<String, ove_core::FileChangeKind>,
    pub commit_input: Entity<TextareaState>,
    pub show_branch_picker: bool,
    pub(crate) git_status_ready: bool,
    pub(crate) git_busy: bool,
    pub(crate) git_action_error: Option<String>,
    pub(crate) git_history_rows: Option<Vec<GitCommitSummary>>,
    pub(crate) git_branch_input: Entity<InputState>,

    // Unified center stage
    pub tabs: TabManager,
    pub tab_bar_scroll_handle: ScrollHandle,
    sidebar_zoom: u16,
    center_zoom: u16,
    terminal_zoom: u16,
    pub show_web_menu: bool,
    pub code_editors: HashMap<TabId, Entity<EditorState>>,
    code_savepoints: HashMap<TabId, EditSavepointTracker>,
    pending_editor_history_op: HashMap<TabId, EditorHistoryOp>,
    suppress_editor_change_tab: Option<TabId>,
    auto_save_scheduler: AutoSaveScheduler,
    tab_edit_versions: HashMap<TabId, u64>,
    latest_format_seq: HashMap<TabId, u64>,
    next_format_seq: u64,
    bg_format_results: Arc<Mutex<Vec<BgFormatResult>>>,
    pub web_lifecycle: Entity<WebLifecycleCoordinator>,
    pub web_hosts: HashMap<TabId, Entity<WebSurfaceHost>>,
    pub web_url_inputs: HashMap<TabId, Entity<InputState>>,
    web_url_pending_sync: HashSet<TabId>,
    web_zoom_toasts: WebZoomToastTracker,
    pub diff_contents: HashMap<TabId, Vec<DiffLine>>,
    pub diff_loading: HashSet<TabId>,
    diff_scheduler: DiffTaskScheduler,
    bg_diff_results: Arc<Mutex<Vec<BgDiffResult>>>,
    close_choice: CloseChoice,
    pub pending_close_window_dirty: bool,
    close_intents: CloseIntentTracker,
    tab_subscriptions: HashMap<TabId, Subscription>,

    // Right integrated terminals
    pub layout_state: WorkspaceLayoutState,
    workspace_generation: u64,
    main_columns_rev: u64,
    terminal_layout_rev: u64,
    pub next_terminal_id: u64,
    pub terminal_panes: HashMap<u64, Entity<TerminalPaneView>>,
    terminal_subscriptions: HashMap<u64, Subscription>,

    // Telemetry & background workers
    pub telemetry: TelemetryTracker,
    pub last_status_notice: Option<String>,
    status_notice_tick: u64,
    current_tick: u64,
    workspace_watcher: Option<WorkspaceWatcher>,
    bg_index_slot: Arc<Mutex<Option<ProjectIndex>>>,
    bg_index_inflight: Arc<std::sync::atomic::AtomicBool>,
    bg_index_pending: bool,
    bg_git_state: Arc<Mutex<BgGitSyncState>>,
    bg_disk_sync_state: Arc<Mutex<BgDiskSyncState>>,
    pending_diff_tabs_refresh: bool,
    pending_tree_refresh: bool,
    pending_content_refresh: bool,
    pending_changed_paths: HashSet<String>,
    pending_check_all_open_files: bool,
    last_fs_event_tick: u64,
    root_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl OveWorkbench {
    pub fn new(
        config: LaunchConfig,
        mut telemetry: TelemetryTracker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        telemetry.mark_window_ready();

        let layout_state_path = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("ove")
            .join(format!(
                "layout-v2-{:x}.json",
                stable_hash(&config.workspace_root)
            ));
        let layout_state = WorkspaceLayoutState::load_or_default(&layout_state_path);
        let next_terminal_id = layout_state
            .terminal_tree
            .as_ref()
            .map(|t| t.max_pane_id())
            .unwrap_or(0)
            + 1;

        let search_mode = SearchMode::Files;
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(search_mode.placeholder()));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = state.read(cx).value().to_string();
                    this.on_search_changed(&query, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.on_search_submit(window, cx);
                }
                InputEvent::Focus => {
                    this.release_all_webview_focus(cx);
                    this.set_focus_zone(FocusZone::Search);
                    cx.notify();
                }
                InputEvent::Blur => {}
            },
        ));

        // Spawn real terminal sessions for every leaf in the restored/default split layout
        let mut terminal_panes = HashMap::new();
        let mut terminal_subscriptions = HashMap::new();
        let pane_ids = layout_state
            .terminal_tree
            .as_ref()
            .map(|t| t.pane_ids())
            .unwrap_or_default();
        let active_terminal_id = pane_ids.first().copied().unwrap_or(0);
        for pane_id in pane_ids {
            let root = config.workspace_root.clone();
            let pane = cx.new(|cx| TerminalPaneView::new(pane_id, root, 100, cx));
            let sub = cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &TerminalPaneEvent, window, cx| {
                    this.handle_terminal_event(event.clone(), window, cx);
                },
            );
            terminal_subscriptions.insert(pane_id, sub);
            terminal_panes.insert(pane_id, pane);
        }

        let recent_history = RecentHistory::default();

        let file_action_input = cx.new(|cx| InputState::new(window, cx));
        subscriptions.push(cx.subscribe_in(
            &file_action_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.file_action_error.take().is_some() {
                        this.rebuild_visible_tree_rows();
                    }
                    // The inline icon follows the name, including changes to the extension.
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_file_tree_action(window, cx);
                }
                InputEvent::Focus => {
                    this.release_all_webview_focus(cx);
                    this.set_focus_zone(FocusZone::Search);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.dismiss_blank_create_action_if_empty(cx);
                }
            },
        ));

        let commit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Describe your changes…")
                .rows(3)
        });
        subscriptions.push(cx.subscribe_in(
            &commit_input,
            window,
            |this, _, event: &InputEvent, _window, cx| match event {
                InputEvent::Focus => {
                    this.release_all_webview_focus(cx);
                    this.set_focus_zone(FocusZone::Search);
                    cx.notify();
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        ));

        let git_branch_input = cx.new(|cx| InputState::new(window, cx).placeholder("Branch name"));
        subscriptions.push(cx.subscribe_in(
            &git_branch_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_git_branch(window, cx),
                InputEvent::Focus => {
                    this.release_all_webview_focus(cx);
                    this.set_focus_zone(FocusZone::Search);
                    cx.notify();
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));

        let workspace_watcher = WorkspaceWatcher::start(config.workspace_root.clone()).ok();

        let web_lifecycle = cx.new(|_| WebLifecycleCoordinator::new());

        let mut this = Self {
            palette: OvePalette::warm_paper(),
            workspace_root: config.workspace_root.clone(),
            layout_state_path,
            dump_telemetry_path: config.dump_telemetry_path,
            left_tab: LeftTab::Files,
            show_sidebar: true,
            show_terminals: true,
            focus_zone: FocusZone::Editor,
            focus_epoch: 0,
            active_terminal_id,
            search_input,
            search_mode,
            search_intent: SearchIntent::Empty,
            web_search_target: WebSearchTarget::Empty,
            search_matches: Vec::new(),
            search_selected_idx: 0,
            project_index: ProjectIndex::default(),
            index_ready: false,
            root_collapsed: false,
            collapsed_dirs: HashSet::new(),
            visible_tree_rows: vec![VisibleTreeRow::Root, VisibleTreeRow::IndexingPlaceholder],
            files_tree_scroll_handle: UniformListScrollHandle::new(),
            selected_tree_path: None,
            files_context_menu: None,
            file_action: None,
            file_action_error: None,
            file_action_input,
            suppress_blank_create_mouse_up: false,
            recent_history,
            git_summary: GitDiffSummary::default(),
            git_file_status_map: HashMap::new(),
            git_dir_status_dots: HashMap::new(),
            commit_input,
            show_branch_picker: false,
            git_status_ready: false,
            git_busy: false,
            git_action_error: None,
            git_history_rows: None,
            git_branch_input,
            tabs: TabManager::new(),
            tab_bar_scroll_handle: ScrollHandle::new(),
            sidebar_zoom: 100,
            center_zoom: 100,
            terminal_zoom: 100,
            show_web_menu: false,
            code_editors: HashMap::new(),
            code_savepoints: HashMap::new(),
            pending_editor_history_op: HashMap::new(),
            suppress_editor_change_tab: None,
            auto_save_scheduler: AutoSaveScheduler::default(),
            tab_edit_versions: HashMap::new(),
            latest_format_seq: HashMap::new(),
            next_format_seq: 0,
            bg_format_results: Arc::new(Mutex::new(Vec::new())),
            web_lifecycle,
            web_hosts: HashMap::new(),
            web_url_inputs: HashMap::new(),
            web_url_pending_sync: HashSet::new(),
            web_zoom_toasts: WebZoomToastTracker::default(),
            diff_contents: HashMap::new(),
            diff_loading: HashSet::new(),
            diff_scheduler: DiffTaskScheduler::default(),
            bg_diff_results: Arc::new(Mutex::new(Vec::new())),
            close_choice: CloseChoice::Cancel,
            pending_close_window_dirty: false,
            close_intents: CloseIntentTracker::default(),
            tab_subscriptions: HashMap::new(),
            layout_state,
            workspace_generation: 0,
            main_columns_rev: 0,
            terminal_layout_rev: 0,
            next_terminal_id,
            terminal_panes,
            terminal_subscriptions,
            telemetry,
            last_status_notice: None,
            status_notice_tick: 0,
            current_tick: 0,
            workspace_watcher,
            bg_index_slot: Arc::new(Mutex::new(None)),
            bg_index_inflight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bg_index_pending: false,
            bg_git_state: Arc::new(Mutex::new(BgGitSyncState::default())),
            bg_disk_sync_state: Arc::new(Mutex::new(BgDiskSyncState::default())),
            pending_diff_tabs_refresh: false,
            pending_tree_refresh: false,
            pending_content_refresh: false,
            pending_changed_paths: HashSet::new(),
            pending_check_all_open_files: false,
            last_fs_event_tick: 0,
            root_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };

        // 1. Prioritize immediate editability: open an existing workspace file right away.
        this.open_initial_code_tab(window, cx);
        this.telemetry.mark_editable_ready();

        // Optional `--open-url` CLI flag for scripted technical validation.
        if let Some(raw_url) = config.open_url
            && let Some(normalized) = normalize_address_bar_url(&raw_url)
        {
            let host = raw_url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split('/')
                .next()
                .unwrap_or(&raw_url)
                .to_string();
            this.open_web_tab(normalized, host, window, cx);
        }

        // 2. Kick off background project indexing & Git status (never blocks startup!).
        this.spawn_background_index();
        this.trigger_git_refresh(cx);

        // 3. Start coalesced 16ms (~60Hz) terminal + web nav + background sync timer.
        this.start_coalesced_sync_loop(window, cx);

        // 4. Register clean shutdown hook: warn on unsaved files, otherwise persist & tear down.
        let entity_for_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            entity_for_close
                .update(cx, |wb, cx| wb.request_close_window(window, cx))
                .unwrap_or(true)
        });

        this
    }

    pub fn workspace_name(&self) -> String {
        self.workspace_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workspace_root.to_string_lossy().into_owned())
    }

    pub(crate) fn workspace_icon_asset(&self) -> &'static str {
        let name = self
            .workspace_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        file_icon_asset(name, None, true, self.root_collapsed)
    }

    pub fn workspace_display_path(&self) -> String {
        if let Some(home) = dirs::home_dir()
            && let Ok(rel) = self.workspace_root.strip_prefix(&home)
        {
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            if rel_s.is_empty() {
                return "~".to_string();
            }
            return format!("~/{rel_s}");
        }
        self.workspace_root.to_string_lossy().replace('\\', "/")
    }

    pub fn active_code_rel_path(&self) -> Option<String> {
        match self.tabs.active_tab()?.kind {
            TabKind::Code(ref c) => Some(c.relative_path.clone()),
            _ => None,
        }
    }

    pub fn active_diff_rel_path(&self) -> Option<String> {
        match self.tabs.active_tab()?.kind {
            TabKind::Diff(ref d) => Some(d.relative_path.clone()),
            _ => None,
        }
    }

    fn open_initial_code_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let candidates = [
            "crates/ove-app/src/main.rs",
            "src/main.rs",
            "README.md",
            "Cargo.toml",
            "package.json",
            "AGENTS.md",
        ];
        for rel in candidates {
            if self.workspace_root.join(rel).is_file() {
                self.open_file_by_rel_path(rel, window, cx);
                return;
            }
        }
    }

    pub fn open_file_by_rel_path(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(rel_path, FileOpenSource::Direct, window, cx);
    }

    pub(crate) fn open_search_result(
        &mut self,
        rel_path: &str,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(rel_path, FileOpenSource::Search(line), window, cx);
    }

    fn open_file(
        &mut self,
        rel_path: &str,
        source: FileOpenSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_tree_path = Some(rel_path.to_string());
        let full_path = self.workspace_root.join(rel_path);
        let (content, eol) = match read_code_file(&full_path) {
            Ok(FileOpenResult::Text { content, eol }) => (content, eol),
            Ok(FileOpenResult::Binary { size_bytes }) => {
                self.set_status_notice(format!(
                    "Binary file cannot be edited: {rel_path} ({})",
                    format_byte_size(size_bytes)
                ));
                cx.notify();
                return;
            }
            Ok(FileOpenResult::TooLarge {
                size_bytes,
                limit_bytes,
            }) => {
                self.set_status_notice(format!(
                    "File too large: {rel_path} ({} > {} limit)",
                    format_byte_size(size_bytes),
                    format_byte_size(limit_bytes)
                ));
                cx.notify();
                return;
            }
            Err(err) => {
                self.set_status_notice(format!("Unable to open {rel_path}: {err}"));
                cx.notify();
                return;
            }
        };
        let lang = language_from_path(rel_path).to_string();

        let (tab_id, newly_created) = self.tabs.open_code_tab(CodeTab {
            path: full_path,
            relative_path: rel_path.to_string(),
            language: lang.clone(),
            eol,
            dirty: false,
            disk_conflict: false,
            disk_snapshot: content.clone(),
        });

        if newly_created {
            self.bg_disk_sync_state.lock().invalidate_path(rel_path);
            self.create_editor_for_tab(tab_id, &lang, content, window, cx);
        }

        self.recent_history.on_file_opened(rel_path, source);
        self.scroll_active_tab_into_view();
        self.focus_code_editor_with_epoch_guard(tab_id, window, cx);
        if let FileOpenSource::Search(Some(line)) = source
            && let Some(editor) = self.code_editors.get(&tab_id)
        {
            let target = Position {
                line: line.saturating_sub(1) as u32,
                character: 0,
            };
            editor.update(cx, |s, cx| s.set_cursor_position(target, window, cx));
        }
        cx.notify();
    }

    fn create_editor_for_tab(
        &mut self,
        tab_id: TabId,
        language: &str,
        content: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lang = language.to_string();
        let disk_bytes = content.len();
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .soft_wrap(true)
                .searchable(true)
                .default_value(content)
        });
        let initial_buf_bytes = editor.read(cx).text().len();
        self.code_savepoints.insert(
            tab_id,
            EditSavepointTracker::clean(initial_buf_bytes, disk_bytes),
        );

        let sub = cx.subscribe_in(
            &editor,
            window,
            move |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.suppress_editor_change_tab == Some(tab_id) {
                        return;
                    }
                    let history_op = this.pending_editor_history_op.remove(&tab_id);
                    let is_dirty = {
                        let tracker = this
                            .code_savepoints
                            .entry(tab_id)
                            .or_insert_with(|| EditSavepointTracker::clean(0, 0));
                        let rope = state.read(cx).text();
                        let cur_bytes = rope.len();
                        if let Some(tab) = this.tabs.tabs().iter().find(|t| t.id == tab_id)
                            && let TabKind::Code(code) = &tab.kind
                        {
                            reconcile_editor_dirty_after_change(
                                tracker,
                                history_op,
                                cur_bytes,
                                rope.chunks(),
                                &code.disk_snapshot,
                                code.eol,
                            )
                        } else {
                            match history_op {
                                None => tracker.record_edit(),
                                Some(EditorHistoryOp::Undo) => tracker.record_undo(),
                                Some(EditorHistoryOp::Redo) => tracker.record_redo(),
                            }
                        }
                    };
                    if let Some(tab) = this.tabs.tab_mut(tab_id)
                        && let TabKind::Code(code) = &mut tab.kind
                    {
                        code.dirty = is_dirty;
                    }
                    let ver = this.tab_edit_versions.entry(tab_id).or_insert(0);
                    *ver = ver.wrapping_add(1);
                    this.latest_format_seq.remove(&tab_id);
                    this.close_intents.cancel_for_tab(tab_id);
                    this.pending_close_window_dirty = false;
                    if is_dirty {
                        this.auto_save_scheduler.schedule(tab_id, this.current_tick);
                    } else {
                        this.auto_save_scheduler.cancel(tab_id);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => {
                    let (pos, line_text) = {
                        let ed = state.read(cx);
                        let pos = ed.cursor_position();
                        let line_str =
                            extract_line_from_chunks(ed.text().chunks(), pos.line as usize);
                        (pos, line_str)
                    };
                    let (end_col, _) = logical_line_end_col_and_indent(&line_text, 0);
                    let eol_str = match this
                        .tabs
                        .tabs()
                        .iter()
                        .find(|t| t.id == tab_id)
                        .map(|t| &t.kind)
                    {
                        Some(TabKind::Code(code)) if code.eol == LineEnding::Crlf => "\r\n",
                        Some(TabKind::Code(code)) if code.eol == LineEnding::Mixed => {
                            if line_text.ends_with("\r\n") || line_text.ends_with('\r') {
                                "\r\n"
                            } else {
                                "\n"
                            }
                        }
                        _ => "\n",
                    };
                    this.pending_editor_history_op.remove(&tab_id);
                    state.update(cx, |s, cx| {
                        s.set_cursor_position(
                            Position {
                                line: pos.line,
                                character: end_col,
                            },
                            window,
                            cx,
                        );
                        s.insert(eol_str, window, cx);
                        s.set_cursor_position(
                            Position {
                                line: pos.line + 1,
                                character: 0,
                            },
                            window,
                            cx,
                        );
                    });
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.on_editor_focused(cx);
                }
                _ => {}
            },
        );
        self.tab_subscriptions.insert(tab_id, sub);
        self.code_editors.insert(tab_id, editor);
    }

    pub fn toggle_web_menu(&mut self, cx: &mut Context<Self>) {
        self.show_web_menu = !self.show_web_menu;
        cx.notify();
    }

    pub(crate) fn sidebar_scale(&self) -> f32 {
        f32::from(self.sidebar_zoom) / 100.0
    }

    pub(crate) fn center_scale(&self) -> f32 {
        f32::from(self.center_zoom) / 100.0
    }

    fn zoom_region(&mut self, region: ZoomRegion, increase: bool, cx: &mut Context<Self>) {
        if self.close_intents.close_prompt().is_some() {
            return;
        }
        if matches!(region, ZoomRegion::Center)
            && let Some(host) = self.tabs.active_id().and_then(|id| self.web_hosts.get(&id))
        {
            host.update(cx, |host, cx| {
                if increase {
                    host.zoom_in(cx);
                } else {
                    host.zoom_out(cx);
                }
            });
            return;
        }

        let (percent, label) = match region {
            ZoomRegion::Sidebar => (&mut self.sidebar_zoom, "Sidebar"),
            ZoomRegion::Center => (&mut self.center_zoom, "Editor"),
            ZoomRegion::Terminal => (&mut self.terminal_zoom, "Terminal"),
        };
        *percent = next_panel_zoom(*percent, increase);
        let notice = format!("{label} · {percent}%");
        if matches!(region, ZoomRegion::Terminal) {
            for pane in self.terminal_panes.values() {
                pane.update(cx, |pane, cx| pane.set_dock_scale(self.terminal_zoom, cx));
            }
        }
        self.set_status_notice(notice);
        cx.notify();
    }

    fn code_tab_path(&self, tab_id: TabId) -> Option<PathBuf> {
        self.tabs.tabs().iter().find_map(|t| match &t.kind {
            TabKind::Code(code) if t.id == tab_id => Some(code.path.clone()),
            _ => None,
        })
    }

    /// Consumes a completed save attempt against any active close/quit intent.
    /// Returns `true` if the window was closed as a result.
    fn apply_post_save_close_action(
        &mut self,
        tab_id: TabId,
        result: SaveAttemptResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let was_waiting_quit = self.close_intents.is_waiting_to_quit();
        let was_waiting_close_tab = self.close_intents.is_waiting_to_close_tab(tab_id);
        let action = self
            .close_intents
            .on_tab_save_attempt(tab_id, result, self.has_dirty_tabs());
        match action {
            PostSaveCloseAction::CloseTab(id) => {
                self.close_tab(id, window, cx);
                false
            }
            PostSaveCloseAction::QuitWindow => {
                self.pending_close_window_dirty = false;
                self.shutdown_all_and_persist(cx);
                window.remove_window();
                true
            }
            PostSaveCloseAction::None => {
                if matches!(
                    result,
                    SaveAttemptResult::DiskConflict | SaveAttemptResult::Failed
                ) {
                    if was_waiting_close_tab && !was_waiting_quit {
                        self.pending_close_window_dirty = false;
                        if self.close_intents.close_prompt() == Some(tab_id) {
                            self.focus_close_prompt(window, cx);
                        }
                    } else if was_waiting_quit || self.pending_close_window_dirty {
                        self.pending_close_window_dirty = false;
                        self.activate_tab(tab_id, window, cx);
                    }
                }
                false
            }
        }
    }

    pub fn save_code_tab(&mut self, tab_id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let res = self.flush_tab_for_close(tab_id, window, cx);
        if !self.apply_post_save_close_action(tab_id, res, window, cx) {
            cx.notify();
        }
    }

    pub fn force_save_code_tab(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.latest_format_seq.remove(&tab_id);
        let current_edit_ver = self.tab_edit_versions.get(&tab_id).copied().unwrap_or(0);
        let res = if let Some(path) = self.code_tab_path(tab_id)
            && let Some(pending) = self.auto_save_scheduler.take_valid_pending_formatted(
                tab_id,
                current_edit_ver,
                &path,
            ) {
            self.commit_formatted_save(
                tab_id,
                pending,
                true,
                SaveOrigin::ForceOverwrite,
                window,
                cx,
            )
        } else {
            self.save_code_tab_inner(tab_id, true, SaveOrigin::ForceOverwrite, cx)
        };
        if !self.apply_post_save_close_action(tab_id, res, window, cx) {
            cx.notify();
        }
    }

    /// VS Code style `Ctrl+S`: takes over any pending auto-save task for the tab (preserving
    /// lock-retry progress), formats with an available formatter (or reuses an already-computed
    /// formatted result when content and target path match), and writes to disk.
    pub fn format_and_save_code_tab(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.code_editors.get(&tab_id) else {
            return;
        };
        let meta = match self.tabs.tabs().iter().find(|t| t.id == tab_id) {
            Some(tab) => match &tab.kind {
                TabKind::Code(code) => {
                    Some((code.path.clone(), code.language.clone(), code.disk_conflict))
                }
                _ => None,
            },
            None => None,
        };
        let Some((path, language, already_conflicted)) = meta else {
            return;
        };

        self.auto_save_scheduler.take_over_for_manual_save(tab_id);

        if already_conflicted {
            self.auto_save_scheduler.stop_retrying(tab_id);
            self.set_status_notice(
                "Save blocked: file changed on disk (Compare, Reload, or Overwrite)",
            );
            let _ = self.apply_post_save_close_action(
                tab_id,
                SaveAttemptResult::DiskConflict,
                window,
                cx,
            );
            cx.notify();
            return;
        }

        let edit_version = self.tab_edit_versions.get(&tab_id).copied().unwrap_or(0);
        if let Some(cached) =
            self.auto_save_scheduler
                .take_valid_pending_formatted(tab_id, edit_version, &path)
        {
            if cached.skipped_formatter.is_none() {
                self.latest_format_seq.remove(&tab_id);
                let res = self.commit_formatted_save(
                    tab_id,
                    cached,
                    false,
                    SaveOrigin::ManualDirect,
                    window,
                    cx,
                );
                if !self.apply_post_save_close_action(tab_id, res, window, cx) {
                    cx.notify();
                }
                return;
            }
        }

        if !language_has_formatter_candidates(&language) {
            self.latest_format_seq.remove(&tab_id);
            let res = self.save_code_tab_inner(tab_id, false, SaveOrigin::ManualDirect, cx);
            let _ = self.apply_post_save_close_action(tab_id, res, window, cx);
            return;
        }

        let raw_text = editor.read(cx).value().to_string();
        self.next_format_seq = self.next_format_seq.wrapping_add(1);
        let format_seq = self.next_format_seq;
        self.latest_format_seq.insert(tab_id, format_seq);

        let workspace_root = self.workspace_root.clone();
        let workspace_gen = self.workspace_generation;
        let results_slot = self.bg_format_results.clone();
        let target_path = path.clone();

        let spawn_res = std::thread::Builder::new()
            .name("ove-format".to_string())
            .spawn(move || {
                let outcome = format_code(&workspace_root, &path, &language, &raw_text);
                results_slot.lock().push(BgFormatResult {
                    tab_id,
                    workspace_gen,
                    edit_version,
                    format_seq,
                    target_path,
                    outcome,
                });
            });
        if spawn_res.is_err() {
            self.latest_format_seq.remove(&tab_id);
            let res = self.save_code_tab_inner(tab_id, false, SaveOrigin::ManualDirect, cx);
            let _ = self.apply_post_save_close_action(tab_id, res, window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn format_and_save_active_code_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active_id()
            && self.code_editors.contains_key(&id)
        {
            self.format_and_save_code_tab(id, window, cx);
        }
    }

    /// Runs a scheduled ~1s auto-save or lock-backoff retry. Returns `true` if the window closed.
    fn auto_save_code_tab(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let current_edit_ver = self.tab_edit_versions.get(&tab_id).copied().unwrap_or(0);
        if let Some(path) = self.code_tab_path(tab_id)
            && let Some(pending) = self.auto_save_scheduler.take_valid_pending_formatted(
                tab_id,
                current_edit_ver,
                &path,
            )
        {
            let res =
                self.commit_formatted_save(tab_id, pending, false, SaveOrigin::Auto, window, cx);
            return self.apply_post_save_close_action(tab_id, res, window, cx);
        }

        let tab_state = self.tabs.tabs().iter().find_map(|t| match &t.kind {
            TabKind::Code(code) if t.id == tab_id => Some((code.dirty, code.disk_conflict)),
            _ => None,
        });
        let Some((is_dirty, is_conflicted)) = tab_state else {
            self.auto_save_scheduler.cancel(tab_id);
            return false;
        };
        if is_conflicted {
            self.auto_save_scheduler.stop_retrying(tab_id);
            return self.apply_post_save_close_action(
                tab_id,
                SaveAttemptResult::DiskConflict,
                window,
                cx,
            );
        }
        let should_run = is_dirty
            || self.auto_save_scheduler.retry_count(tab_id) > 0
            || self.close_intents.tracks_tab(tab_id);
        if !should_run {
            self.auto_save_scheduler.cancel(tab_id);
            return false;
        }
        let res = self.save_code_tab_inner(tab_id, false, SaveOrigin::Auto, cx);
        self.apply_post_save_close_action(tab_id, res, window, cx)
    }

    /// Applies a finished off-thread format job if still current.
    /// Returns `(ui_changed, window_closed)`.
    fn finish_format_and_save_code_tab(
        &mut self,
        result: BgFormatResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (bool, bool) {
        let current_edit_ver = self
            .tab_edit_versions
            .get(&result.tab_id)
            .copied()
            .unwrap_or(0);
        let Some(current_path) = self.code_tab_path(result.tab_id) else {
            return (false, false);
        };
        if !should_apply_bg_format_result(
            result.workspace_gen,
            self.workspace_generation,
            result.edit_version,
            current_edit_ver,
            result.format_seq,
            self.latest_format_seq.get(&result.tab_id).copied(),
            &result.target_path,
            &current_path,
        ) {
            return (false, false);
        }
        self.latest_format_seq.remove(&result.tab_id);

        let tab_id = result.tab_id;
        let Some(editor) = self.code_editors.get(&tab_id).cloned() else {
            return (false, false);
        };
        let current_raw = editor.read(cx).value().to_string();
        let (candidate_raw, formatted_by, skipped_formatter) = match result.outcome {
            FormatOutcome::Formatted { text, formatter } => (text, Some(formatter), None),
            FormatOutcome::Unchanged { .. } | FormatOutcome::Unavailable => {
                (current_raw, None, None)
            }
            FormatOutcome::Failed { formatter, .. } => (current_raw, None, Some(formatter)),
        };

        let pending = PendingFormattedSave {
            edit_version: current_edit_ver,
            target_path: current_path,
            candidate_raw,
            formatted_by,
            skipped_formatter,
        };
        let res = self.commit_formatted_save(
            tab_id,
            pending,
            false,
            SaveOrigin::ManualDirect,
            window,
            cx,
        );
        let window_closed = self.apply_post_save_close_action(tab_id, res, window, cx);
        (true, window_closed)
    }

    fn commit_formatted_save(
        &mut self,
        tab_id: TabId,
        pending: PendingFormattedSave,
        force: bool,
        origin: SaveOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SaveAttemptResult {
        let current_edit_ver = self.tab_edit_versions.get(&tab_id).copied().unwrap_or(0);
        if pending.edit_version != current_edit_ver {
            self.auto_save_scheduler.discard_pending_formatted(tab_id);
            return SaveAttemptResult::Failed;
        }

        let Some(editor) = self.code_editors.get(&tab_id).cloned() else {
            self.auto_save_scheduler.cancel(tab_id);
            return SaveAttemptResult::Failed;
        };
        let meta = match self.tabs.tab_mut(tab_id) {
            Some(tab) => match &tab.kind {
                TabKind::Code(code) => Some((
                    code.relative_path.clone(),
                    code.path.clone(),
                    code.eol,
                    code.disk_snapshot.clone(),
                    code.disk_conflict,
                )),
                _ => None,
            },
            None => None,
        };
        let Some((relative_path, path, eol, expected_snapshot, already_conflicted)) = meta else {
            self.auto_save_scheduler.cancel(tab_id);
            return SaveAttemptResult::Failed;
        };

        if pending.target_path != path {
            self.auto_save_scheduler.discard_pending_formatted(tab_id);
            return SaveAttemptResult::Failed;
        }

        if !force && already_conflicted {
            self.auto_save_scheduler
                .stop_retrying_with_formatted(tab_id, pending);
            if origin != SaveOrigin::Auto || self.close_intents.tracks_tab(tab_id) {
                self.set_status_notice(
                    "Save blocked: file changed on disk (Compare, Reload, or Overwrite)",
                );
            }
            return SaveAttemptResult::DiskConflict;
        }

        let current_raw = editor.read(cx).value().to_string();

        // Check & write disk BEFORE mutating the editor buffer so a disk conflict or transient
        // lock never alters or discards the user's edited content.
        let final_text = eol.apply(&pending.candidate_raw);
        match save_code_file_checked(&path, &final_text, &expected_snapshot, force) {
            Ok(SaveCheckOutcome::Saved) => {
                self.auto_save_scheduler.cancel(tab_id);
                let detected_eol = LineEnding::detect(&final_text);
                let saved_disk_bytes = final_text.len();

                if pending.formatted_by.is_some()
                    && let Some((range_utf16, replacement)) =
                        compute_minimal_utf16_edit(&current_raw, &pending.candidate_raw)
                {
                    let prev_cursor = editor.read(cx).cursor_position();
                    let clamped_cursor = clamp_cursor_position(prev_cursor, &pending.candidate_raw);
                    // GPUI dispatches Change after the editor update. Scope suppression
                    // to the effects queued for this replacement, preserving other edits.
                    cx.defer_in(window, move |this, _, _| {
                        this.suppress_editor_change_tab = Some(tab_id);
                    });
                    editor.update(cx, |s, cx| {
                        <EditorState as EntityInputHandler>::replace_text_in_range(
                            s,
                            Some(range_utf16),
                            replacement,
                            window,
                            cx,
                        );
                        s.set_cursor_position(clamped_cursor, window, cx);
                    });
                    cx.defer_in(window, |this, _, _| {
                        this.suppress_editor_change_tab = None;
                    });
                    let ver = self.tab_edit_versions.entry(tab_id).or_insert(0);
                    *ver = ver.wrapping_add(1);
                    self.pending_editor_history_op.remove(&tab_id);
                    let bytes = editor.read(cx).text().len();
                    let tracker = self
                        .code_savepoints
                        .entry(tab_id)
                        .or_insert_with(|| EditSavepointTracker::clean(bytes, saved_disk_bytes));
                    tracker.record_edit();
                    tracker.mark_saved(bytes, saved_disk_bytes);
                } else {
                    let bytes = editor.read(cx).text().len();
                    self.code_savepoints
                        .entry(tab_id)
                        .or_insert_with(|| EditSavepointTracker::clean(bytes, saved_disk_bytes))
                        .mark_saved(bytes, saved_disk_bytes);
                }

                if let Some(tab) = self.tabs.tab_mut(tab_id)
                    && let TabKind::Code(code) = &mut tab.kind
                {
                    code.eol = if eol == LineEnding::Crlf && !final_text.contains('\n') {
                        LineEnding::Crlf
                    } else {
                        detected_eol
                    };
                    code.dirty = false;
                    code.disk_conflict = false;
                    code.disk_snapshot = final_text;
                }
                self.bg_disk_sync_state
                    .lock()
                    .invalidate_path(&relative_path);
                remove_pending_changed_path(&mut self.pending_changed_paths, &relative_path);
                if origin == SaveOrigin::ForceOverwrite {
                    self.set_status_notice("Overwrote disk");
                } else if let Some(fmt) = pending.formatted_by {
                    self.set_status_notice(format!("Formatted & saved ({fmt})"));
                } else if let Some(fmt) = pending.skipped_formatter {
                    self.set_status_notice(format!("Saved ({fmt} skipped)"));
                } else {
                    self.set_status_notice("Saved");
                }
                self.pending_diff_tabs_refresh = true;
                if self.pending_close_window_dirty && !self.has_dirty_tabs() {
                    self.pending_close_window_dirty = false;
                }
                self.trigger_git_refresh(cx);
                SaveAttemptResult::Saved
            }
            Ok(SaveCheckOutcome::DiskConflict) => {
                self.auto_save_scheduler
                    .stop_retrying_with_formatted(tab_id, pending);
                if let Some(tab) = self.tabs.tab_mut(tab_id)
                    && let TabKind::Code(code) = &mut tab.kind
                {
                    code.disk_conflict = true;
                }
                self.set_status_notice(match origin {
                    SaveOrigin::Auto => {
                        "Auto-save paused: file changed on disk (Compare, Reload, or Overwrite)"
                    }
                    SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                        "Save blocked: file changed on disk (Compare, Reload, or Overwrite)"
                    }
                });
                self.trigger_git_refresh(cx);
                SaveAttemptResult::DiskConflict
            }
            Err(err) => {
                let should_retry_lock = !force
                    && matches!(origin, SaveOrigin::Auto | SaveOrigin::ManualDirect)
                    && is_transient_file_lock_error(&err);
                if should_retry_lock {
                    if self.auto_save_scheduler.schedule_retry_with_formatted(
                        tab_id,
                        self.current_tick,
                        pending,
                    ) {
                        self.set_status_notice(match origin {
                            SaveOrigin::Auto => AUTO_SAVE_WAITING_NOTICE,
                            SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                                SAVE_WAITING_NOTICE
                            }
                        });
                        SaveAttemptResult::WaitingRetry
                    } else {
                        // `schedule_retry_with_formatted` preserved `pending` when retries expired.
                        self.set_status_notice(match origin {
                            SaveOrigin::Auto => format!("Auto-save failed: {err}"),
                            SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                                format!("Save failed: {err}")
                            }
                        });
                        SaveAttemptResult::Failed
                    }
                } else {
                    self.auto_save_scheduler
                        .stop_retrying_with_formatted(tab_id, pending);
                    self.set_status_notice(match origin {
                        SaveOrigin::Auto => format!("Auto-save failed: {err}"),
                        SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                            format!("Save failed: {err}")
                        }
                    });
                    SaveAttemptResult::Failed
                }
            }
        }
    }

    fn save_code_tab_inner(
        &mut self,
        tab_id: TabId,
        force: bool,
        origin: SaveOrigin,
        cx: &mut Context<Self>,
    ) -> SaveAttemptResult {
        let Some(editor) = self.code_editors.get(&tab_id) else {
            return SaveAttemptResult::Failed;
        };
        let raw_text = editor.read(cx).value().to_string();
        let meta = match self.tabs.tab_mut(tab_id) {
            Some(tab) => match &tab.kind {
                TabKind::Code(code) => Some((
                    code.relative_path.clone(),
                    code.path.clone(),
                    code.eol,
                    code.disk_snapshot.clone(),
                    code.dirty,
                    code.disk_conflict,
                )),
                _ => None,
            },
            None => None,
        };

        let Some((relative_path, path, eol, expected_snapshot, is_dirty, already_conflicted)) =
            meta
        else {
            return SaveAttemptResult::Failed;
        };

        let was_retrying = self.auto_save_scheduler.retry_count(tab_id) > 0;
        if origin != SaveOrigin::Auto {
            self.auto_save_scheduler.take_over_for_manual_save(tab_id);
        }

        if !force && already_conflicted {
            self.auto_save_scheduler.stop_retrying(tab_id);
            if origin != SaveOrigin::Auto || self.close_intents.tracks_tab(tab_id) {
                self.set_status_notice(
                    "Save blocked: file changed on disk (Compare, Reload, or Overwrite)",
                );
                cx.notify();
            }
            return SaveAttemptResult::DiskConflict;
        }

        // Preserve the file's original line-ending style (e.g. CRLF on Windows workspaces).
        let text = eol.apply(&raw_text);

        let result = match save_code_file_checked(&path, &text, &expected_snapshot, force) {
            Ok(SaveCheckOutcome::Saved) => {
                self.auto_save_scheduler.cancel(tab_id);
                let detected_eol = LineEnding::detect(&text);
                let saved_disk_bytes = text.len();
                let saved_buf_bytes = self
                    .code_editors
                    .get(&tab_id)
                    .map(|ed| ed.read(cx).text().len())
                    .unwrap_or(raw_text.len());
                if let Some(tab) = self.tabs.tab_mut(tab_id)
                    && let TabKind::Code(code) = &mut tab.kind
                {
                    code.eol = if eol == LineEnding::Crlf && !text.contains('\n') {
                        LineEnding::Crlf
                    } else {
                        detected_eol
                    };
                    code.dirty = false;
                    code.disk_conflict = false;
                    code.disk_snapshot = text;
                }
                self.code_savepoints
                    .entry(tab_id)
                    .or_insert_with(|| {
                        EditSavepointTracker::clean(saved_buf_bytes, saved_disk_bytes)
                    })
                    .mark_saved(saved_buf_bytes, saved_disk_bytes);
                self.bg_disk_sync_state
                    .lock()
                    .invalidate_path(&relative_path);
                remove_pending_changed_path(&mut self.pending_changed_paths, &relative_path);
                match origin {
                    SaveOrigin::Auto => {
                        if was_retrying
                            && matches!(
                                self.last_status_notice.as_deref(),
                                Some(AUTO_SAVE_WAITING_NOTICE | SAVE_WAITING_NOTICE)
                            )
                        {
                            self.last_status_notice = None;
                        }
                    }
                    SaveOrigin::ManualDirect => self.set_status_notice("Saved"),
                    SaveOrigin::ForceOverwrite => self.set_status_notice("Overwrote disk"),
                }
                self.pending_diff_tabs_refresh = true;
                if self.pending_close_window_dirty && !self.has_dirty_tabs() {
                    self.pending_close_window_dirty = false;
                }
                self.trigger_git_refresh(cx);
                SaveAttemptResult::Saved
            }
            Ok(SaveCheckOutcome::DiskConflict) => {
                self.auto_save_scheduler.stop_retrying(tab_id);
                if let Some(tab) = self.tabs.tab_mut(tab_id)
                    && let TabKind::Code(code) = &mut tab.kind
                {
                    code.disk_conflict = true;
                }
                self.set_status_notice(match origin {
                    SaveOrigin::Auto => {
                        "Auto-save paused: file changed on disk (Compare, Reload, or Overwrite)"
                    }
                    SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                        "Save blocked: file changed on disk (Compare, Reload, or Overwrite)"
                    }
                });
                self.trigger_git_refresh(cx);
                SaveAttemptResult::DiskConflict
            }
            Err(err) => {
                let should_retry_lock = !force
                    && matches!(origin, SaveOrigin::Auto | SaveOrigin::ManualDirect)
                    && (is_dirty
                        || origin == SaveOrigin::ManualDirect
                        || was_retrying
                        || self.close_intents.tracks_tab(tab_id))
                    && is_transient_file_lock_error(&err);
                if should_retry_lock
                    && self
                        .auto_save_scheduler
                        .schedule_retry(tab_id, self.current_tick)
                {
                    self.set_status_notice(match origin {
                        SaveOrigin::Auto => AUTO_SAVE_WAITING_NOTICE,
                        SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                            SAVE_WAITING_NOTICE
                        }
                    });
                    SaveAttemptResult::WaitingRetry
                } else {
                    self.auto_save_scheduler.stop_retrying(tab_id);
                    self.set_status_notice(match origin {
                        SaveOrigin::Auto => format!("Auto-save failed: {err}"),
                        SaveOrigin::ManualDirect | SaveOrigin::ForceOverwrite => {
                            format!("Save failed: {err}")
                        }
                    });
                    SaveAttemptResult::Failed
                }
            }
        };
        cx.notify();
        result
    }

    pub fn open_web_tab(
        &mut self,
        url: String,
        display_host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (tab_id, newly_created) = self.tabs.open_web_tab(url.clone(), display_host.clone());
        if newly_created {
            // Lazy browser initialization: WebSurfaceHost is ONLY instantiated on Web tab open,
            // and its in-flight async init task is owned by `self.web_lifecycle`.
            let host_id = self.web_lifecycle.update(cx, |c, _| c.allocate_host_id());
            let host = cx.new(|_| WebSurfaceHost::new(host_id, url.clone()));
            let url_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Enter a URL")
                    .default_value(url.clone())
            });

            let sub = cx.subscribe_in(
                &url_input,
                window,
                move |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        let raw = state.read(cx).value().to_string();
                        if let Some(normalized) = normalize_address_bar_url(&raw) {
                            this.navigate_web_tab(tab_id, normalized, window, cx);
                        }
                    }
                    InputEvent::Focus => {
                        this.release_all_webview_focus(cx);
                        this.set_focus_zone(FocusZone::AddressBar);
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        this.sync_web_address_bar_from_host(tab_id, window, cx);
                    }
                    _ => {}
                },
            );
            self.tab_subscriptions.insert(tab_id, sub);

            let coordinator = self.web_lifecycle.clone();
            host.update(cx, |h, cx| h.start_init(coordinator, window, cx));

            self.web_hosts.insert(tab_id, host);
            self.web_url_inputs.insert(tab_id, url_input);
            self.web_zoom_toasts.init_tab(tab_id);
        }

        if !newly_created {
            // Re-activating an already-open tab does not trigger a fresh NavigationCompleted,
            // so promote its existing exact URL in Recent right away.
            let live_title = self
                .web_hosts
                .get(&tab_id)
                .and_then(|h| h.read(cx).snapshot().document_title);
            self.record_recent_web(url, live_title);
        }
        self.scroll_active_tab_into_view();
        self.sync_webview_visibility(cx);
        self.set_focus_zone(FocusZone::WebView);
        cx.notify();
    }

    fn apply_or_defer_address_bar_sync(
        &mut self,
        tab_id: TabId,
        next_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(input) = self.web_url_inputs.get(&tab_id).cloned() else {
            self.web_url_pending_sync.remove(&tab_id);
            return false;
        };
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let current_val = input.read(cx).value().to_string();
        match plan_address_bar_sync(focused, &current_val, next_url) {
            AddressBarSyncAction::Apply => {
                self.web_url_pending_sync.remove(&tab_id);
                let next = next_url.to_string();
                input.update(cx, |s, cx| s.set_value(next, window, cx));
                true
            }
            AddressBarSyncAction::DeferUntilBlur => {
                self.web_url_pending_sync.insert(tab_id);
                false
            }
            AddressBarSyncAction::Noop => {
                self.web_url_pending_sync.remove(&tab_id);
                false
            }
        }
    }

    fn sync_web_address_bar_from_host(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.web_hosts.get(&tab_id) else {
            self.web_url_pending_sync.remove(&tab_id);
            return;
        };
        let current_url = host.read(cx).snapshot().current_url;
        if self.apply_or_defer_address_bar_sync(tab_id, &current_url, window, cx) {
            cx.notify();
        }
    }

    pub fn navigate_web_tab(
        &mut self,
        tab_id: TabId,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.web_url_pending_sync.remove(&tab_id);
        if let Some(host) = self.web_hosts.get(&tab_id) {
            host.update(cx, |h, cx| h.navigate(url.clone(), cx));
        }
        if let Some(input) = self.web_url_inputs.get(&tab_id) {
            input.update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        }
        if let Some(tab) = self.tabs.tab_mut(tab_id)
            && let TabKind::Web(web) = &mut tab.kind
        {
            web.url = url.clone();
            let host = derive_web_tab_title(None, &url);
            web.title = host.clone();
            tab.title = host;
        }
        cx.notify();
    }

    pub fn web_go_back(&mut self, tab_id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id).cloned() {
            host.update(cx, |h, cx| h.go_back(cx));
            let next = host.read(cx).snapshot().current_url;
            self.apply_or_defer_address_bar_sync(tab_id, &next, window, cx);
        }
        cx.notify();
    }

    pub fn web_go_forward(&mut self, tab_id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id).cloned() {
            host.update(cx, |h, cx| h.go_forward(cx));
            let next = host.read(cx).snapshot().current_url;
            self.apply_or_defer_address_bar_sync(tab_id, &next, window, cx);
        }
        cx.notify();
    }

    pub fn web_reload(&mut self, tab_id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id) {
            let is_failed = host.read(cx).snapshot().init_error.is_some();
            if is_failed {
                let coord = self.web_lifecycle.clone();
                host.update(cx, |h, cx| h.retry_if_failed(coord, window, cx));
            } else {
                host.update(cx, |h, cx| h.reload(cx));
            }
        }
    }

    pub fn web_stop(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id) {
            host.update(cx, |h, cx| h.stop_loading(cx));
        }
        cx.notify();
    }

    pub fn visible_web_zoom_toast(&self, tab_id: TabId) -> Option<u16> {
        self.web_zoom_toasts
            .visible_percent(tab_id, self.current_tick)
    }

    pub fn web_zoom_reset(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id) {
            host.update(cx, |h, cx| h.zoom_reset(cx));
        }
        self.web_zoom_toasts.on_reset(tab_id);
        cx.notify();
    }

    pub fn web_open_devtools(&self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(host) = self.web_hosts.get(&tab_id) {
            host.read(cx).open_devtools(cx);
        }
    }

    fn spawn_diff_worker(&self, tab_id: TabId, seq: u64, job: DiffJobSpec) {
        let root = self.workspace_root.clone();
        let workspace_gen = self.workspace_generation;
        let results = self.bg_diff_results.clone();
        let thread_name = match &job {
            DiffJobSpec::HeadVsWorking { .. } => "ove-diff-loader",
            DiffJobSpec::BufferVsDisk { .. } => "ove-conflict-diff",
        };
        std::thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                let (notify_on_error, outcome) = match job {
                    DiffJobSpec::HeadVsWorking {
                        relative_path,
                        notify_on_error,
                    } => (
                        notify_on_error,
                        compute_head_vs_working_diff_bg(&root, &relative_path),
                    ),
                    DiffJobSpec::BufferVsDisk {
                        full_path,
                        relative_path,
                        buffer_text,
                        notify_on_error,
                    } => (
                        notify_on_error,
                        compute_buffer_vs_disk_diff_bg(&full_path, &relative_path, &buffer_text),
                    ),
                };
                results.lock().push(BgDiffResult {
                    tab_id,
                    seq,
                    workspace_gen,
                    notify_on_error,
                    outcome,
                });
            })
            .ok();
    }

    fn schedule_diff_job(&mut self, tab_id: TabId, job: DiffJobSpec) {
        self.diff_loading.insert(tab_id);
        if let Some(seq) = self.diff_scheduler.schedule(tab_id, job.clone()) {
            self.spawn_diff_worker(tab_id, seq, job);
        }
    }

    pub fn open_diff_tab(
        &mut self,
        relative_path: String,
        sidebar_added: usize,
        sidebar_removed: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Open/focus the Diff tab immediately and compute the Git patch off the UI thread so
        // large files never block typing or tab switching.
        let (tab_id, _) = self.tabs.open_diff_tab(DiffTab {
            relative_path: relative_path.clone(),
            added: sidebar_added,
            removed: sidebar_removed,
            source: DiffSourceKind::HeadVsWorkingTree,
        });
        self.schedule_diff_job(
            tab_id,
            DiffJobSpec::HeadVsWorking {
                relative_path,
                notify_on_error: true,
            },
        );
        self.scroll_active_tab_into_view();
        self.release_all_webview_focus(cx);
        self.sync_webview_visibility(cx);
        self.set_focus_zone(FocusZone::Editor);
        cx.notify();
    }

    pub fn open_disk_conflict_diff(
        &mut self,
        code_tab_id: TabId,
        relative_path: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_buffer_text = self
            .code_editors
            .get(&code_tab_id)
            .map(|ed| ed.read(cx).value().to_string())
            .unwrap_or_default();
        let buffer_eol = self
            .tabs
            .tabs()
            .iter()
            .find(|t| t.id == code_tab_id)
            .and_then(|t| match &t.kind {
                TabKind::Code(c) => Some(c.eol),
                _ => None,
            });
        let buffer_text = buffer_eol
            .map(|eol| eol.apply(&raw_buffer_text))
            .unwrap_or(raw_buffer_text);
        let full_path = self.workspace_root.join(&relative_path);

        let (diff_id, _) = self.tabs.open_diff_tab(DiffTab {
            relative_path: relative_path.clone(),
            added: 0,
            removed: 0,
            source: DiffSourceKind::BufferVsDisk,
        });
        self.schedule_diff_job(
            diff_id,
            DiffJobSpec::BufferVsDisk {
                full_path,
                relative_path,
                buffer_text,
                notify_on_error: true,
            },
        );

        self.scroll_active_tab_into_view();
        self.release_all_webview_focus(cx);
        self.sync_webview_visibility(cx);
        self.set_focus_zone(FocusZone::Editor);
        cx.notify();
    }

    pub fn reload_code_tab_from_disk(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let info = match self.tabs.tab_mut(tab_id) {
            Some(tab) => match &tab.kind {
                TabKind::Code(c) => Some((c.relative_path.clone(), c.path.clone())),
                _ => None,
            },
            None => None,
        };
        let Some((rel_path, path)) = info else {
            return;
        };
        match read_code_file(&path) {
            Ok(FileOpenResult::Text { content, eol }) => {
                let disk_bytes = content.len();
                let mut buf_bytes = disk_bytes;
                if let Some(editor) = self.code_editors.get(&tab_id).cloned() {
                    editor.update(cx, |s, cx| s.set_value(content.clone(), window, cx));
                    buf_bytes = editor.read(cx).text().len();
                }
                self.auto_save_scheduler.cancel(tab_id);
                let ver = self.tab_edit_versions.entry(tab_id).or_insert(0);
                *ver = ver.wrapping_add(1);
                self.latest_format_seq.remove(&tab_id);
                self.close_intents.cancel_for_tab(tab_id);
                self.pending_editor_history_op.remove(&tab_id);
                self.code_savepoints
                    .entry(tab_id)
                    .or_insert_with(|| EditSavepointTracker::clean(buf_bytes, disk_bytes))
                    .reset_clean(buf_bytes, disk_bytes);
                if let Some(tab) = self.tabs.tab_mut(tab_id)
                    && let TabKind::Code(code) = &mut tab.kind
                {
                    code.eol = eol;
                    code.dirty = false;
                    code.disk_conflict = false;
                    code.disk_snapshot = content;
                }
                self.bg_disk_sync_state.lock().invalidate_path(&rel_path);
                remove_pending_changed_path(&mut self.pending_changed_paths, &rel_path);
                self.set_status_notice(format!("Reloaded {rel_path}"));
            }
            Ok(FileOpenResult::Binary { size_bytes }) => {
                self.set_status_notice(format!(
                    "Cannot reload binary file: {rel_path} ({})",
                    format_byte_size(size_bytes)
                ));
            }
            Ok(FileOpenResult::TooLarge {
                size_bytes,
                limit_bytes,
            }) => {
                self.set_status_notice(format!(
                    "Cannot reload oversized file: {rel_path} ({} > {})",
                    format_byte_size(size_bytes),
                    format_byte_size(limit_bytes)
                ));
            }
            Err(err) => {
                self.set_status_notice(format!("Reload failed: {err}"));
            }
        }
        cx.notify();
    }

    fn set_focus_zone(&mut self, zone: FocusZone) -> u64 {
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.focus_zone = zone;
        self.focus_epoch
    }

    fn focus_code_editor_with_epoch_guard(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_all_webview_focus(cx);
        self.sync_webview_visibility(cx);
        let expected_epoch = self.set_focus_zone(FocusZone::Editor);
        if let Some(editor) = self.code_editors.get(&tab_id) {
            editor.update(cx, |s, cx| s.focus(window, cx));
        }
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.close_intents.close_prompt().is_none()
                    && should_refocus_editor(
                        this.focus_epoch,
                        expected_epoch,
                        this.tabs.active_id(),
                        tab_id,
                        &this.focus_zone,
                    )
                    && let Some(editor) = this.code_editors.get(&tab_id)
                {
                    editor.update(cx, |s, cx| s.focus(window, cx));
                }
            });
        });
    }

    pub fn scroll_active_tab_into_view(&self) {
        if let Some(active_id) = self.tabs.active_id()
            && let Some(idx) = self.tabs.tabs().iter().position(|t| t.id == active_id)
        {
            self.tab_bar_scroll_handle.scroll_to_item(idx);
        }
    }

    pub fn activate_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.activate(id) {
            return;
        }
        self.show_web_menu = false;
        self.scroll_active_tab_into_view();
        match self.tabs.active_tab().map(|t| &t.kind) {
            Some(TabKind::Code(_)) => {
                self.focus_code_editor_with_epoch_guard(id, window, cx);
            }
            Some(TabKind::Web(_)) => {
                self.sync_webview_visibility(cx);
                self.set_focus_zone(FocusZone::WebView);
            }
            Some(TabKind::Diff(_)) | None => {
                self.release_all_webview_focus(cx);
                self.sync_webview_visibility(cx);
                self.set_focus_zone(FocusZone::Editor);
            }
        }
        cx.notify();
    }

    /// Returns `true` when `tab_id` has unsaved buffer edits, an in-flight format job, a cached
    /// formatted save (awaiting retry or preserved after conflict/failure), or a scheduled save.
    pub fn tab_has_unsaved_changes(&self, tab_id: TabId) -> bool {
        let Some(tab) = self.tabs.tabs().iter().find(|t| t.id == tab_id) else {
            return false;
        };
        let TabKind::Code(code) = &tab.kind else {
            return false;
        };
        if code.dirty || code.disk_conflict || self.latest_format_seq.contains_key(&tab_id) {
            return true;
        }
        let current_edit_ver = self.tab_edit_versions.get(&tab_id).copied().unwrap_or(0);
        self.auto_save_scheduler
            .has_pending_formatted_save(tab_id, current_edit_ver, &code.path)
            || self.auto_save_scheduler.has_scheduled_save(tab_id)
    }

    pub fn has_dirty_tabs(&self) -> bool {
        self.tabs
            .tabs()
            .iter()
            .any(|t| self.tab_has_unsaved_changes(t.id))
    }

    pub fn waiting_quit_tab_count(&self) -> usize {
        self.close_intents.waiting_quit_count()
    }

    fn waiting_close_tab(&self) -> Option<TabId> {
        self.close_intents.waiting_close_tab(self.tabs.active_id())
    }

    pub fn request_close_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_intents.close_prompt().is_some() || self.close_intents.is_waiting_to_quit() {
            return;
        }
        if self.close_intents.is_waiting_to_close_tab(id) {
            self.activate_tab(id, window, cx);
            return;
        }
        if !self.tab_has_unsaved_changes(id) {
            self.close_tab(id, window, cx);
            return;
        }
        self.pending_close_window_dirty = false;
        self.save_before_closing(id, window, cx);
    }

    fn flush_tab_for_close(
        &mut self,
        id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SaveAttemptResult {
        if self.latest_format_seq.contains_key(&id) {
            self.set_status_notice("Waiting for formatter to finish before closing…");
            return SaveAttemptResult::WaitingRetry;
        }
        let current_edit_ver = self.tab_edit_versions.get(&id).copied().unwrap_or(0);
        if let Some(path) = self.code_tab_path(id)
            && let Some(pending) =
                self.auto_save_scheduler
                    .take_valid_pending_formatted(id, current_edit_ver, &path)
        {
            self.commit_formatted_save(id, pending, false, SaveOrigin::ManualDirect, window, cx)
        } else {
            self.save_code_tab_inner(id, false, SaveOrigin::ManualDirect, cx)
        }
    }

    fn save_before_closing(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        // Flush a debounced edit immediately, but join any in-flight formatter or lock retry.
        let result = if self.auto_save_scheduler.retry_count(id) > 0
            && self.auto_save_scheduler.has_scheduled_save(id)
        {
            SaveAttemptResult::WaitingRetry
        } else {
            self.flush_tab_for_close(id, window, cx)
        };
        let action = self
            .close_intents
            .apply_single_tab_save_and_close(id, result);
        if let PostSaveCloseAction::CloseTab(tab_id) = action {
            self.close_tab(tab_id, window, cx);
        }
        self.focus_close_prompt(window, cx);
        cx.notify();
    }

    fn focus_close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.close_intents.close_prompt() else {
            return;
        };
        self.close_choice = CloseChoice::Cancel;
        self.files_context_menu = None;
        self.show_web_menu = false;
        self.tabs.activate(id);
        self.scroll_active_tab_into_view();
        self.release_all_webview_focus(cx);
        self.sync_webview_visibility(cx);
        self.set_focus_zone(FocusZone::Editor);
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    fn close_conflict_path(&self, id: TabId) -> Option<&str> {
        self.tabs.tabs().iter().find_map(|tab| match &tab.kind {
            TabKind::Code(code) if tab.id == id && code.disk_conflict => {
                Some(code.relative_path.as_str())
            }
            _ => None,
        })
    }

    fn answer_close_prompt(
        &mut self,
        id: TabId,
        choice: CloseChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_intents.close_prompt() != Some(id) {
            return;
        }
        self.close_intents.cancel_tab_close(id);
        match choice {
            CloseChoice::Save => {
                // A normal save cannot resolve a stale disk snapshot. Never force an overwrite.
                if let Some(path) = self.close_conflict_path(id).map(str::to_owned) {
                    self.open_disk_conflict_diff(id, path, window, cx);
                    self.focus_close_prompt(window, cx);
                    return;
                }
                self.save_before_closing(id, window, cx);
                if self.close_intents.is_waiting_to_close_tab(id)
                    && self.close_intents.close_prompt().is_none()
                {
                    self.activate_tab(id, window, cx);
                }
                return;
            }
            CloseChoice::Discard => self.close_tab(id, window, cx),
            CloseChoice::Cancel => self.activate_tab(id, window, cx),
        }
        self.focus_close_prompt(window, cx);
    }

    pub fn cancel_dirty_close(&mut self, cx: &mut Context<Self>) {
        self.pending_close_window_dirty = false;
        self.close_intents.cancel_all();
        cx.notify();
    }

    fn request_close_window(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_intents.is_waiting_to_quit() || self.close_intents.close_prompt().is_some() {
            cx.notify();
            return false;
        }
        if self.has_dirty_tabs() {
            self.pending_close_window_dirty = true;
            cx.notify();
            return false;
        }
        self.shutdown_all_and_persist(cx);
        true
    }

    pub fn save_all_and_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_ids: Vec<TabId> = self
            .tabs
            .tabs()
            .iter()
            .filter(|t| self.tab_has_unsaved_changes(t.id))
            .map(|t| t.id)
            .collect();
        let mut outcomes = Vec::with_capacity(dirty_ids.len());
        let mut first_problem: Option<(TabId, Option<String>)> = None;
        for id in dirty_ids {
            let res = self.flush_tab_for_close(id, window, cx);
            if matches!(
                res,
                SaveAttemptResult::DiskConflict | SaveAttemptResult::Failed
            ) && first_problem.is_none()
            {
                first_problem = Some((id, self.last_status_notice.clone()));
            }
            outcomes.push((id, res));
        }
        let action = self
            .close_intents
            .begin_save_all_and_quit(&outcomes, self.has_dirty_tabs());
        self.pending_close_window_dirty = false;
        match action {
            PostSaveCloseAction::QuitWindow => {
                self.shutdown_all_and_persist(cx);
                window.remove_window();
            }
            PostSaveCloseAction::CloseTab(_) | PostSaveCloseAction::None => {
                if let Some((problem_tab_id, problem_notice)) = first_problem {
                    if let Some(notice) = problem_notice {
                        self.set_status_notice(notice);
                    }
                    self.activate_tab(problem_tab_id, window, cx);
                }
                cx.notify();
            }
        }
    }

    pub fn discard_all_and_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_close_window_dirty = false;
        self.close_intents.clear();
        self.latest_format_seq.clear();
        self.auto_save_scheduler.clear();
        self.bg_format_results.lock().clear();
        self.shutdown_all_and_persist(cx);
        window.remove_window();
    }

    pub fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.tabs.tabs();
        if tabs.len() < 2 {
            return;
        }
        let current_idx = self
            .tabs
            .active_id()
            .and_then(|id| tabs.iter().position(|t| t.id == id))
            .unwrap_or(0);
        let next_idx = next_tab_index(current_idx, tabs.len(), forward);
        let next_id = tabs[next_idx].id;
        self.activate_tab(next_id, window, cx);
    }

    pub fn close_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let was_active = self.tabs.active_id() == Some(id);
        if let Some(host) = self.web_hosts.remove(&id) {
            let (host_id, was_ready) = host.update(cx, |h, cx| (h.host_id(), h.dispose(cx)));
            self.web_lifecycle
                .update(cx, |coord, _| coord.retire_host(host_id, was_ready));
        }
        self.tab_subscriptions.remove(&id);
        self.web_url_inputs.remove(&id);
        self.web_url_pending_sync.remove(&id);
        self.web_zoom_toasts.remove_tab(id);
        self.code_editors.remove(&id);
        self.code_savepoints.remove(&id);
        self.pending_editor_history_op.remove(&id);
        self.auto_save_scheduler.cancel(id);
        self.tab_edit_versions.remove(&id);
        self.latest_format_seq.remove(&id);
        self.close_intents.on_tab_closed(id);
        self.diff_contents.remove(&id);
        self.diff_loading.remove(&id);
        self.diff_scheduler.cancel_tab(id);
        self.tabs.close_tab(id);
        self.sync_webview_visibility(cx);
        if was_active {
            if let Some(next_id) = self.tabs.active_id() {
                self.activate_tab(next_id, window, cx);
            } else {
                cx.notify();
            }
        } else {
            cx.notify();
        }
    }

    pub fn clear_search_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.search_intent = SearchIntent::Empty;
        self.web_search_target = WebSearchTarget::Empty;
        self.search_matches.clear();
        self.search_selected_idx = 0;
    }

    pub fn set_sidebar_visible(&mut self, visible: bool) {
        if self.show_sidebar != visible {
            self.show_sidebar = visible;
            if !visible {
                self.files_context_menu = None;
            }
            self.main_columns_rev = self.main_columns_rev.wrapping_add(1);
        }
    }

    pub fn set_terminals_visible(&mut self, visible: bool) {
        if self.show_terminals != visible {
            self.show_terminals = visible;
            self.main_columns_rev = self.main_columns_rev.wrapping_add(1);
        }
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files_context_menu = None;
        self.set_sidebar_visible(true);
        self.left_tab = LeftTab::Search;
        self.release_all_webview_focus(cx);
        self.clear_search_query(window, cx);
        self.search_input.update(cx, |s, cx| s.focus(window, cx));
        self.set_focus_zone(FocusZone::Search);
        cx.notify();
    }

    pub fn on_editor_focused(&mut self, cx: &mut Context<Self>) {
        self.release_all_webview_focus(cx);
        self.set_focus_zone(FocusZone::Editor);
        cx.notify();
    }

    pub fn rebuild_visible_tree_rows(&mut self) {
        self.visible_tree_rows = build_visible_tree_rows(
            &self.project_index.tree,
            self.root_collapsed,
            &self.collapsed_dirs,
            self.index_ready,
            self.file_action.as_ref(),
            self.file_action_error.is_some(),
        );
    }

    fn scroll_inline_tree_input_into_view(&self) {
        if let Some(idx) = self
            .visible_tree_rows
            .iter()
            .position(|row| matches!(row, VisibleTreeRow::InlineInput { .. }))
        {
            self.files_tree_scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
        }
    }

    pub fn toggle_root_dir(&mut self, cx: &mut Context<Self>) {
        self.root_collapsed = !self.root_collapsed;
        self.rebuild_visible_tree_rows();
        cx.notify();
    }

    pub fn toggle_dir(&mut self, rel: &str, cx: &mut Context<Self>) {
        self.selected_tree_path = Some(rel.to_string());
        if !self.collapsed_dirs.remove(rel) {
            self.collapsed_dirs.insert(rel.to_string());
        }
        self.rebuild_visible_tree_rows();
        cx.notify();
    }

    pub fn set_status_notice(&mut self, msg: impl Into<String>) {
        self.last_status_notice = Some(msg.into());
        self.status_notice_tick = self.current_tick;
    }

    pub fn refresh_workspace_index(&mut self, cx: &mut Context<Self>) {
        self.spawn_background_index();
        self.trigger_git_refresh(cx);
        self.set_status_notice("Workspace refreshed");
        cx.notify();
    }

    pub fn prompt_open_workspace_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_all_webview_focus(cx);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project folder".into()),
        });
        #[cfg(target_os = "windows")]
        let picker_size_guard = crate::folder_picker::restore_default_size(window, cx);
        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                #[cfg(target_os = "windows")]
                let _picker_size_guard = picker_size_guard;
                if let Ok(Ok(Some(paths))) = receiver.await
                    && let Some(dir) = paths.into_iter().next()
                {
                    let canonical = canonicalize_workspace_path(&dir);
                    let _ = cx.update(|window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.switch_workspace(canonical, window, cx);
                        });
                    });
                }
            })
            .detach();
    }

    pub fn switch_workspace(
        &mut self,
        new_root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !new_root.is_dir() || new_root == self.workspace_root {
            return;
        }

        // Persist current layout and cleanly tear down workspace-scoped sessions.
        let _ = self.layout_state.save(&self.layout_state_path);
        self.workspace_watcher = None;
        for pane in self.terminal_panes.values() {
            pane.update(cx, |view, _| view.shutdown());
        }
        self.terminal_panes.clear();
        self.terminal_subscriptions.clear();

        let hosts: Vec<Entity<WebSurfaceHost>> = self.web_hosts.drain().map(|(_, h)| h).collect();
        for host in hosts {
            let (host_id, was_ready) = host.update(cx, |h, cx| (h.host_id(), h.dispose(cx)));
            self.web_lifecycle
                .update(cx, |coord, _| coord.retire_host(host_id, was_ready));
        }
        self.tab_subscriptions.clear();
        self.pending_close_window_dirty = false;
        self.close_intents.clear();
        self.web_url_inputs.clear();
        self.web_url_pending_sync.clear();
        self.web_zoom_toasts.clear();
        self.code_editors.clear();
        self.code_savepoints.clear();
        self.pending_editor_history_op.clear();
        self.suppress_editor_change_tab = None;
        self.auto_save_scheduler.clear();
        self.tab_edit_versions.clear();
        self.latest_format_seq.clear();
        self.bg_format_results.lock().clear();
        self.diff_contents.clear();
        self.diff_loading.clear();
        self.diff_scheduler.clear();
        self.pending_diff_tabs_refresh = false;
        self.bg_diff_results.lock().clear();
        self.tabs = TabManager::new();

        self.workspace_root = new_root.clone();
        self.layout_state_path = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("ove")
            .join(format!("layout-v2-{:x}.json", stable_hash(&new_root)));
        self.layout_state = WorkspaceLayoutState::load_or_default(&self.layout_state_path);
        self.workspace_generation = self.workspace_generation.wrapping_add(1);
        self.terminal_layout_rev = self.terminal_layout_rev.wrapping_add(1);
        self.next_terminal_id = self
            .layout_state
            .terminal_tree
            .as_ref()
            .map(|t| t.max_pane_id())
            .unwrap_or(0)
            + 1;

        self.project_index = ProjectIndex::default();
        self.index_ready = false;
        self.root_collapsed = false;
        self.collapsed_dirs.clear();
        self.selected_tree_path = None;
        self.files_context_menu = None;
        self.file_action = None;
        self.file_action_error = None;
        self.rebuild_visible_tree_rows();
        self.search_intent = SearchIntent::Empty;
        self.web_search_target = WebSearchTarget::Empty;
        self.search_matches.clear();
        self.search_selected_idx = 0;
        self.search_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.apply_git_summary(GitDiffSummary::default());
        self.git_status_ready = false;
        self.git_busy = false;
        self.git_action_error = None;
        self.git_history_rows = None;
        self.git_branch_input
            .update(cx, |input, cx| input.set_value(String::new(), window, cx));
        self.commit_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.recent_history.clear();

        // Respawn terminal panes rooted in the new project directory.
        let pane_ids = self
            .layout_state
            .terminal_tree
            .as_ref()
            .map(|t| t.pane_ids())
            .unwrap_or_default();
        self.active_terminal_id = pane_ids.first().copied().unwrap_or(0);
        for pane_id in pane_ids {
            let root = new_root.clone();
            let pane = cx.new(|cx| TerminalPaneView::new(pane_id, root, self.terminal_zoom, cx));
            let sub = cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &TerminalPaneEvent, window, cx| {
                    this.handle_terminal_event(event.clone(), window, cx);
                },
            );
            self.terminal_subscriptions.insert(pane_id, sub);
            self.terminal_panes.insert(pane_id, pane);
        }

        self.workspace_watcher = WorkspaceWatcher::start(new_root).ok();
        self.pending_tree_refresh = false;
        self.pending_content_refresh = false;
        self.pending_changed_paths.clear();
        self.pending_check_all_open_files = false;
        self.bg_disk_sync_state
            .lock()
            .reset_for_workspace(self.workspace_generation);
        self.open_initial_code_tab(window, cx);
        self.spawn_background_index();
        self.trigger_git_refresh(cx);
        self.set_status_notice(format!("Opened {}", self.workspace_name()));
        cx.notify();
    }

    pub fn open_files_context_menu(
        &mut self,
        target: FilesContextMenuTarget,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_blank_create_action_if_empty(cx);
        self.selected_tree_path = match &target {
            FilesContextMenuTarget::Root => None,
            FilesContextMenuTarget::Dir(rel) | FilesContextMenuTarget::File(rel) => {
                Some(rel.clone())
            }
        };
        if let Some(host) = self.tabs.active_id().and_then(|id| self.web_hosts.get(&id)) {
            let host = host.read(cx);
            host.release_native_focus(cx);
            host.take_native_focus();
        }
        // The previous inline editor may already have left the focus tree.
        self.focus_files(window, cx);
        self.files_context_menu = Some((target, pos));
        cx.notify();
    }

    pub(crate) fn focus_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_focus_zone(FocusZone::Files);
        window.focus(&self.root_focus, cx);
    }

    pub fn dismiss_files_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.files_context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn focus_file_action_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_all_webview_focus(cx);
        self.file_action_input
            .update(cx, |s, cx| s.focus(window, cx));
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.file_action.is_some() {
                    this.file_action_input
                        .update(cx, |s, cx| s.focus(window, cx));
                }
            });
        });
    }

    pub fn begin_new_file_in(
        &mut self,
        parent_dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files_context_menu = None;
        self.file_action_error = None;
        self.set_sidebar_visible(true);
        self.left_tab = LeftTab::Files;
        self.root_collapsed = false;
        if let Some(dir) = parent_dir.as_deref() {
            expand_dir_and_ancestors(&mut self.collapsed_dirs, dir);
        }
        self.file_action = Some(FileTreeAction::NewFile { parent_dir });
        self.suppress_blank_create_mouse_up = true;
        self.rebuild_visible_tree_rows();
        self.scroll_inline_tree_input_into_view();
        self.file_action_input.update(cx, |s, cx| {
            s.set_value(String::new(), window, cx);
        });
        self.focus_file_action_input(window, cx);
        cx.notify();
    }

    pub fn begin_new_folder_in(
        &mut self,
        parent_dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files_context_menu = None;
        self.file_action_error = None;
        self.set_sidebar_visible(true);
        self.left_tab = LeftTab::Files;
        self.root_collapsed = false;
        if let Some(dir) = parent_dir.as_deref() {
            expand_dir_and_ancestors(&mut self.collapsed_dirs, dir);
        }
        self.file_action = Some(FileTreeAction::NewFolder { parent_dir });
        self.suppress_blank_create_mouse_up = true;
        self.rebuild_visible_tree_rows();
        self.scroll_inline_tree_input_into_view();
        self.file_action_input.update(cx, |s, cx| {
            s.set_value(String::new(), window, cx);
        });
        self.focus_file_action_input(window, cx);
        cx.notify();
    }

    pub fn begin_rename_target(
        &mut self,
        target: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files_context_menu = None;
        self.file_action_error = None;
        self.set_sidebar_visible(true);
        self.left_tab = LeftTab::Files;
        self.selected_tree_path = Some(target.clone());
        let current_name = target.rsplit('/').next().unwrap_or(&target).to_string();
        self.file_action = Some(FileTreeAction::Rename { target });
        self.rebuild_visible_tree_rows();
        self.scroll_inline_tree_input_into_view();
        self.file_action_input.update(cx, |s, cx| {
            let selection = rename_selection(&current_name, is_dir);
            s.set_value(current_name, window, cx);
            s.set_selected_range(selection, cx);
        });
        self.focus_file_action_input(window, cx);
        cx.notify();
    }

    pub fn begin_delete_target(
        &mut self,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files_context_menu = None;
        self.selected_tree_path = Some(target.clone());
        self.cancel_file_tree_action(cx);
        self.focus_files(window, cx);

        let dirty = self
            .dirty_tabs_for_delete_target(&target)
            .into_iter()
            .next();
        let generation = self.workspace_generation;
        let version = dirty
            .as_ref()
            .and_then(|(id, _)| self.tab_edit_versions.get(id).copied());
        let receiver = if let Some((_, path)) = &dirty {
            window.prompt(
                PromptLevel::Warning,
                &format!("“{path}” has unsaved changes."),
                Some("Save or discard these changes before deleting the item."),
                &[
                    PromptButton::ok("Review"),
                    PromptButton::new("Save"),
                    PromptButton::new("Discard"),
                    PromptButton::cancel("Cancel"),
                ],
                cx,
            )
        } else {
            window.prompt(
                PromptLevel::Warning,
                &format!("Move “{target}” to the Recycle Bin?"),
                None,
                &[
                    PromptButton::ok("Move to Recycle Bin"),
                    PromptButton::cancel("Cancel"),
                ],
                cx,
            )
        };
        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let Ok(choice) = receiver.await else { return };
                let _ = cx.update(|window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if this.workspace_generation != generation {
                            return;
                        }
                        let Some((id, path)) = dirty else {
                            if choice == 0 {
                                this.confirm_delete_entry(&target, window, cx);
                            }
                            return;
                        };
                        match choice {
                            0 => return this.activate_tab(id, window, cx),
                            1 | 2 => {}
                            _ => return,
                        }
                        // Autosave or an external change may have resolved the prompt.
                        if this
                            .dirty_tabs_for_delete_target(&target)
                            .contains(&(id, path))
                            && this.tab_edit_versions.get(&id).copied() == version
                        {
                            if choice == 1 {
                                this.save_code_tab(id, window, cx);
                            } else {
                                this.reload_code_tab_from_disk(id, window, cx);
                            }
                            if this.tab_has_unsaved_changes(id) {
                                this.activate_tab(id, window, cx);
                                return;
                            }
                        }
                        // Resolving a dirty buffer never confirms deletion.
                        this.begin_delete_target(target, window, cx);
                    });
                });
            })
            .detach();
    }

    fn dirty_tabs_for_delete_target(&self, target: &str) -> Vec<(TabId, String)> {
        let mut hits = collect_dirty_tabs_under_target(self.tabs.tabs(), target);
        let norm = target.trim().trim_matches('/');
        if !norm.is_empty() {
            let prefix = format!("{norm}/");
            for tab in self.tabs.tabs() {
                if let TabKind::Code(code) = &tab.kind
                    && !code.dirty
                    && self.tab_has_unsaved_changes(tab.id)
                    && (code.relative_path == norm || code.relative_path.starts_with(&prefix))
                {
                    hits.push((tab.id, code.relative_path.clone()));
                }
            }
        }
        hits
    }

    pub fn cancel_file_tree_action(&mut self, cx: &mut Context<Self>) {
        self.file_action = None;
        self.file_action_error = None;
        self.suppress_blank_create_mouse_up = false;
        self.rebuild_visible_tree_rows();
        cx.notify();
    }

    pub fn dismiss_blank_create_action_if_empty(&mut self, cx: &mut Context<Self>) {
        let raw_val = self.file_action_input.read(cx).value().to_string();
        if should_dismiss_file_action_on_outside_click(self.file_action.as_ref(), &raw_val) {
            self.cancel_file_tree_action(cx);
        }
    }

    fn reveal_created_tree_path(&mut self, path: &str, is_dir: bool) {
        self.file_action = None;
        self.file_action_error = None;
        self.root_collapsed = false;
        expand_ancestors(&mut self.collapsed_dirs, path);
        self.selected_tree_path = Some(path.to_owned());
        self.project_index.insert_created_tree_path(path, is_dir);
        self.rebuild_visible_tree_rows();
        if let Some(row) = self.visible_tree_rows.iter().position(|row| {
            matches!(row, VisibleTreeRow::Entry { tree_idx }
                if self.project_index.tree[*tree_idx].relative_path == path)
        }) {
            self.files_tree_scroll_handle
                .scroll_to_item(row, ScrollStrategy::Center);
        }
        self.spawn_background_index();
    }

    pub fn submit_file_tree_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.file_action.clone() else {
            return;
        };
        let raw_val = self.file_action_input.read(cx).value().to_string();
        match action {
            FileTreeAction::NewFile { parent_dir } => {
                let target_rel = match join_create_path(parent_dir.as_deref(), &raw_val) {
                    Ok(p) => p,
                    Err(msg) => {
                        self.file_action_error = Some(msg.to_string());
                        self.rebuild_visible_tree_rows();
                        cx.notify();
                        return;
                    }
                };
                match create_file_in_workspace(&self.workspace_root, &target_rel) {
                    Ok(rel) => {
                        self.reveal_created_tree_path(&rel, false);
                        self.trigger_git_refresh(cx);
                        self.open_file_by_rel_path(&rel, window, cx);
                        self.set_status_notice(format!("Created {rel}"));
                    }
                    Err(err) => {
                        self.file_action_error = Some(format_file_tree_error(&err));
                        self.rebuild_visible_tree_rows();
                        self.file_action_input
                            .update(cx, |s, cx| s.focus(window, cx));
                    }
                }
            }
            FileTreeAction::NewFolder { parent_dir } => {
                let target_rel = match join_create_path(parent_dir.as_deref(), &raw_val) {
                    Ok(p) => p,
                    Err(msg) => {
                        self.file_action_error = Some(msg.to_string());
                        self.rebuild_visible_tree_rows();
                        cx.notify();
                        return;
                    }
                };
                match create_dir_in_workspace(&self.workspace_root, &target_rel) {
                    Ok(rel) => {
                        self.reveal_created_tree_path(&rel, true);
                        self.set_status_notice(format!("Created folder {rel}"));
                    }
                    Err(err) => {
                        self.file_action_error = Some(format_file_tree_error(&err));
                        self.rebuild_visible_tree_rows();
                        self.file_action_input
                            .update(cx, |s, cx| s.focus(window, cx));
                    }
                }
            }
            FileTreeAction::Rename { target } => {
                let dest_rel = match resolve_rename_path(&target, &raw_val) {
                    Ok(p) => p,
                    Err(msg) => {
                        self.file_action_error = Some(msg.to_string());
                        self.rebuild_visible_tree_rows();
                        cx.notify();
                        return;
                    }
                };
                match rename_in_workspace(&self.workspace_root, &target, &dest_rel) {
                    Ok(new_rel) => {
                        self.file_action = None;
                        self.file_action_error = None;
                        self.root_collapsed = false;
                        expand_ancestors(&mut self.collapsed_dirs, &new_rel);
                        self.selected_tree_path = Some(new_rel.clone());
                        self.rebuild_visible_tree_rows();
                        self.recent_history.rename_path(&target, &new_rel);
                        // Update open tabs and invalidate formatting bound to the old path.
                        let ids: Vec<TabId> = self.tabs.tabs().iter().map(|t| t.id).collect();
                        for id in ids {
                            let mut renamed_tab: Option<(bool, bool)> = None;
                            if let Some(tab) = self.tabs.tab_mut(id)
                                && let TabKind::Code(code) = &mut tab.kind
                                && let Some(suffix) = path_suffix(&code.relative_path, &target)
                            {
                                let next_rel = format!("{new_rel}{suffix}");
                                code.path = self.workspace_root.join(&next_rel);
                                let language = language_from_path(&next_rel);
                                if code.language != language {
                                    code.language = language.to_owned();
                                    if let Some(editor) = self.code_editors.get(&id) {
                                        editor.update(cx, |state, cx| {
                                            state.set_highlighter(language, cx);
                                        });
                                    }
                                }
                                tab.title =
                                    next_rel.rsplit('/').next().unwrap_or(&next_rel).to_string();
                                code.relative_path = next_rel;
                                renamed_tab = Some((code.dirty, code.disk_conflict));
                            }
                            if let Some((is_dirty, is_conflicted)) = renamed_tab {
                                self.latest_format_seq.remove(&id);
                                self.close_intents.cancel_for_tab(id);
                                if is_dirty && !is_conflicted {
                                    self.auto_save_scheduler.schedule(id, self.current_tick);
                                } else {
                                    self.auto_save_scheduler.cancel(id);
                                }
                            }
                        }
                        self.spawn_background_index();
                        self.trigger_git_refresh(cx);
                        self.set_status_notice(format!("Renamed to {new_rel}"));
                    }
                    Err(err) => {
                        self.file_action_error = Some(format_file_tree_error(&err));
                        self.rebuild_visible_tree_rows();
                        self.file_action_input
                            .update(cx, |s, cx| s.focus(window, cx));
                    }
                }
            }
        }
        cx.notify();
    }

    fn confirm_delete_entry(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty_tabs_for_delete_target(target).is_empty() {
            self.begin_delete_target(target.to_owned(), window, cx);
            return;
        }
        match delete_in_workspace(&self.workspace_root, target) {
            Ok(rel) => {
                self.recent_history.remove_file(&rel);
                if self.selected_tree_path.as_deref() == Some(rel.as_str()) {
                    self.selected_tree_path = None;
                }
                let prefix = format!("{rel}/");
                let to_close: Vec<TabId> = self
                    .tabs
                    .tabs()
                    .iter()
                    .filter_map(|t| match &t.kind {
                        TabKind::Code(c)
                            if c.relative_path == rel || c.relative_path.starts_with(&prefix) =>
                        {
                            Some(t.id)
                        }
                        TabKind::Diff(d)
                            if d.relative_path == rel || d.relative_path.starts_with(&prefix) =>
                        {
                            Some(t.id)
                        }
                        _ => None,
                    })
                    .collect();
                for id in to_close {
                    self.close_tab(id, window, cx);
                }
                self.spawn_background_index();
                self.trigger_git_refresh(cx);
                self.set_status_notice(format!("Moved {rel} to the Recycle Bin"));
            }
            Err(err) => {
                self.set_status_notice(format!("Delete failed: {err:#}"));
            }
        }
        cx.notify();
    }

    pub fn toggle_stage_file(&mut self, rel: &str, currently_staged: bool, cx: &mut Context<Self>) {
        if self.git_busy || !self.git_summary.is_git_repo {
            return;
        }
        let res = if currently_staged {
            git_unstage_file(&self.workspace_root, rel)
        } else {
            git_stage_file(&self.workspace_root, rel)
        };
        if let Err(err) = res {
            self.set_status_notice(format!("Git stage failed: {err}"));
        }
        self.trigger_git_refresh(cx);
        cx.notify();
    }

    pub fn stage_all_changes(&mut self, cx: &mut Context<Self>) {
        if self.git_busy
            || !self.git_summary.is_git_repo
            || !self.git_summary.files.iter().any(|f| f.unstaged)
        {
            return;
        }
        if let Err(err) = git_stage_all(&self.workspace_root) {
            self.set_status_notice(format!("Git stage all failed: {err}"));
        }
        self.trigger_git_refresh(cx);
        cx.notify();
    }

    pub fn unstage_all_changes(&mut self, cx: &mut Context<Self>) {
        if self.git_busy
            || !self.git_summary.is_git_repo
            || !self.git_summary.files.iter().any(|f| f.staged)
        {
            return;
        }
        if let Err(err) = git_unstage_all(&self.workspace_root) {
            self.set_status_notice(format!("Git unstage all failed: {err}"));
        }
        self.trigger_git_refresh(cx);
        cx.notify();
    }

    pub fn commit_staged_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_busy || !self.git_summary.is_git_repo {
            return;
        }
        let message = self.commit_input.read(cx).value().to_string();
        let staged_count = self.git_summary.files.iter().filter(|f| f.staged).count();
        if staged_count == 0 || message.trim().is_empty() {
            return;
        }
        match git_commit(&self.workspace_root, &message) {
            Ok(summary) => {
                self.commit_input
                    .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                self.set_status_notice(format!("Committed: {summary}"));
                self.pending_diff_tabs_refresh = true;
                self.trigger_git_refresh(cx);
            }
            Err(err) => {
                self.set_status_notice(format!("Commit failed: {err}"));
            }
        }
        cx.notify();
    }

    pub fn toggle_branch_picker(&mut self, cx: &mut Context<Self>) {
        if !self.git_summary.is_git_repo {
            self.show_branch_picker = false;
            return;
        }
        self.set_sidebar_visible(true);
        self.left_tab = LeftTab::Diff;
        self.git_history_rows = None;
        self.show_branch_picker = !self.show_branch_picker;
        self.trigger_git_refresh(cx);
        cx.notify();
    }

    pub fn switch_git_branch(
        &mut self,
        branch: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_busy || !self.git_summary.is_git_repo {
            return;
        }
        if self.git_summary.branch.as_deref() == Some(branch) {
            self.show_branch_picker = false;
            cx.notify();
            return;
        }
        match git_checkout_branch(&self.workspace_root, branch) {
            Ok(()) => {
                self.show_branch_picker = false;
                self.set_status_notice(format!("Switched to {branch}"));
                self.spawn_background_index();
                self.pending_diff_tabs_refresh = true;
                self.trigger_git_refresh(cx);
                self.spawn_external_disk_sync(None);
            }
            Err(err) => {
                self.set_status_notice(format!("Switch branch failed: {err}"));
            }
        }
        cx.notify();
    }

    pub(crate) fn submit_git_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let branch = self.git_branch_input.read(cx).value().trim().to_owned();
        if !branch.is_empty() {
            self.start_git_action(GitAction::CreateBranch(branch), window, cx);
        }
    }

    pub(crate) fn start_git_action(
        &mut self,
        action: GitAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_busy
            || !self.git_status_ready
            || self.git_summary.is_git_repo == matches!(&action, GitAction::Initialize)
        {
            return;
        }
        self.git_busy = true;
        self.git_action_error = None;
        let generation = self.workspace_generation;
        let root = self.workspace_root.clone();
        let workbench = cx.entity().downgrade();
        let job = cx
            .background_executor()
            .spawn(async move { action.run(&root) });
        window
            .spawn(cx, async move |cx| {
                let result = job.await;
                let _ = cx.update(|window, cx| {
                    let _ = workbench.update(cx, |this, cx| {
                        if this.workspace_generation == generation {
                            this.finish_git_action(result, window, cx);
                        }
                    });
                });
            })
            .detach();
        cx.notify();
    }

    fn finish_git_action(
        &mut self,
        result: anyhow::Result<GitActionResult>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git_busy = false;
        let refresh_files = matches!(
            &result,
            Ok(GitActionResult::Pulled | GitActionResult::BranchCreated(_))
        );
        match result {
            Ok(GitActionResult::Initialized) => {
                self.set_status_notice("Initialized Git repository")
            }
            Ok(GitActionResult::BranchCreated(branch)) => {
                self.git_branch_input
                    .update(cx, |input, cx| input.set_value(String::new(), window, cx));
                self.show_branch_picker = false;
                self.set_status_notice(format!("Created branch {branch}"));
            }
            Ok(GitActionResult::History(commits)) => {
                self.show_branch_picker = false;
                self.git_history_rows = Some(commits);
            }
            Ok(GitActionResult::Pulled) => self.set_status_notice("Pull complete"),
            Ok(GitActionResult::Pushed) => self.set_status_notice("Push complete"),
            Err(error) => self.git_action_error = Some(format!("{error:#}")),
        }
        if refresh_files {
            self.git_history_rows = None;
            self.spawn_background_index();
            self.spawn_external_disk_sync(None);
            self.pending_diff_tabs_refresh = true;
        }
        self.trigger_git_refresh(cx);
        cx.notify();
    }

    fn refresh_open_diff_tabs(&mut self) {
        let open_diffs: Vec<(TabId, String)> = self
            .tabs
            .tabs()
            .iter()
            .filter_map(|t| match &t.kind {
                TabKind::Diff(d) if d.source == DiffSourceKind::HeadVsWorkingTree => {
                    Some((t.id, d.relative_path.clone()))
                }
                _ => None,
            })
            .collect();

        for (tab_id, rel_path) in open_diffs {
            self.schedule_diff_job(
                tab_id,
                DiffJobSpec::HeadVsWorking {
                    relative_path: rel_path,
                    notify_on_error: false,
                },
            );
        }
    }

    fn sync_webview_visibility(&mut self, cx: &mut Context<Self>) {
        let active_web_id = match self.tabs.active_tab() {
            Some(tab) if tab.is_web() => Some(tab.id),
            _ => None,
        };
        for (&id, host) in &self.web_hosts {
            let should_show = active_web_id == Some(id);
            host.update(cx, |h, cx| h.set_visible(should_show, cx));
        }
    }

    fn release_all_webview_focus(&self, cx: &App) {
        for host in self.web_hosts.values() {
            host.read(cx).release_native_focus(cx);
        }
    }

    pub fn set_search_mode(
        &mut self,
        mode: SearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_mode == mode {
            return;
        }
        self.search_mode = mode;
        self.search_selected_idx = 0;
        let query = self.search_input.read(cx).value().to_string();
        self.on_search_changed(&query, cx);
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(mode.placeholder(), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn on_search_changed(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_selected_idx = 0;
        let started = Instant::now();

        if self.search_mode == SearchMode::Web {
            self.search_matches.clear();
            self.web_search_target = resolve_web_search_input(query);
            self.search_intent = SearchIntent::Empty;
            cx.notify();
            return;
        }

        self.web_search_target = WebSearchTarget::Empty;
        let intent = files_mode_search_intent(query);
        match &intent {
            SearchIntent::FindFiles { query } => {
                self.search_matches = self.project_index.search_files(query, 50);
                self.telemetry
                    .record_search_duration(started.elapsed().as_secs_f64() * 1000.0);
            }
            _ => {
                self.search_matches.clear();
            }
        }
        self.search_intent = intent;
        cx.notify();
    }

    fn on_search_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_mode == SearchMode::Web {
            match self.web_search_target.clone() {
                WebSearchTarget::DirectUrl { url, display_host } => {
                    self.open_web_tab(url, display_host, window, cx);
                    self.clear_search_query(window, cx);
                }
                WebSearchTarget::SearchQuery { query, url } => {
                    self.open_web_tab(url, query, window, cx);
                    self.clear_search_query(window, cx);
                }
                WebSearchTarget::Empty => {}
            }
            return;
        }

        if let SearchIntent::FindFiles { query } = self.search_intent.clone() {
            let (_, line) = parse_file_line_query(&query);
            if let Some(hit) = self
                .search_matches
                .get(self.search_selected_idx)
                .or_else(|| self.search_matches.first())
                .cloned()
            {
                self.open_search_result(&hit.path, line, window, cx);
                self.clear_search_query(window, cx);
            }
        }
    }

    fn handle_terminal_event(
        &mut self,
        event: TerminalPaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TerminalPaneEvent::Focused(pane_id) => {
                self.release_all_webview_focus(cx);
                self.active_terminal_id = pane_id;
                self.set_focus_zone(FocusZone::Terminal(pane_id));
                cx.notify();
            }
            TerminalPaneEvent::SplitRequested { pane_id, axis } => {
                self.split_terminal_pane(pane_id, axis, window, cx);
            }
            TerminalPaneEvent::CloseRequested(pane_id) => {
                self.close_terminal_pane(pane_id, window, cx);
            }
            TerminalPaneEvent::FocusAdjacent { pane_id, next } => {
                self.focus_adjacent_terminal_pane(pane_id, next, window, cx);
            }
        }
    }

    fn focus_adjacent_terminal_pane(
        &mut self,
        current_id: u64,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self
            .layout_state
            .terminal_tree
            .as_ref()
            .map(|t| t.pane_ids())
            .unwrap_or_default();
        if ids.len() <= 1 {
            return;
        }
        let pos = ids.iter().position(|&id| id == current_id).unwrap_or(0);
        let target_idx = next_tab_index(pos, ids.len(), next);
        let target_id = ids[target_idx];
        if let Some(pane) = self.terminal_panes.get(&target_id) {
            let focus = pane.read(cx).focus_handle(cx);
            self.release_all_webview_focus(cx);
            self.active_terminal_id = target_id;
            window.focus(&focus, cx);
            self.set_focus_zone(FocusZone::Terminal(target_id));
            cx.notify();
        }
    }

    pub fn open_fresh_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fresh_id = self.next_terminal_id;
        self.next_terminal_id += 1;
        self.layout_state.terminal_tree =
            Some(ove_core::TerminalLayoutNode::Leaf { pane_id: fresh_id });
        let root = self.workspace_root.clone();
        let pane = cx.new(|cx| TerminalPaneView::new(fresh_id, root, self.terminal_zoom, cx));
        let focus = pane.read(cx).focus_handle(cx);
        let sub = cx.subscribe_in(
            &pane,
            window,
            |this, _, event: &TerminalPaneEvent, window, cx| {
                this.handle_terminal_event(event.clone(), window, cx);
            },
        );
        self.terminal_subscriptions.insert(fresh_id, sub);
        self.terminal_panes.insert(fresh_id, pane);
        self.active_terminal_id = fresh_id;
        self.terminal_layout_rev = self.terminal_layout_rev.wrapping_add(1);
        self.set_terminals_visible(true);
        self.release_all_webview_focus(cx);
        window.focus(&focus, cx);
        self.set_focus_zone(FocusZone::Terminal(fresh_id));
        let _ = self.layout_state.save(&self.layout_state_path);
        cx.notify();
    }

    pub fn split_active_terminal(
        &mut self,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_panes.is_empty() || self.layout_state.terminal_tree.is_none() {
            self.open_fresh_terminal(window, cx);
            return;
        }
        self.split_terminal_pane(self.active_terminal_id, axis, window, cx);
    }

    fn split_terminal_pane(
        &mut self,
        target_id: u64,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_id = self.next_terminal_id;
        self.next_terminal_id += 1;

        let did_split = self
            .layout_state
            .terminal_tree
            .as_mut()
            .is_some_and(|tree| tree.split_pane(target_id, axis, new_id));
        if did_split {
            let root = self.workspace_root.clone();
            let pane = cx.new(|cx| TerminalPaneView::new(new_id, root, self.terminal_zoom, cx));
            let focus = pane.read(cx).focus_handle(cx);
            let sub = cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &TerminalPaneEvent, window, cx| {
                    this.handle_terminal_event(event.clone(), window, cx);
                },
            );
            self.terminal_subscriptions.insert(new_id, sub);
            self.terminal_panes.insert(new_id, pane);
            self.active_terminal_id = new_id;
            self.terminal_layout_rev = self.terminal_layout_rev.wrapping_add(1);
            self.set_terminals_visible(true);
            self.release_all_webview_focus(cx);
            window.focus(&focus, cx);
            self.set_focus_zone(FocusZone::Terminal(new_id));
            let _ = self.layout_state.save(&self.layout_state_path);
            cx.notify();
        }
    }

    fn close_terminal_pane(&mut self, pane_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_subscriptions.remove(&pane_id);
        if let Some(pane) = self.terminal_panes.remove(&pane_id) {
            pane.update(cx, |view, _| view.shutdown());
        }

        let next_tree = self
            .layout_state
            .terminal_tree
            .take()
            .and_then(|tree| tree.remove_pane(pane_id));
        match next_tree {
            Some(tree) => {
                if self.active_terminal_id == pane_id {
                    self.active_terminal_id = tree.pane_ids().first().copied().unwrap_or(0);
                }
                self.layout_state.terminal_tree = Some(tree);
            }
            None => {
                // Closing the last pane terminates its shell and enters empty state until reopened.
                self.layout_state.terminal_tree = None;
                self.active_terminal_id = 0;
            }
        }
        self.terminal_layout_rev = self.terminal_layout_rev.wrapping_add(1);
        if let Some(active) = self.terminal_panes.get(&self.active_terminal_id) {
            let focus = active.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            self.set_focus_zone(FocusZone::Terminal(self.active_terminal_id));
        } else {
            window.focus(&self.root_focus, cx);
            self.set_focus_zone(FocusZone::Editor);
        }
        let _ = self.layout_state.save(&self.layout_state_path);
        cx.notify();
    }

    fn spawn_background_index(&mut self) {
        if self
            .bg_index_inflight
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            self.bg_index_pending = true;
            return;
        }
        self.bg_index_pending = false;
        self.bg_index_slot.lock().take();
        let root = self.workspace_root.clone();
        let slot = self.bg_index_slot.clone();
        let inflight = self.bg_index_inflight.clone();
        let spawned = std::thread::Builder::new()
            .name("ove-indexer".to_string())
            .spawn(move || {
                let index = ProjectIndex::build(&root, 40_000);
                *slot.lock() = Some(index);
                inflight.store(false, std::sync::atomic::Ordering::Release);
            });
        if spawned.is_err() {
            self.bg_index_inflight
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }

    fn apply_git_summary(&mut self, summary: GitDiffSummary) {
        if !summary.is_git_repo {
            if self.left_tab == LeftTab::Diff {
                self.left_tab = LeftTab::Files;
            }
            self.show_branch_picker = false;
            self.git_history_rows = None;
        }
        (self.git_file_status_map, self.git_dir_status_dots) = compute_git_status_caches(&summary);
        self.git_summary = summary;
    }

    pub fn trigger_git_refresh(&self, _cx: &mut Context<Self>) {
        let Some((initial_root, initial_gen)) = self
            .bg_git_state
            .lock()
            .request(self.workspace_root.clone(), self.workspace_generation)
        else {
            return;
        };
        let state = self.bg_git_state.clone();
        let spawn_res = std::thread::Builder::new()
            .name("ove-git-diff".to_string())
            .spawn(move || {
                let mut current = (initial_root, initial_gen);
                loop {
                    let (root, run_gen) = current;
                    let summary = collect_git_summary(&root);
                    let next = state.lock().finish_and_next(run_gen, summary);
                    match next {
                        Some(next_job) => current = next_job,
                        None => break,
                    }
                }
            });
        if spawn_res.is_err() {
            self.bg_git_state.lock().on_spawn_failed();
        }
    }

    fn start_coalesced_sync_loop(&self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let mut tick_count: u64 = 0;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    tick_count = tick_count.wrapping_add(1);

                    let alive = cx
                        .update(|window, cx| {
                            weak.update(cx, |this, cx| {
                                this.on_sync_tick(tick_count, window, cx);
                            })
                            .is_ok()
                        })
                        .unwrap_or(false);
                    if !alive {
                        break;
                    }
                }
            })
            .detach();
    }

    fn on_sync_tick(&mut self, tick_count: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.current_tick = tick_count;
        let mut any_dirty = false;
        if self.last_status_notice.is_some() {
            if self.status_notice_tick == 0 {
                self.status_notice_tick = tick_count;
            } else if tick_count.saturating_sub(self.status_notice_tick) >= 310 {
                self.last_status_notice = None;
                self.status_notice_tick = 0;
                any_dirty = true;
            }
        } else {
            self.status_notice_tick = 0;
        }

        // 1. Poll coalesced terminal updates (~60Hz cap prevents UI starvation under heavy output).
        let mut agg_rate: u64 = 0;
        let mut agg_coalesced: u64 = 0;

        for pane in self.terminal_panes.values() {
            let dirty = pane.update(cx, |view, cx| view.poll_updates(cx));
            let tp = pane.read(cx).throughput();
            agg_rate = agg_rate.saturating_add(tp.approx_lines_per_sec);
            agg_coalesced = agg_coalesced.saturating_add(tp.wakeups_coalesced);
            if dirty {
                any_dirty = true;
            }
        }
        self.telemetry
            .update_terminal_throughput(agg_rate, 0, agg_coalesced);

        if let Some(host) = self.tabs.active_id().and_then(|id| self.web_hosts.get(&id))
            && host.read(cx).take_native_focus()
            && self.files_context_menu.take().is_some()
        {
            any_dirty = true;
        }

        // 1b. Poll dirty native WebView2 navigation/loading/SPA source/history events.
        let dirty_web_tabs: Vec<(TabId, Entity<WebSurfaceHost>)> = self
            .web_hosts
            .iter()
            .filter_map(|(&tab_id, host)| {
                host.read(cx)
                    .take_nav_dirty()
                    .then(|| (tab_id, host.clone()))
            })
            .collect();

        let mut pending_new_tabs: Vec<String> = Vec::new();
        for (tab_id, host) in dirty_web_tabs {
            let snap = host.read(cx).snapshot();
            pending_new_tabs.extend(host.read(cx).take_new_window_requests());
            let completed_navs = host.read(cx).take_completed_navigations();
            let title = derive_web_tab_title(snap.document_title.as_deref(), &snap.current_url);
            if let Some(tab) = self.tabs.tab_mut(tab_id)
                && let TabKind::Web(web) = &mut tab.kind
            {
                web.url = snap.current_url.clone();
                web.title = title.clone();
                tab.title = title;
            }
            for nav in completed_navs {
                self.recent_history.record_web(nav.url, nav.title);
            }
            self.recent_history
                .update_web_title(&snap.current_url, snap.document_title.as_deref());
            self.web_zoom_toasts
                .on_zoom_observed(tab_id, snap.zoom_percent, tick_count);
            self.apply_or_defer_address_bar_sync(tab_id, &snap.current_url, window, cx);
            any_dirty = true;
        }
        if self.web_zoom_toasts.expire(tick_count) {
            any_dirty = true;
        }

        // Catch up any address bar that missed a URL navigation while it held focus once focus leaves.
        if !self.web_url_pending_sync.is_empty() {
            let pending_ids: Vec<TabId> = self.web_url_pending_sync.iter().copied().collect();
            for tab_id in pending_ids {
                if let Some(host) = self.web_hosts.get(&tab_id) {
                    let current_url = host.read(cx).snapshot().current_url;
                    if self.apply_or_defer_address_bar_sync(tab_id, &current_url, window, cx) {
                        any_dirty = true;
                    }
                } else {
                    self.web_url_pending_sync.remove(&tab_id);
                }
            }
        }

        for raw_url in pending_new_tabs {
            if let Some(url) = normalize_address_bar_url(&raw_url) {
                let display_host = derive_web_tab_title(None, &url);
                self.open_web_tab(url, display_host, window, cx);
                any_dirty = true;
            }
        }

        // 2. Restart a queued scan before taking a snapshot from an older request.
        if self.bg_index_pending
            && !self
                .bg_index_inflight
                .load(std::sync::atomic::Ordering::Acquire)
        {
            self.spawn_background_index();
        }
        let next_index = self.bg_index_slot.lock().take();
        if let Some(index) = next_index
            && !self.bg_index_pending
            && index.root == self.workspace_root
        {
            self.telemetry
                .record_project_index(index.build_duration_ms, index.file_paths.len());
            self.project_index = index;
            self.index_ready = true;
            self.rebuild_visible_tree_rows();
            if self.search_mode == SearchMode::Files
                && let SearchIntent::FindFiles { ref query } = self.search_intent
            {
                self.search_matches = self.project_index.search_files(query, 50);
            }
            any_dirty = true;
        }

        // 3. Consume completed background Git diff snapshot (single coalesced refresh pass).
        let next_summary = self
            .bg_git_state
            .lock()
            .take_completed(self.workspace_generation);
        if let Some(summary) = next_summary {
            if !self.git_status_ready {
                self.git_status_ready = true;
                any_dirty = true;
            }
            let summary_changed = summary != self.git_summary;
            let force_diff_refresh = std::mem::take(&mut self.pending_diff_tabs_refresh);
            if summary_changed {
                self.apply_git_summary(summary);
                any_dirty = true;
            }
            if summary_changed || force_diff_refresh {
                self.refresh_open_diff_tabs();
                any_dirty = true;
            }
        }

        // 3b. Consume completed off-UI-thread per-file Diff calculations (single-flight per tab).
        let finished_diffs: Vec<BgDiffResult> = {
            let mut guard = self.bg_diff_results.lock();
            std::mem::take(&mut *guard)
        };
        for item in finished_diffs {
            let (apply, next_job) = self.diff_scheduler.complete(
                item.tab_id,
                item.seq,
                item.workspace_gen,
                self.workspace_generation,
            );
            if let Some((next_seq, job)) = next_job {
                self.diff_loading.insert(item.tab_id);
                self.spawn_diff_worker(item.tab_id, next_seq, job);
                continue;
            }
            if !apply {
                continue;
            }
            self.diff_loading.remove(&item.tab_id);
            match item.outcome {
                Ok((lines, added, removed)) => {
                    if let Some(tab) = self.tabs.tab_mut(item.tab_id)
                        && let TabKind::Diff(d) = &mut tab.kind
                    {
                        d.added = added;
                        d.removed = removed;
                    }
                    self.diff_contents.insert(item.tab_id, lines);
                }
                Err(notice) => {
                    if item.notify_on_error {
                        self.set_status_notice(notice.clone());
                    }
                    if let Some(tab) = self.tabs.tab_mut(item.tab_id)
                        && let TabKind::Diff(d) = &mut tab.kind
                    {
                        d.added = 0;
                        d.removed = 0;
                    }
                    self.diff_contents.insert(
                        item.tab_id,
                        vec![DiffLine {
                            kind: DiffLineKind::HunkHeader,
                            old_line: None,
                            new_line: None,
                            text: notice,
                        }],
                    );
                }
            }
            any_dirty = true;
        }

        // 3c. Apply completed off-UI-thread disk reads for externally modified open files.
        let disk_items = self
            .bg_disk_sync_state
            .lock()
            .take_completed(self.workspace_generation);
        for item in disk_items {
            let busy_tabs: HashSet<TabId> = self
                .tabs
                .tabs()
                .iter()
                .filter_map(|t| match &t.kind {
                    TabKind::Code(code) => {
                        let ver = self.tab_edit_versions.get(&t.id).copied().unwrap_or(0);
                        let busy = self.latest_format_seq.contains_key(&t.id)
                            || self
                                .auto_save_scheduler
                                .has_pending_formatted_save(t.id, ver, &code.path)
                            || self.close_intents.tracks_tab(t.id);
                        busy.then_some(t.id)
                    }
                    _ => None,
                })
                .collect();
            let actions = self.tabs.notify_disk_content_where_busy(
                &item.relative_path,
                &item.content,
                |id| busy_tabs.contains(&id),
            );
            for (tab_id, action) in actions {
                match action {
                    DiskSyncAction::ReloadClean => {
                        self.auto_save_scheduler.cancel(tab_id);
                        let ver = self.tab_edit_versions.entry(tab_id).or_insert(0);
                        *ver = ver.wrapping_add(1);
                        self.latest_format_seq.remove(&tab_id);
                        if let Some(tab) = self.tabs.tab_mut(tab_id)
                            && let TabKind::Code(code) = &mut tab.kind
                        {
                            code.eol = item.eol;
                        }
                        if let Some(editor) = self.code_editors.get(&tab_id).cloned() {
                            editor
                                .update(cx, |s, cx| s.set_value(item.content.clone(), window, cx));
                            let buf_bytes = editor.read(cx).text().len();
                            self.pending_editor_history_op.remove(&tab_id);
                            self.code_savepoints
                                .entry(tab_id)
                                .or_insert_with(|| {
                                    EditSavepointTracker::clean(buf_bytes, item.content.len())
                                })
                                .reset_clean(buf_bytes, item.content.len());
                        }
                        any_dirty = true;
                    }
                    DiskSyncAction::ConflictDirty => {
                        self.auto_save_scheduler.stop_retrying(tab_id);
                        self.set_status_notice(format!(
                            "External change in {} (unsaved buffer kept)",
                            item.relative_path
                        ));
                        if self.apply_post_save_close_action(
                            tab_id,
                            SaveAttemptResult::DiskConflict,
                            window,
                            cx,
                        ) {
                            return;
                        }
                        any_dirty = true;
                    }
                }
            }
        }

        // 3d. Apply completed off-UI-thread Ctrl+S format-and-save jobs.
        let format_results: Vec<BgFormatResult> = {
            let mut guard = self.bg_format_results.lock();
            std::mem::take(&mut *guard)
        };
        for res in format_results {
            let (changed, window_closed) = self.finish_format_and_save_code_tab(res, window, cx);
            if window_closed {
                return;
            }
            if changed {
                any_dirty = true;
            }
        }

        // 3e. Fire debounced ~1s idle auto-saves and lock-backoff retries (including Ctrl+S retries).
        let due_auto_saves = self.auto_save_scheduler.take_due(tick_count);
        for tab_id in due_auto_saves {
            if self.auto_save_code_tab(tab_id, window, cx) {
                return;
            }
            any_dirty = true;
        }

        // 4. Drain real-time OS filesystem watcher with ~96ms quiet debounce to coalesce bursts.
        if let Some(watcher) = &self.workspace_watcher {
            let mut saw_event = false;
            if watcher.take_tree_dirty() {
                self.pending_tree_refresh = true;
                saw_event = true;
            }
            if watcher.take_content_dirty() {
                self.pending_content_refresh = true;
                saw_event = true;
            }
            match watcher.take_changed_paths() {
                ChangedPathsBatch::None => {}
                ChangedPathsBatch::Paths(paths) => {
                    self.pending_changed_paths.extend(paths);
                    saw_event = true;
                }
                ChangedPathsBatch::AllOpenFiles => {
                    self.pending_check_all_open_files = true;
                    saw_event = true;
                }
            }
            if saw_event {
                self.last_fs_event_tick = tick_count;
            }
        }

        let has_fs_work = self.pending_tree_refresh
            || self.pending_content_refresh
            || self.pending_check_all_open_files
            || !self.pending_changed_paths.is_empty();
        if has_fs_work && tick_count.saturating_sub(self.last_fs_event_tick) >= 6 {
            if self.pending_tree_refresh {
                self.pending_tree_refresh = false;
                self.spawn_background_index();
            }
            if self.pending_check_all_open_files {
                self.pending_check_all_open_files = false;
                self.pending_changed_paths.clear();
                self.spawn_external_disk_sync(None);
            } else if !self.pending_changed_paths.is_empty() {
                let changed = std::mem::take(&mut self.pending_changed_paths);
                self.spawn_external_disk_sync(Some(&changed));
            }
            if self.pending_content_refresh {
                self.pending_content_refresh = false;
                self.pending_diff_tabs_refresh = true;
                self.trigger_git_refresh(cx);
                any_dirty = true;
            }
        } else if tick_count % 625 == 0 {
            // Low-frequency 10s fallback in case OS watcher misses an event or failed to start.
            self.trigger_git_refresh(cx);
            self.spawn_external_disk_sync(None);
        }

        if any_dirty {
            cx.notify();
        }
    }

    fn spawn_external_disk_sync(&self, changed_paths: Option<&HashSet<String>>) {
        let targets = filter_open_code_tabs_for_changed_paths(self.tabs.tabs(), changed_paths);
        if targets.is_empty() {
            return;
        }
        let Some((initial_gen, initial_epoch, initial_batch)) = self
            .bg_disk_sync_state
            .lock()
            .queue_targets(self.workspace_generation, targets)
        else {
            return;
        };
        let state = self.bg_disk_sync_state.clone();
        let spawn_res = std::thread::Builder::new()
            .name("ove-disk-sync".to_string())
            .spawn(move || {
                let mut current = (initial_gen, initial_epoch, initial_batch);
                loop {
                    let (run_gen, batch_epoch, batch) = current;
                    let mut read_items = Vec::with_capacity(batch.len());
                    for (rel, path) in batch {
                        if let Ok(FileOpenResult::Text { content, eol }) = read_code_file(&path) {
                            read_items.push(BgDiskSyncItem {
                                relative_path: rel,
                                content,
                                eol,
                            });
                        }
                    }
                    let next = state.lock().finish_batch(run_gen, batch_epoch, read_items);
                    match next {
                        Some(next_job) => current = next_job,
                        None => break,
                    }
                }
            });
        if spawn_res.is_err() {
            self.bg_disk_sync_state.lock().on_spawn_failed();
        }
    }

    pub fn dump_telemetry_to_default_file(&mut self, cx: &mut Context<Self>) {
        let target = self.dump_telemetry_path.clone().unwrap_or_else(|| {
            self.workspace_root
                .join("bench-results")
                .join("ove-telemetry.json")
        });
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let snap = self.telemetry.snapshot();
        if let Ok(json) = serde_json::to_string_pretty(&snap)
            && std::fs::write(&target, json).is_ok()
        {
            self.set_status_notice(format!("Telemetry saved: {}", target.display()));
            cx.notify();
        }
    }

    fn shutdown_all_and_persist(&mut self, cx: &mut Context<Self>) {
        self.workspace_watcher = None;
        let _ = self.layout_state.save(&self.layout_state_path);
        if self.dump_telemetry_path.is_some() {
            self.dump_telemetry_to_default_file(cx);
        }
        for pane in self.terminal_panes.values() {
            pane.update(cx, |view, _| view.shutdown());
        }
        let hosts: Vec<Entity<WebSurfaceHost>> = self.web_hosts.drain().map(|(_, h)| h).collect();
        for host in hosts {
            let (host_id, was_ready) = host.update(cx, |h, cx| (h.host_id(), h.dispose(cx)));
            self.web_lifecycle
                .update(cx, |coord, _| coord.retire_host(host_id, was_ready));
        }
        self.web_lifecycle
            .update(cx, |coord, _| coord.begin_app_shutdown());
    }

    fn record_recent_web(&mut self, url: String, title: Option<String>) {
        self.recent_history.record_web(url, title);
    }

    pub fn remove_recent_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if self.recent_history.remove_file(rel_path) {
            cx.notify();
        }
    }

    pub fn remove_recent_web(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.recent_history.remove_web(url) {
            cx.notify();
        }
    }

    pub(crate) fn cut_code_line_if_no_selection(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.code_editors.get(&tab_id).cloned() else {
            return false;
        };
        let state = editor.read(cx);
        let selection = state.selected_range();
        if !selection.is_empty() {
            return false;
        }

        let text = state.value().to_string();
        if text.is_empty() {
            return true;
        }
        let cursor = selection.start;
        let start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let end = text[cursor..]
            .find('\n')
            .map_or(text.len(), |i| cursor + i + 1);
        let mut line = text[start..end].to_string();
        let mut delete_start = start;
        if !line.ends_with('\n') {
            line.push('\n');
            if start != 0 {
                delete_start -= if text[..start].ends_with("\r\n") {
                    2
                } else {
                    1
                };
            }
        }
        let range = text[..delete_start].encode_utf16().count()..text[..end].encode_utf16().count();
        cx.write_to_clipboard(ClipboardItem::new_string(line));
        editor.update(cx, |state, cx| {
            <EditorState as EntityInputHandler>::replace_text_in_range(
                state,
                Some(range),
                "",
                window,
                cx,
            );
        });
        true
    }

    pub(crate) fn mark_pending_editor_history_op(&mut self, tab_id: TabId, op: EditorHistoryOp) {
        if self.code_editors.contains_key(&tab_id) {
            self.pending_editor_history_op.insert(tab_id, op);
        }
    }

    fn handle_close_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.close_intents.close_prompt() else {
            return;
        };
        cx.stop_propagation();
        window.prevent_default();
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => self.answer_close_prompt(id, CloseChoice::Cancel, window, cx),
            "enter" | "space" if !event.is_held => {
                self.answer_close_prompt(id, self.close_choice, window, cx);
            }
            "tab" | "left" | "right" => {
                let backwards = key.key == "left" || (key.key == "tab" && key.modifiers.shift);
                self.close_choice = self.close_choice.next(backwards);
                cx.notify();
            }
            _ => {}
        }
    }

    fn handle_global_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;

        // Escape dismisses active inline overlays (Files CRUD, dirty-close prompt, branch picker)
        // regardless of focus zone; terminal panes consume Escape earlier via stop_propagation.
        if !ks.modifiers.control && !ks.modifiers.alt && ks.key.as_str() == "escape" {
            if self.files_context_menu.take().is_some() {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.file_action.is_some() {
                self.cancel_file_tree_action(cx);
                self.focus_files(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.pending_close_window_dirty || self.close_intents.has_any_waiting() {
                self.cancel_dirty_close(cx);
                cx.stop_propagation();
                return;
            }
            if self.show_branch_picker {
                self.show_branch_picker = false;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.show_web_menu {
                self.show_web_menu = false;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.focus_zone == FocusZone::Search {
                if let Some(id) = self.tabs.active_id() {
                    self.activate_tab(id, window, cx);
                }
                cx.stop_propagation();
                return;
            }
        }

        // Keyboard navigation inside Search (`Up` / `Down`).
        if !ks.modifiers.control && !ks.modifiers.alt && self.focus_zone == FocusZone::Search {
            match ks.key.as_str() {
                "down" if self.left_tab == LeftTab::Search => {
                    let count = match self.search_mode {
                        SearchMode::Files => self.search_matches.len(),
                        SearchMode::Web => 0,
                    };
                    if count > 0 {
                        self.search_selected_idx = (self.search_selected_idx + 1) % count;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                "up" if self.left_tab == LeftTab::Search => {
                    let count = match self.search_mode {
                        SearchMode::Files => self.search_matches.len(),
                        SearchMode::Web => 0,
                    };
                    if count > 0 {
                        self.search_selected_idx = if self.search_selected_idx == 0 {
                            count - 1
                        } else {
                            self.search_selected_idx - 1
                        };
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if !ks.modifiers.control || ks.modifiers.alt {
            return;
        }
        match ks.key.as_str() {
            "p" | "k" => {
                self.focus_search(window, cx);
                cx.stop_propagation();
            }
            "s" => {
                self.format_and_save_active_code_tab(window, cx);
                cx.stop_propagation();
            }
            "w" => {
                if let Some(id) = self.tabs.active_id() {
                    self.request_close_tab(id, window, cx);
                }
                cx.stop_propagation();
            }
            "tab" => {
                self.cycle_tab(!ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "1" => {
                self.focus_search(window, cx);
                cx.stop_propagation();
            }
            "2" => {
                if let Some(id) = self.tabs.active_id() {
                    self.activate_tab(id, window, cx);
                }
                cx.stop_propagation();
            }
            "3" => {
                self.set_terminals_visible(true);
                self.release_all_webview_focus(cx);
                if let Some(pane) = self.terminal_panes.get(&self.active_terminal_id) {
                    let fh = pane.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                    self.set_focus_zone(FocusZone::Terminal(self.active_terminal_id));
                }
                cx.notify();
                cx.stop_propagation();
            }
            "\\" => {
                let axis = if ks.modifiers.shift {
                    SplitAxis::Vertical
                } else {
                    SplitAxis::Horizontal
                };
                self.split_active_terminal(axis, window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let ws_path = self.workspace_display_path();
        let git_branch = self.git_summary.is_git_repo.then(|| {
            self.git_summary
                .branch
                .clone()
                .unwrap_or_else(|| "HEAD".to_string())
        });

        // Titlebar: height 34px, bg `--panel`, border-bottom `--border`
        div()
            .h(px(34.))
            .pl(px(8.))
            .flex_none()
            .flex()
            .items_center()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.border)
            // `ove` serif wordmark (EB Garamond / Georgia 19px #1F1D1A)
            .child(
                div()
                    .ml(px(8.))
                    .mr(px(10.))
                    .mt(px(-2.))
                    .font_family("EB Garamond")
                    .text_size(px(19.))
                    .text_color(p.wordmark)
                    .child("ove"),
            )
            // Workspace path pill
            .child(
                div()
                    .id("title-workspace-btn")
                    .h(px(24.))
                    .px(px(7.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.prompt_open_workspace_folder(window, cx);
                    }))
                    .child(ove_color_icon(self.workspace_icon_asset()))
                    .child(ws_path)
                    .child(ove_icon(IconName::ChevronDown, 11., p.dim)),
            )
            // Git branch selector (rendered only when workspace is a real Git repository)
            .when_some(git_branch, |bar, branch| {
                bar.child(div().w(px(1.)).h(px(14.)).mx(px(4.)).bg(p.border2))
                    .child(
                        div()
                            .id("title-branch-btn")
                            .h(px(24.))
                            .px(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(12.5))
                            .text_color(p.muted)
                            .hover(|s| s.bg(p.hover).text_color(p.text))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_branch_picker(cx);
                            }))
                            .child(ove_icon(IconName::GitBranch, 13., p.muted))
                            .child(branch)
                            .child(ove_icon(IconName::ChevronDown, 11., p.dim)),
                    )
            })
            // Draggable spacer
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            // Windows 46×34 window controls with 10×10 1px-stroke SVGs
            .child(
                div()
                    .id("wc-min")
                    .w(px(46.))
                    .h(px(34.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(p.hover))
                    .on_click(|_, window, _| window.minimize_window())
                    .child(ove_custom_svg(
                        "ove-icons/wc-min.svg",
                        10.,
                        rgb(0x3B372F).into(),
                    )),
            )
            .child(
                div()
                    .id("wc-max")
                    .w(px(46.))
                    .h(px(34.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(p.hover))
                    .on_click(|_, window, _| window.zoom_window())
                    .child(ove_custom_svg(
                        "ove-icons/wc-max.svg",
                        10.,
                        rgb(0x3B372F).into(),
                    )),
            )
            .child(
                div()
                    .id("wc-close")
                    .group("wc-close-btn")
                    .w(px(46.))
                    .h(px(34.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.bg(p.close_red))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.request_close_window(window, cx) {
                            window.remove_window();
                        }
                    }))
                    .child(
                        svg()
                            .path("ove-icons/wc-close.svg")
                            .flex_none()
                            .w(px(10.))
                            .h(px(10.))
                            .text_color(rgb(0x3B372F))
                            .group_hover("wc-close-btn", |s| s.text_color(rgb(0xFFFFFF))),
                    ),
            )
    }

    fn update_terminal_split_ratio(&mut self, path: &[bool], ratio: f32) {
        if self
            .layout_state
            .terminal_tree
            .as_mut()
            .is_some_and(|tree| tree.set_ratio_at_path(path, ratio))
        {
            let _ = self.layout_state.save(&self.layout_state_path);
        }
    }

    fn render_right_terminal_column(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let scaled = |value| px(value * f32::from(self.terminal_zoom) / 100.0);
        let pane_count = self.terminal_panes.len();
        let avail_w = self.layout_state.terminal_dock_width.max(260.0);
        let avail_h =
            (f32::from(window.viewport_size().height) - 34.0 - 26.0 - f32::from(scaled(32.)))
                .max(200.0);
        let term_rev = self.terminal_layout_rev;
        let weak_wb = cx.entity().downgrade();
        let on_ratio_change: Arc<dyn Fn(&[bool], f32, &mut App)> =
            Arc::new(move |path, ratio, cx| {
                let _ = weak_wb.update(cx, |this, _| {
                    this.update_terminal_split_ratio(path, ratio);
                });
            });

        div()
            .id("ove-right-terminal-col")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.bg)
            // Terminal dock header: `>_ Terminal [count]` (splits live in each pane's `⋯` menu & shortcuts)
            .child(
                div()
                    .h(scaled(32.))
                    .pl(px(10.))
                    .pr(px(8.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(scaled(12.))
                            .text_color(p.text)
                            .child(ove_icon(IconName::Terminal, 13., p.muted))
                            .child("Terminal")
                            .child(
                                div()
                                    .px(px(5.))
                                    .rounded(px(8.))
                                    .bg(p.hover)
                                    .text_size(scaled(10.5))
                                    .line_height(scaled(15.))
                                    .text_color(p.muted)
                                    .child(format!("{pane_count}")),
                            ),
                    ),
            )
            // Resizable terminal split panes or empty-dock launch prompt
            .child(
                if let Some(tree) = self.layout_state.terminal_tree.as_ref()
                    && !self.terminal_panes.is_empty()
                {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(render_terminal_split_tree(
                            tree,
                            &self.terminal_panes,
                            "root".to_string(),
                            Vec::new(),
                            avail_w,
                            avail_h,
                            term_rev,
                            on_ratio_change,
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .px(px(16.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .child(ove_icon(IconName::Terminal, 22., p.dim))
                        .child(
                            div()
                                .text_size(scaled(12.))
                                .text_color(p.muted)
                                .child("No active terminal session"),
                        )
                        .child(
                            div()
                                .id("term-open-fresh-btn")
                                .h(px(28.))
                                .px(px(12.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .bg(p.accent)
                                .hover(|s| s.bg(p.accent2))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(scaled(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(0xFFFFFF))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_fresh_terminal(window, cx);
                                }))
                                .child(ove_icon(IconName::Terminal, 13., rgb(0xFFFFFF).into()))
                                .child("Open Terminal"),
                        )
                        .into_any_element()
                },
            )
    }

    fn render_close_prompt(&self, id: TabId, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let tab = self.tabs.tabs().iter().find(|t| t.id == id);
        let title = tab.map_or("this file", |t| t.title.as_str());
        let detail = if self.close_conflict_path(id).is_some() {
            "The file changed on disk. Save opens a comparison first."
        } else {
            "Saving failed. Choose Save to retry."
        };
        let button = |choice, label: &'static str, key: &'static str| {
            let primary = choice == CloseChoice::Save;
            div()
                .id(key)
                .h(px(29.))
                .px(px(13.))
                .rounded(px(6.))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if self.close_choice == choice {
                    p.accent
                } else if primary {
                    p.text
                } else if choice == CloseChoice::Discard {
                    p.bg
                } else {
                    p.border2
                })
                .bg(if primary { p.text } else { p.bg })
                .text_color(if primary { p.bg } else { p.text })
                .hover(move |s| s.bg(if primary { p.muted } else { p.hover }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.answer_close_prompt(id, choice, window, cx);
                }))
                .child(label)
        };
        deferred(
            div()
                .id("save-close-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x2D271E26))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(366.))
                        .p(px(20.))
                        .rounded(px(11.))
                        .border_1()
                        .border_color(p.border2)
                        .bg(p.bg)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(19.))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .size(px(34.))
                                        .flex_none()
                                        .rounded(px(9.))
                                        .bg(p.hover)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(ove_color_icon(file_icon_asset(
                                            title, None, false, false,
                                        ))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .truncate()
                                                .child(format!("Save changes to “{title}”?")),
                                        )
                                        .child(div().text_color(p.muted).child(detail)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(button(CloseChoice::Discard, "Don't Save", "close-discard"))
                                .child(div().flex_1())
                                .child(button(CloseChoice::Cancel, "Cancel", "close-cancel"))
                                .child(button(CloseChoice::Save, "Save", "close-save")),
                        ),
                ),
        )
        .with_priority(100)
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let sidebar_visible = self.show_sidebar;
        let sidebar_tip = if sidebar_visible {
            "Hide Sidebar"
        } else {
            "Show Sidebar"
        };
        let waiting = self.waiting_close_tab().and_then(|id| {
            self.tabs
                .tabs()
                .iter()
                .find(|t| t.id == id)
                .map(|tab| (id, tab.title.clone()))
        });
        let status_notice = self
            .last_status_notice
            .clone()
            .filter(|_| waiting.is_none());

        let (ctx_primary, ctx_lang, ctx_eol) = match self.tabs.active_tab() {
            Some(tab) => match &tab.kind {
                TabKind::Web(w) => {
                    let error = self.web_hosts.get(&tab.id).and_then(|host| {
                        let snapshot = host.read(cx).snapshot();
                        snapshot
                            .init_error
                            .map(|_| "Error".to_string())
                            .or(snapshot.last_nav_error)
                    });
                    let title = error
                        .map_or_else(|| w.title.clone(), |error| format!("{} · {error}", w.title));
                    (title, "Web".to_string(), None)
                }
                TabKind::Code(c) => {
                    let pos = self
                        .code_editors
                        .get(&tab.id)
                        .map(|ed| {
                            let pos = ed.read(cx).cursor_position();
                            format!("Ln {}, Col {}", pos.line + 1, pos.character + 1)
                        })
                        .unwrap_or_else(|| "Ln 1, Col 1".to_string());
                    (pos, capitalize(&c.language), Some(c.eol.label()))
                }
                TabKind::Diff(d) => (
                    format!("+{} −{}", d.added, d.removed),
                    capitalize(language_from_path(&d.relative_path)),
                    None,
                ),
            },
            None => ("Ready".to_string(), "Plain".to_string(), None),
        };

        // Status bar: 26px height, left notice & right contextual readout
        div()
            .h(px(26.))
            .px(px(6.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .bg(p.panel)
            .border_t_1()
            .border_color(p.border)
            .text_size(px(11.5))
            .text_color(p.muted)
            .child(
                status_btn("sb-sidebar-toggle", sidebar_visible, p)
                    .tooltip(move |window, cx| Tooltip::new(sidebar_tip).build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_sidebar_visible(!this.show_sidebar);
                        cx.notify();
                    }))
                    .child(ove_icon(
                        IconName::PanelLeft,
                        13.,
                        if sidebar_visible { p.accent2 } else { p.muted },
                    )),
            )
            .when_some(waiting, |bar, (id, title)| {
                bar.child(
                    div()
                        .ml(px(6.))
                        .max_w(px(220.))
                        .truncate()
                        .child(format!("Saving {title}…")),
                )
                .child(
                    status_btn("cancel-close", false, p)
                        .child("Cancel close")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_intents.cancel_tab_close(id);
                            cx.notify();
                        })),
                )
            })
            .when_some(status_notice, |bar, msg| {
                let is_err = msg.contains("failed")
                    || msg.contains("Failed")
                    || msg.contains("blocked")
                    || msg.contains("cannot")
                    || msg.contains("too large")
                    || msg.contains("Unable");
                bar.child(
                    div()
                        .id("sb-notice")
                        .ml(px(6.))
                        .px(px(6.))
                        .h(px(18.))
                        .rounded(px(4.))
                        .bg(if is_err {
                            rgb(0xF8E6E1).into()
                        } else {
                            p.hover
                        })
                        .text_size(px(11.))
                        .text_color(if is_err { p.red } else { p.text })
                        .flex()
                        .items_center()
                        .max_w(px(360.))
                        .truncate()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.last_status_notice = None;
                            this.status_notice_tick = 0;
                            cx.notify();
                        }))
                        .child(msg),
                )
            })
            .child(div().flex_1())
            .child(status_btn("sb-ctx", false, p).child(ctx_primary))
            .child(status_btn("sb-lang", false, p).child(ctx_lang))
            .child(status_btn("sb-enc", false, p).child("UTF-8"))
            .when_some(ctx_eol, |bar, eol| {
                bar.child(status_btn("sb-eol", false, p).child(eol))
            })
            .child(
                status_btn("sb-term-toggle", self.show_terminals, p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_terminals_visible(!this.show_terminals);
                        cx.notify();
                    }))
                    .child(ove_icon(
                        IconName::Terminal,
                        13.,
                        if self.show_terminals {
                            p.accent2
                        } else {
                            p.muted
                        },
                    )),
            )
    }
}

impl Render for OveWorkbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.telemetry.record_ui_frame();
        let p = self.palette;

        let show_sidebar = self.show_sidebar;
        let show_terminals = self.show_terminals;
        let viewport_w = f32::from(window.viewport_size().width);
        let (eff_sidebar_w, eff_term_w, tight_viewport) = resolve_workbench_column_widths(
            viewport_w,
            show_sidebar,
            self.layout_state.sidebar_width,
            show_terminals,
            self.layout_state.terminal_dock_width,
        );
        let weak_cols = cx.entity().downgrade();
        let zoom_owner = weak_cols.clone();
        let main_cols_id = SharedString::from(format!(
            "ove-main-columns-{}-{}",
            self.workspace_generation, self.main_columns_rev
        ));
        let files_context_menu = (show_sidebar && self.left_tab == LeftTab::Files)
            .then_some(self.files_context_menu.as_ref())
            .flatten()
            .map(|(target, position)| {
                (
                    target.clone(),
                    files_context_menu_bounds(target, *position, window.viewport_size()),
                )
            });
        let menu_bounds = files_context_menu.as_ref().map(|(_, bounds)| *bounds);

        let main_columns = h_resizable(main_cols_id)
            .on_resize(move |state, _window, cx| {
                let sizes = state.read(cx).sizes();
                if sizes.len() < 3 {
                    return;
                }
                let next_sidebar = show_sidebar.then(|| f32::from(sizes[0]));
                let next_term = show_terminals.then(|| f32::from(sizes[2]));
                let _ = weak_cols.update(cx, |this, _| {
                    let mut changed = false;
                    if let Some(w) = next_sidebar
                        && (WORKBENCH_SIDEBAR_MIN..=WORKBENCH_SIDEBAR_MAX).contains(&w)
                        && (this.layout_state.sidebar_width - w).abs() >= 1.0
                    {
                        this.layout_state.sidebar_width = w;
                        changed = true;
                    }
                    if let Some(w) = next_term
                        && (WORKBENCH_TERMINAL_MIN..=WORKBENCH_TERMINAL_MAX).contains(&w)
                        && (this.layout_state.terminal_dock_width - w).abs() >= 1.0
                    {
                        this.layout_state.terminal_dock_width = w;
                        changed = true;
                    }
                    if changed {
                        let _ = this.layout_state.save(&this.layout_state_path);
                    }
                });
            })
            // Fixed slot 0: Left Sidebar (keeps preferred width across hide/show)
            .child(
                resizable_panel()
                    .visible(show_sidebar)
                    .size(px(eff_sidebar_w))
                    .size_range(px(WORKBENCH_SIDEBAR_MIN)..px(WORKBENCH_SIDEBAR_MAX))
                    .when(!tight_viewport, |panel| panel.fixed())
                    .flex_grow_0()
                    .flex_shrink_1()
                    .child(zoomable_panel(
                        render_left_sidebar(self, window, cx),
                        ZoomRegion::Sidebar,
                        zoom_owner.clone(),
                    )),
            )
            // Fixed slot 1: Center Editor / Diff / Web stage (absorbs space freed by hiding sidebar)
            .child(
                resizable_panel()
                    .size_range(px(WORKBENCH_CENTER_MIN)..px(2400.))
                    .child(zoomable_panel(
                        render_center_stage(self, menu_bounds, window, cx),
                        ZoomRegion::Center,
                        zoom_owner.clone(),
                    )),
            )
            // Fixed slot 2: Right Integrated Terminal dock (keeps preferred width across sidebar toggle)
            .child(
                resizable_panel()
                    .visible(show_terminals)
                    .size(px(eff_term_w))
                    .size_range(px(WORKBENCH_TERMINAL_MIN)..px(WORKBENCH_TERMINAL_MAX))
                    .when(!tight_viewport, |panel| panel.fixed())
                    .flex_grow_0()
                    .flex_shrink_1()
                    .child(zoomable_panel(
                        self.render_right_terminal_column(window, cx),
                        ZoomRegion::Terminal,
                        zoom_owner.clone(),
                    )),
            );

        div()
            .id("ove-root")
            .relative()
            .track_focus(&self.root_focus)
            .capture_key_down(cx.listener(Self::handle_close_prompt_key))
            .on_key_down(cx.listener(Self::handle_global_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.suppress_blank_create_mouse_up = false;
                    if this.files_context_menu.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.suppress_blank_create_mouse_up) {
                        return;
                    }
                    this.dismiss_blank_create_action_if_empty(cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.bg)
            .text_color(p.text)
            .text_size(px(12.5))
            // 1. Custom 34px Titlebar
            .child(self.render_title_bar(cx))
            // 2. Resizable 3-Column Workbench (18% | 52% | 30%)
            .child(div().flex_1().min_h_0().w_full().child(main_columns))
            // 3. Quiet 26px Status Bar
            .child(self.render_status_bar(cx))
            // 4. Window-anchored floating context menu (may overlay center editor stage)
            .when_some(files_context_menu, |root, (target, bounds)| {
                root.child(render_files_context_menu(target, bounds, p, cx))
            })
            .when_some(self.close_intents.close_prompt(), |root, id| {
                root.child(self.render_close_prompt(id, cx))
            })
    }
}

fn status_btn(id: &'static str, active: bool, p: OvePalette) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(20.))
        .px(px(6.))
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_color(if active { p.accent2 } else { p.muted })
        .hover(move |s| s.bg(p.hover).text_color(p.text))
}

const WORKBENCH_SIDEBAR_MIN: f32 = 190.0;
const WORKBENCH_SIDEBAR_MAX: f32 = 420.0;
const WORKBENCH_CENTER_MIN: f32 = 340.0;
const WORKBENCH_TERMINAL_MIN: f32 = 260.0;
const WORKBENCH_TERMINAL_MAX: f32 = 1080.0;

/// Computes effective sidebar & terminal widths for the current viewport without mutating
/// the user's saved preferences, guaranteeing minimum column widths in tight windows (e.g. 980px).
pub(crate) fn resolve_workbench_column_widths(
    viewport_w: f32,
    show_sidebar: bool,
    saved_sidebar: f32,
    show_terminals: bool,
    saved_terminal: f32,
) -> (f32, f32, bool) {
    let mut sb = saved_sidebar.clamp(WORKBENCH_SIDEBAR_MIN, WORKBENCH_SIDEBAR_MAX);
    let mut tm = saved_terminal.clamp(WORKBENCH_TERMINAL_MIN, WORKBENCH_TERMINAL_MAX);
    let active_sb = if show_sidebar { sb } else { 0.0 };
    let active_tm = if show_terminals { tm } else { 0.0 };
    let needed = active_sb + active_tm + WORKBENCH_CENTER_MIN;

    if viewport_w <= 1.0 || needed <= viewport_w {
        return (sb, tm, false);
    }

    let excess = needed - viewport_w;
    let sb_slack = if show_sidebar {
        (sb - WORKBENCH_SIDEBAR_MIN).max(0.0)
    } else {
        0.0
    };
    let tm_slack = if show_terminals {
        (tm - WORKBENCH_TERMINAL_MIN).max(0.0)
    } else {
        0.0
    };
    let total_slack = sb_slack + tm_slack;
    if total_slack > 0.0 {
        let trim = excess.min(total_slack);
        if show_sidebar {
            sb = (sb - trim * (sb_slack / total_slack)).max(WORKBENCH_SIDEBAR_MIN);
        }
        if show_terminals {
            tm = (tm - trim * (tm_slack / total_slack)).max(WORKBENCH_TERMINAL_MIN);
        }
    }
    (sb, tm, true)
}

pub(crate) fn should_dismiss_file_action_on_outside_click(
    action: Option<&FileTreeAction>,
    input_value: &str,
) -> bool {
    matches!(
        action,
        Some(FileTreeAction::NewFile { .. } | FileTreeAction::NewFolder { .. })
    ) && input_value.trim().is_empty()
}

pub(crate) fn join_create_path(
    parent_dir: Option<&str>,
    name: &str,
) -> Result<String, &'static str> {
    let trimmed = name.trim().replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty() {
        return Err("Name cannot be empty");
    }
    if let Some(parent) = parent_dir.map(str::trim).filter(|p| !p.is_empty()) {
        Ok(format!("{parent}/{trimmed}"))
    } else {
        Ok(trimmed.to_string())
    }
}

fn rename_selection(name: &str, is_dir: bool) -> std::ops::Range<usize> {
    let end = name
        .rfind('.')
        .filter(|&dot| !is_dir && dot > 0)
        .unwrap_or(name.len());
    0..end
}

pub(crate) fn resolve_rename_path(target: &str, new_name: &str) -> Result<String, &'static str> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err("Name cannot be empty");
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err("Name cannot contain path separators");
    }
    if let Some((parent, _)) = target.rsplit_once('/') {
        Ok(format!("{parent}/{trimmed}"))
    } else {
        Ok(trimmed.to_string())
    }
}

pub(crate) fn expand_ancestors(collapsed_dirs: &mut HashSet<String>, rel_path: &str) {
    let mut cur = rel_path;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        collapsed_dirs.remove(parent);
        cur = parent;
    }
}

pub(crate) fn expand_dir_and_ancestors(collapsed_dirs: &mut HashSet<String>, dir_rel: &str) {
    collapsed_dirs.remove(dir_rel);
    expand_ancestors(collapsed_dirs, dir_rel);
}

pub(crate) fn collect_dirty_tabs_under_target(
    tabs: &[ove_core::Tab],
    target: &str,
) -> Vec<(TabId, String)> {
    let prefix = format!("{target}/");
    tabs.iter()
        .filter_map(|t| match &t.kind {
            TabKind::Code(c)
                if c.dirty
                    && (c.relative_path == target || c.relative_path.starts_with(&prefix)) =>
            {
                Some((t.id, c.relative_path.clone()))
            }
            _ => None,
        })
        .collect()
}

fn format_file_tree_error(err: &anyhow::Error) -> String {
    let msg = err.to_string();
    if msg.contains("already exists") {
        "Target already exists".to_string()
    } else if msg.contains("invalid name") {
        "Name contains invalid characters".to_string()
    } else if msg.contains("cannot be empty") {
        "Name cannot be empty".to_string()
    } else if msg.contains("stay inside workspace") || msg.contains(".git") {
        "Invalid path".to_string()
    } else {
        msg
    }
}

fn extract_line_from_chunks<'a>(
    chunks: impl Iterator<Item = &'a str>,
    target_line: usize,
) -> String {
    let mut line = 0usize;
    let mut out = String::new();
    for chunk in chunks {
        for piece in chunk.split_inclusive('\n') {
            if line == target_line {
                out.push_str(piece);
                if piece.ends_with('\n') {
                    return out;
                }
            } else if piece.ends_with('\n') {
                line += 1;
            }
        }
    }
    out
}

pub(crate) fn next_tab_index(current: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if forward {
        (current + 1) % len
    } else if current == 0 {
        len - 1
    } else {
        current - 1
    }
}

fn compute_head_vs_working_diff_bg(
    workspace_root: &std::path::Path,
    relative_path: &str,
) -> Result<(Vec<DiffLine>, usize, usize), String> {
    match read_git_working_diff(workspace_root, relative_path) {
        Ok(GitPatchResult::Lines {
            lines,
            added,
            removed,
        }) => Ok((lines, added, removed)),
        Ok(GitPatchResult::Binary) => Err(format!(
            "Binary file cannot show line diff: {relative_path}"
        )),
        Ok(GitPatchResult::TooLarge {
            size_bytes,
            limit_bytes,
        }) => Err(format!(
            "File too large for line diff: {relative_path} ({} > {})",
            format_byte_size(size_bytes),
            format_byte_size(limit_bytes)
        )),
        Err(err) => Err(format!("Unable to diff {relative_path}: {err}")),
    }
}

fn compute_buffer_vs_disk_diff_bg(
    full_path: &std::path::Path,
    relative_path: &str,
    buffer_text: &str,
) -> Result<(Vec<DiffLine>, usize, usize), String> {
    let disk_text = if !full_path.exists() {
        String::new()
    } else {
        match read_code_file(full_path) {
            Ok(FileOpenResult::Text { content, .. }) => content,
            Ok(FileOpenResult::Binary { size_bytes }) => {
                return Err(format!(
                    "Disk version is binary and cannot be diffed: {relative_path} ({})",
                    format_byte_size(size_bytes)
                ));
            }
            Ok(FileOpenResult::TooLarge {
                size_bytes,
                limit_bytes,
            }) => {
                return Err(format!(
                    "Disk version too large to diff: {relative_path} ({} > {})",
                    format_byte_size(size_bytes),
                    format_byte_size(limit_bytes)
                ));
            }
            Err(err) => {
                return Err(format!("Unable to read disk version: {err}"));
            }
        }
    };
    let lines = compute_hunk_diff(buffer_text, &disk_text, 3);
    let added = lines
        .iter()
        .filter(|l| l.kind == DiffLineKind::Added)
        .count();
    let removed = lines
        .iter()
        .filter(|l| l.kind == DiffLineKind::Removed)
        .count();
    Ok((lines, added, removed))
}

fn format_byte_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn stable_hash(path: &std::path::Path) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod web_focus_tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use ove_core::{CodeTab, LineEnding, Tab, TabKind};

    use super::{
        AddressBarSyncAction, BgGitSyncState, DiffJobSpec, DiffTaskScheduler, FocusZone,
        collect_dirty_tabs_under_target, derive_web_tab_title, expand_ancestors, join_create_path,
        next_tab_index, plan_address_bar_sync, resolve_rename_path,
        resolve_workbench_column_widths, should_refocus_editor,
    };

    #[::core::prelude::v1::test]
    fn bg_git_sync_state_never_loses_queued_refresh_across_thread_interleavings() {
        use ove_core::GitDiffSummary;
        use std::sync::{Arc, Barrier};

        let state = Arc::new(parking_lot::Mutex::new(BgGitSyncState::default()));
        let root = PathBuf::from("/repo");
        let make_summary = |branch: &str| GitDiffSummary {
            is_git_repo: true,
            branch: Some(branch.to_string()),
            ..Default::default()
        };

        // Controlled thread interleaving reproducing the publish/clear race:
        // Worker finishes run 1, UI immediately reads run 1 while a rerun was queued;
        // the worker MUST continue into run 2 instead of leaving rerun stranded.
        let entered_run1 = Arc::new(Barrier::new(2));
        let proceed_run1 = Arc::new(Barrier::new(2));
        let finished_run1_publish = Arc::new(Barrier::new(2));
        let proceed_run2 = Arc::new(Barrier::new(2));

        let initial = state
            .lock()
            .request(root.clone(), 1)
            .expect("spawns worker");
        let state_bg = state.clone();
        let b_enter = entered_run1.clone();
        let b_proc1 = proceed_run1.clone();
        let b_pub1 = finished_run1_publish.clone();
        let b_proc2 = proceed_run2.clone();

        let handle = std::thread::spawn(move || {
            let mut cur = initial;
            let mut pass = 0usize;
            loop {
                pass += 1;
                if pass == 1 {
                    b_enter.wait();
                    b_proc1.wait();
                } else if pass == 2 {
                    b_proc2.wait();
                }
                let summary = if pass == 1 {
                    make_summary("pass-1")
                } else {
                    make_summary("pass-2")
                };
                let next = state_bg.lock().finish_and_next(cur.1, summary);
                if pass == 1 {
                    b_pub1.wait();
                }
                match next {
                    Some(job) => cur = job,
                    None => break,
                }
            }
            pass
        });

        // Wait until run 1 is in flight, then queue a refresh while run 1 is still active.
        entered_run1.wait();
        assert!(state.lock().request(root.clone(), 1).is_none());
        proceed_run1.wait();

        // UI consumes pass-1 result right as pass 1 finishes; worker must STILL execute pass 2.
        finished_run1_publish.wait();
        let first = state.lock().take_completed(1).expect("pass-1 published");
        assert_eq!(first.branch.as_deref(), Some("pass-1"));

        proceed_run2.wait();
        let total_passes = handle.join().unwrap();
        assert_eq!(total_passes, 2);

        let second = state
            .lock()
            .take_completed(1)
            .expect("queued pass-2 must never be lost");
        assert_eq!(second.branch.as_deref(), Some("pass-2"));

        // After worker exits, a subsequent refresh immediately starts a fresh worker.
        assert!(state.lock().request(root, 1).is_some());
    }

    #[::core::prelude::v1::test]
    fn diff_task_scheduler_enforces_single_flight_and_coalesces_rapid_refreshes() {
        let mut sched = DiffTaskScheduler::default();
        let make_job = |path: &str| DiffJobSpec::HeadVsWorking {
            relative_path: path.to_string(),
            notify_on_error: false,
        };

        // First schedule launches immediately.
        let seq1 = sched.schedule(7, make_job("a.rs"));
        assert_eq!(seq1, Some(1));

        // Rapid saves while seq1 is in flight do NOT spawn concurrent workers; only latest is queued.
        assert_eq!(sched.schedule(7, make_job("a.rs")), None);
        assert_eq!(sched.schedule(7, make_job("a.rs")), None);

        // When seq1 finishes, stale result is NOT applied and exactly ONE trailing rerun spawns (seq=3).
        let (apply1, rerun1) = sched.complete(7, 1, 2, 2);
        assert!(!apply1);
        let (seq3, job3) = rerun1.expect("expected single coalesced trailing job");
        assert_eq!(seq3, 3);
        assert_eq!(job3, make_job("a.rs"));

        // Trailing job finishes cleanly with no newer pending request -> result applies.
        let (apply3, rerun3) = sched.complete(7, 3, 2, 2);
        assert!(apply3);
        assert!(rerun3.is_none());

        // Closing a tab cancels queued reruns and rejects late completions.
        assert_eq!(sched.schedule(9, make_job("b.rs")), Some(4));
        assert_eq!(sched.schedule(9, make_job("b.rs")), None);
        sched.cancel_tab(9);
        assert_eq!(sched.complete(9, 4, 2, 2), (false, None));

        // Workspace switch rejects stale completions from previous generation.
        assert_eq!(sched.schedule(10, make_job("c.rs")), Some(6));
        assert_eq!(sched.complete(10, 6, 2, 3), (false, None));
    }

    #[::core::prelude::v1::test]
    fn rename_selects_the_stem_except_for_folders_and_dotfiles() {
        for (name, is_dir, expected) in [
            ("main.rs", false, "main"),
            ("归档.tar.gz", false, "归档.tar"),
            (".gitignore", false, ".gitignore"),
            (".env.local", false, ".env"),
            ("LICENSE", false, "LICENSE"),
            ("src.v2", true, "src.v2"),
        ] {
            assert_eq!(&name[super::rename_selection(name, is_dir)], expected);
        }
    }

    #[::core::prelude::v1::test]
    fn files_tree_helpers_join_paths_expand_ancestors_and_detect_dirty_tabs() {
        assert_eq!(join_create_path(None, "foo.rs"), Ok("foo.rs".to_string()));
        assert_eq!(
            join_create_path(Some("src/sub"), "bar.rs"),
            Ok("src/sub/bar.rs".to_string())
        );
        assert!(join_create_path(Some("src"), "   ").is_err());

        assert_eq!(
            resolve_rename_path("src/old.rs", "new.rs"),
            Ok("src/new.rs".to_string())
        );
        assert_eq!(
            resolve_rename_path("root.txt", "renamed.txt"),
            Ok("renamed.txt".to_string())
        );
        assert!(resolve_rename_path("src/old.rs", "a/b.rs").is_err());

        let mut collapsed =
            HashSet::from(["a".to_string(), "a/b".to_string(), "other".to_string()]);
        expand_ancestors(&mut collapsed, "a/b/file.rs");
        assert!(!collapsed.contains("a"));
        assert!(!collapsed.contains("a/b"));
        assert!(collapsed.contains("other"));

        let make_code_tab = |id: u64, rel: &str, dirty: bool| Tab {
            id,
            title: rel.to_string(),
            kind: TabKind::Code(CodeTab {
                path: PathBuf::from(rel),
                relative_path: rel.to_string(),
                language: "rust".to_string(),
                eol: LineEnding::Lf,
                dirty,
                disk_conflict: false,
                disk_snapshot: String::new(),
            }),
        };
        let tabs = vec![
            make_code_tab(1, "src/a.rs", true),
            make_code_tab(2, "src/b.rs", false),
            make_code_tab(3, "src/nested/c.rs", true),
            make_code_tab(4, "src_other/d.rs", true),
        ];
        let dirty = collect_dirty_tabs_under_target(&tabs, "src");
        assert_eq!(
            dirty,
            vec![
                (1, "src/a.rs".to_string()),
                (3, "src/nested/c.rs".to_string()),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn resolve_workbench_column_widths_preserves_saved_widths_and_clamps_in_narrow_windows() {
        // Normal 1440px window keeps exact saved widths with all 3 columns visible.
        let (sb, tm, tight) = resolve_workbench_column_widths(1440.0, true, 259.0, true, 432.0);
        assert_eq!((sb, tm, tight), (259.0, 432.0, false));

        // Hiding sidebar on 1440px preserves terminal width verbatim (center absorbs freed 259px).
        let (sb, tm, tight) = resolve_workbench_column_widths(1440.0, false, 259.0, true, 432.0);
        assert_eq!((sb, tm, tight), (259.0, 432.0, false));

        // Narrow 980px window with 259 + 432 + 340 = 1031 > 980 trims excess proportionally while
        // keeping sidebar >= 190, terminal >= 260, and center >= 340.
        let (sb, tm, tight) = resolve_workbench_column_widths(980.0, true, 259.0, true, 432.0);
        assert!(tight);
        assert!(sb >= 190.0 && tm >= 260.0);
        assert!((sb + tm + 340.0 - 980.0).abs() < 0.1);

        // Hiding sidebar in 980px window lets terminal hold full 432px and gives center 548px.
        let (_, tm_hidden, tight_hidden) =
            resolve_workbench_column_widths(980.0, false, 259.0, true, 432.0);
        assert!(!tight_hidden);
        assert_eq!(tm_hidden, 432.0);
    }

    #[::core::prelude::v1::test]
    fn next_tab_index_cycles_forward_and_backward() {
        assert_eq!(next_tab_index(0, 0, true), 0);
        assert_eq!(next_tab_index(0, 3, true), 1);
        assert_eq!(next_tab_index(2, 3, true), 0);
        assert_eq!(next_tab_index(0, 3, false), 2);
        assert_eq!(next_tab_index(2, 3, false), 1);
    }

    #[::core::prelude::v1::test]
    fn focus_epoch_guard_respects_subsequent_click_before_deferred_refocus() {
        assert!(should_refocus_editor(5, 5, Some(2), 2, &FocusZone::Editor));
        // User clicked a terminal pane before next frame arrived -> epoch advanced & zone changed.
        assert!(!should_refocus_editor(
            6,
            5,
            Some(2),
            2,
            &FocusZone::Terminal(1)
        ));
        // User clicked another code tab before next frame arrived -> tab id & epoch changed.
        assert!(!should_refocus_editor(6, 5, Some(3), 2, &FocusZone::Editor));
        // User focused address bar or search before next frame arrived -> zone changed.
        assert!(!should_refocus_editor(
            6,
            5,
            Some(2),
            2,
            &FocusZone::AddressBar
        ));
    }

    #[::core::prelude::v1::test]
    fn sync_defers_address_bar_overwrite_while_focused_and_applies_on_blur() {
        // Navigation happens while address bar is focused -> defer instead of overwriting user input.
        assert_eq!(
            plan_address_bar_sync(true, "http://local", "http://localhost:3000/spa"),
            AddressBarSyncAction::DeferUntilBlur
        );
        // Once focus leaves the address bar, pending navigation syncs immediately.
        assert_eq!(
            plan_address_bar_sync(false, "http://local", "http://localhost:3000/spa"),
            AddressBarSyncAction::Apply
        );
        assert_eq!(
            plan_address_bar_sync(false, "http://localhost:3000/", "http://localhost:3000/spa"),
            AddressBarSyncAction::Apply
        );
        // Already in sync -> no-op.
        assert_eq!(
            plan_address_bar_sync(
                false,
                "http://localhost:3000/spa",
                "http://localhost:3000/spa"
            ),
            AddressBarSyncAction::Noop
        );
        assert_eq!(
            plan_address_bar_sync(
                true,
                "http://localhost:3000/spa",
                "http://localhost:3000/spa"
            ),
            AddressBarSyncAction::Noop
        );
    }

    #[::core::prelude::v1::test]
    fn derive_web_tab_title_prefers_document_title_then_host() {
        assert_eq!(
            derive_web_tab_title(Some("Step 2 — SPA"), "http://localhost:3000/spa/view-b"),
            "Step 2 — SPA"
        );
        assert_eq!(
            derive_web_tab_title(None, "http://localhost:3000/page2"),
            "localhost:3000"
        );
    }

    #[::core::prelude::v1::test]
    fn web_zoom_toast_appears_on_change_resets_immediately_and_expires() {
        let mut tracker = super::WebZoomToastTracker::default();
        tracker.init_tab(1);
        assert_eq!(tracker.visible_percent(1, 10), None);

        // Observing same 100% does not show toast.
        assert!(!tracker.on_zoom_observed(1, 100, 10));
        assert_eq!(tracker.visible_percent(1, 10), None);

        // Zooming to 125% shows transient toast until expiry.
        assert!(tracker.on_zoom_observed(1, 125, 10));
        assert_eq!(tracker.visible_percent(1, 10), Some(125));
        assert_eq!(tracker.visible_percent(1, 100), Some(125));
        assert!(!tracker.expire(100));

        // After ~3 seconds it expires automatically.
        let after_expiry = 10 + super::WEB_ZOOM_TOAST_TICKS;
        assert!(tracker.expire(after_expiry));
        assert_eq!(tracker.visible_percent(1, after_expiry), None);

        // Clicking reset clears the toast immediately and restores baseline to 100%.
        assert!(tracker.on_zoom_observed(1, 110, 300));
        assert_eq!(tracker.visible_percent(1, 305), Some(110));
        tracker.on_reset(1);
        assert_eq!(tracker.visible_percent(1, 305), None);
    }

    #[::core::prelude::v1::test]
    fn recent_only_tracks_search_opens() {
        use super::FileOpenSource::{Direct, Search};
        let mut hist = super::RecentHistory::default();
        hist.on_file_opened("README.md", Direct);
        hist.on_file_opened("src/a.rs", Search(None));
        hist.on_file_opened("src/b.rs", Search(Some(12)));
        hist.on_file_opened("src/a.rs", Direct);
        assert_eq!(hist.files, ["src/b.rs", "src/a.rs"]);
    }

    #[::core::prelude::v1::test]
    fn recent_rename_updates_only_existing_paths_in_place() {
        let mut hist = super::RecentHistory::default();
        hist.record_file("lib/a.go");
        hist.record_file("src/a.txt");
        hist.record_file("src-old/a.txt");
        hist.record_file("src/sub/b.rs");
        hist.rename_path("src/a.txt", "src/a.go");
        hist.rename_path("src", "lib");
        hist.rename_path("other.txt", "other.go");
        assert_eq!(hist.files, ["lib/sub/b.rs", "src-old/a.txt", "lib/a.go"]);
    }

    #[::core::prelude::v1::test]
    fn recent_delete_removes_descendants_but_preserves_siblings_and_web() {
        let mut hist = super::RecentHistory::default();
        hist.record_file("src/sub/a.rs");
        hist.record_file("src/b.rs");
        hist.record_file("src-old/c.rs");
        hist.record_web("https://docs.rs/".into(), None);
        assert!(hist.remove_file("src"));
        assert_eq!(hist.files, ["src-old/c.rs"]);
        assert_eq!(hist.webs.len(), 1);
    }

    #[::core::prelude::v1::test]
    fn recent_history_separates_files_and_web_and_removes_individual_entries() {
        let mut hist = super::RecentHistory::default();
        hist.record_file("src/a.rs");
        hist.record_file("src/b.rs");
        hist.record_file("src/a.rs");
        assert_eq!(hist.files, vec!["src/a.rs", "src/b.rs"]);

        hist.record_web("https://docs.rs/gpui".into(), None);
        hist.record_web("http://localhost:3000/".into(), None);
        assert_eq!(hist.webs.len(), 2);
        assert_eq!(hist.webs[0].url, "http://localhost:3000/");
        assert_eq!(
            hist.web_display_labels(),
            vec!["localhost:3000", "docs.rs/gpui"]
        );

        assert!(hist.remove_file("src/a.rs"));
        assert_eq!(hist.files, vec!["src/b.rs"]);
        assert!(!hist.remove_file("src/missing.rs"));

        assert!(hist.remove_web("http://localhost:3000/"));
        assert_eq!(hist.webs.len(), 1);
        assert_eq!(hist.webs[0].url, "https://docs.rs/gpui");
    }

    #[::core::prelude::v1::test]
    fn recent_web_disambiguates_same_site_pages_by_title_or_host_and_path() {
        let mut hist = super::RecentHistory::default();
        hist.record_web("https://github.com/tokove/ove".into(), None);
        hist.record_web("https://github.com/microsoft/vscode".into(), None);

        // Two pages on the same host remain distinct entries keyed by full URL.
        assert_eq!(hist.webs.len(), 2);
        // Without titles, host + path distinguishes them.
        assert_eq!(
            hist.web_display_labels(),
            vec!["github.com/microsoft/vscode", "github.com/tokove/ove"]
        );

        // Unique titles take precedence once WebView reports document_title.
        hist.update_web_title(
            "https://github.com/tokove/ove",
            Some("tokove/ove: Desktop code editor"),
        );
        hist.update_web_title(
            "https://github.com/microsoft/vscode",
            Some("microsoft/vscode: Visual Studio Code"),
        );
        assert_eq!(
            hist.web_display_labels(),
            vec![
                "microsoft/vscode: Visual Studio Code",
                "tokove/ove: Desktop code editor",
            ]
        );

        // Re-opening an already-titled entry with `None` preserves its stored title.
        hist.record_web("https://github.com/tokove/ove".into(), None);
        assert_eq!(
            hist.web_display_labels(),
            vec![
                "tokove/ove: Desktop code editor",
                "microsoft/vscode: Visual Studio Code",
            ]
        );

        // When two entries share the exact same title, both fall back to host + path.
        hist.update_web_title("https://github.com/tokove/ove", Some("GitHub"));
        hist.update_web_title("https://github.com/microsoft/vscode", Some("GitHub"));
        assert_eq!(
            hist.web_display_labels(),
            vec!["github.com/tokove/ove", "github.com/microsoft/vscode"]
        );

        // Removing one colliding entry lets the remaining entry display its title again,
        // and subsequent same-URL title ticks never resurrect a deleted entry.
        assert!(hist.remove_web("https://github.com/microsoft/vscode"));
        assert_eq!(hist.web_display_labels(), vec!["GitHub"]);
        hist.update_web_title("https://github.com/microsoft/vscode", Some("GitHub"));
        assert_eq!(hist.webs.len(), 1);

        // Two pages with identical titles whose paths differ only by a trailing slash (`/api` vs
        // `/api/`) MUST remain visually distinct in Recent.
        let mut slash_hist = super::RecentHistory::default();
        slash_hist.record_web("https://docs.local/api".into(), Some("API Docs".into()));
        slash_hist.record_web("https://docs.local/api/".into(), Some("API Docs".into()));
        assert_eq!(
            slash_hist.web_display_labels(),
            vec!["docs.local/api/", "docs.local/api"]
        );

        // When only `/api/` remains (no collision) and no title is present, display stays compact.
        assert!(slash_hist.remove_web("https://docs.local/api"));
        let mut single_slash = super::RecentHistory::default();
        single_slash.record_web("https://docs.local/api/".into(), None);
        assert_eq!(single_slash.web_display_labels(), vec!["docs.local/api"]);

        // Two pages differing only by scheme (`http://` vs `https://`) escalate to full URL.
        let mut scheme_hist = super::RecentHistory::default();
        scheme_hist.record_web("http://docs.local/api".into(), Some("API Docs".into()));
        scheme_hist.record_web("https://docs.local/api".into(), Some("API Docs".into()));
        assert_eq!(
            scheme_hist.web_display_labels(),
            vec!["https://docs.local/api", "http://docs.local/api"]
        );
    }

    #[::core::prelude::v1::test]
    fn recent_web_search_entries_display_only_query_without_google_branding() {
        // Acceptance case: ordinary search, page 2, and `as_epq=ownership` search MUST remain
        // 3 distinct Recent entries keyed strictly by their full URLs, merging only on exact match.
        let mut hist = super::RecentHistory::default();
        let plain_url = "https://www.google.com/search?q=rust".to_string();
        let page2_url = "https://www.google.com/search?q=rust&start=10".to_string();
        let phrase_url = "https://www.google.com/search?q=rust&as_epq=ownership".to_string();

        hist.record_web(plain_url.clone(), Some("rust - Google Search".into()));
        assert_eq!(hist.web_display_labels(), vec!["rust"]);
        assert_eq!(hist.webs[0].url, plain_url);

        // Subsequent document title updates never leak "Google" into Recent.
        hist.update_web_title(&plain_url, Some("rust - Google Search"));
        assert_eq!(hist.web_display_labels(), vec!["rust"]);

        hist.record_web(page2_url.clone(), Some("rust - Google Search".into()));
        hist.record_web(phrase_url.clone(), Some("rust - Google Search".into()));

        assert_eq!(hist.webs.len(), 3);
        assert_eq!(hist.webs[0].url, phrase_url);
        assert_eq!(hist.webs[1].url, page2_url);
        assert_eq!(hist.webs[2].url, plain_url);
        assert_eq!(
            hist.web_display_labels(),
            vec!["rust (as_epq=ownership)", "rust (page 2)", "rust"]
        );

        // Only identical full URLs merge (promoting to the top without creating duplicates).
        hist.record_web(page2_url.clone(), None);
        assert_eq!(hist.webs.len(), 3);
        assert_eq!(hist.webs[0].url, page2_url);

        // Local/internal domains like `http://google.local/search?q=project-index` must NEVER
        // be rewritten to Google Search or stripped of their original URL.
        let local_url = "http://google.local/search?q=project-index".to_string();
        hist.record_web(local_url.clone(), None);
        assert_eq!(hist.webs[0].url, local_url);
        assert_eq!(hist.webs[0].search_query, None);
        assert_eq!(
            hist.web_display_labels()[0],
            "google.local/search?q=project-index"
        );
    }

    #[::core::prelude::v1::test]
    fn visible_tree_rows_virtualizes_40k_entries_and_skips_collapsed_subtrees() {
        use ove_core::FileEntry;

        let mut tree = Vec::with_capacity(40_010);
        tree.push(FileEntry {
            relative_path: "src".into(),
            name: "src".into(),
            depth: 0,
            is_dir: true,
            extension: None,
        });
        tree.push(FileEntry {
            relative_path: "src/main.rs".into(),
            name: "main.rs".into(),
            depth: 1,
            is_dir: false,
            extension: Some("rs".into()),
        });
        tree.push(FileEntry {
            relative_path: "src/nested".into(),
            name: "nested".into(),
            depth: 1,
            is_dir: true,
            extension: None,
        });
        tree.push(FileEntry {
            relative_path: "src/nested/deep.rs".into(),
            name: "deep.rs".into(),
            depth: 2,
            is_dir: false,
            extension: Some("rs".into()),
        });
        tree.push(FileEntry {
            relative_path: "src_other".into(),
            name: "src_other".into(),
            depth: 0,
            is_dir: true,
            extension: None,
        });
        for i in 0..40_000 {
            let name = format!("file_{i:05}.rs");
            tree.push(FileEntry {
                relative_path: format!("src_other/{name}"),
                name,
                depth: 1,
                is_dir: false,
                extension: Some("rs".into()),
            });
        }

        // 1. Collapsing `src` must hide `src/*` without hiding `src_other/*`.
        let collapsed = HashSet::from(["src".to_string()]);
        let rows = super::build_visible_tree_rows(&tree, false, &collapsed, true, None, false);
        assert_eq!(rows.len(), 1 + 1 + 1 + 40_000);
        assert_eq!(rows[0], super::VisibleTreeRow::Root);
        assert_eq!(rows[1], super::VisibleTreeRow::Entry { tree_idx: 0 }); // src
        assert_eq!(rows[2], super::VisibleTreeRow::Entry { tree_idx: 4 }); // src_other

        // 2. Creating a new file under `src` with an error inserts InlineInput + InlineError indented +1.
        let action = super::FileTreeAction::NewFile {
            parent_dir: Some("src".into()),
        };
        let rows_with_input = super::build_visible_tree_rows(
            &tree,
            false,
            &HashSet::new(),
            true,
            Some(&action),
            true,
        );
        assert_eq!(
            rows_with_input[2],
            super::VisibleTreeRow::InlineInput {
                depth: 2,
                is_dir: false,
            }
        );
        assert_eq!(
            rows_with_input[3],
            super::VisibleTreeRow::InlineError { depth: 2 }
        );

        // 3. Collapsing root hides all 40,000+ entries immediately.
        let root_closed =
            super::build_visible_tree_rows(&tree, true, &HashSet::new(), true, None, false);
        assert_eq!(root_closed, vec![super::VisibleTreeRow::Root]);
    }

    #[::core::prelude::v1::test]
    fn path_scoped_disk_sync_only_reads_changed_open_tabs_and_coalesces_batches() {
        let make_code_tab = |id: u64, rel: &str| Tab {
            id,
            title: rel.to_string(),
            kind: TabKind::Code(CodeTab {
                path: PathBuf::from(format!("/repo/{rel}")),
                relative_path: rel.to_string(),
                language: "rust".to_string(),
                eol: LineEnding::Lf,
                dirty: false,
                disk_conflict: false,
                disk_snapshot: String::new(),
            }),
        };
        let tabs = vec![
            make_code_tab(1, "src/main.rs"),
            make_code_tab(2, "src/lib.rs"),
            make_code_tab(3, "README.md"),
        ];

        // Unrelated file change produces 0 disk read targets.
        let unrelated = HashSet::from(["target/tmp.log".to_string(), "src/other.rs".to_string()]);
        assert!(super::filter_open_code_tabs_for_changed_paths(&tabs, Some(&unrelated)).is_empty());

        // Case-insensitive matching (Windows watcher casing variance) selects matching open tab.
        let changed = HashSet::from(["SRC/LIB.RS".to_string(), "unopened.rs".to_string()]);
        let targets =
            super::filter_open_code_tabs_for_changed_paths_with_case(&tabs, Some(&changed), true);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, "src/lib.rs");

        // Case-sensitive filesystems (Linux/WSL) keep Foo.rs and foo.rs completely distinct.
        let case_tabs = vec![make_code_tab(10, "Foo.rs"), make_code_tab(11, "foo.rs")];
        let only_upper = HashSet::from(["Foo.rs".to_string()]);
        let upper_targets = super::filter_open_code_tabs_for_changed_paths_with_case(
            &case_tabs,
            Some(&only_upper),
            false,
        );
        assert_eq!(upper_targets.len(), 1);
        assert_eq!(upper_targets[0].0, "Foo.rs");

        let both_cases = HashSet::from(["Foo.rs".to_string(), "foo.rs".to_string()]);
        let both_targets = super::filter_open_code_tabs_for_changed_paths_with_case(
            &case_tabs,
            Some(&both_cases),
            false,
        );
        assert_eq!(both_targets.len(), 2);

        // BgDiskSyncState preserves both Foo.rs and foo.rs without overwriting either key,
        // and invalidating foo.rs does not drop Foo.rs.
        let mut case_sync = super::BgDiskSyncState::default();
        let (cg1, cep1, mut cbatch) = case_sync
            .queue_targets(1, both_targets)
            .expect("spawns worker for both case-distinct paths");
        cbatch.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(cbatch.len(), 2);
        assert_eq!(cbatch[0].0, "Foo.rs");
        assert_eq!(cbatch[1].0, "foo.rs");
        case_sync.invalidate_path("foo.rs");
        assert!(
            case_sync
                .finish_batch(
                    cg1,
                    cep1,
                    vec![
                        super::BgDiskSyncItem {
                            relative_path: "Foo.rs".into(),
                            content: "upper_v2".into(),
                            eol: LineEnding::Lf,
                        },
                        super::BgDiskSyncItem {
                            relative_path: "foo.rs".into(),
                            content: "lower_stale".into(),
                            eol: LineEnding::Lf,
                        },
                    ],
                )
                .is_none()
        );
        let case_done = case_sync.take_completed(1);
        assert_eq!(case_done.len(), 1);
        assert_eq!(case_done[0].relative_path, "Foo.rs");
        assert_eq!(case_done[0].content, "upper_v2");

        // None checks all open code tabs (e.g. branch switch).
        let all = super::filter_open_code_tabs_for_changed_paths(&tabs, None);
        assert_eq!(all.len(), 3);

        // BgDiskSyncState coalesces overlapping batches into one worker and filters stale generations.
        let mut sync = super::BgDiskSyncState::default();
        let (gen1, ep1, _) = sync
            .queue_targets(
                1,
                vec![("src/a.rs".into(), PathBuf::from("/repo/src/a.rs"))],
            )
            .expect("spawns worker");
        assert_eq!(gen1, 1);
        assert!(
            sync.queue_targets(
                1,
                vec![("src/b.rs".into(), PathBuf::from("/repo/src/b.rs"))]
            )
            .is_none(),
            "while in-flight, new targets coalesce into trailing batch"
        );
        let (gen2, ep2, trailing_batch) = sync
            .finish_batch(
                gen1,
                ep1,
                vec![super::BgDiskSyncItem {
                    relative_path: "src/a.rs".into(),
                    content: "v2".into(),
                    eol: LineEnding::Lf,
                }],
            )
            .expect("returns coalesced trailing batch");
        assert_eq!(trailing_batch.len(), 1);
        assert_eq!(trailing_batch[0].0, "src/b.rs");
        assert!(
            sync.finish_batch(
                gen2,
                ep2,
                vec![super::BgDiskSyncItem {
                    relative_path: "src/b.rs".into(),
                    content: "v3".into(),
                    eol: LineEnding::Lf,
                }],
            )
            .is_none()
        );
        let mut done = sync.take_completed(1);
        done.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        assert_eq!(done.len(), 2);
        assert_eq!(done[0].relative_path, "src/a.rs");
        assert_eq!(done[1].relative_path, "src/b.rs");
    }

    #[::core::prelude::v1::test]
    fn stale_bg_disk_read_never_overwrites_freshly_saved_tab() {
        let mut sync = super::BgDiskSyncState::default();

        // Interleaving 1: background worker starts and reads old V1, then user saves V2,
        // then worker finishes and tries to publish V1.
        let (gen1, ep1, _) = sync
            .queue_targets(
                1,
                vec![("src/a.rs".into(), PathBuf::from("/repo/src/a.rs"))],
            )
            .expect("spawns worker");
        sync.invalidate_path("src/a.rs"); // User saves V2 (matches CodeTab::relative_path)
        assert!(
            sync.finish_batch(
                gen1,
                ep1,
                vec![super::BgDiskSyncItem {
                    relative_path: "src/a.rs".into(),
                    content: "old_v1".into(),
                    eol: LineEnding::Lf,
                }],
            )
            .is_none()
        );
        assert!(
            sync.take_completed(1).is_empty(),
            "stale V1 read started before local save must be dropped"
        );

        // Interleaving 2: background worker finishes publishing V2_old before UI tick drains,
        // then user saves V3 before take_completed runs.
        let (gen2, ep2, _) = sync
            .queue_targets(
                1,
                vec![("src/a.rs".into(), PathBuf::from("/repo/src/a.rs"))],
            )
            .expect("spawns worker");
        assert!(
            sync.finish_batch(
                gen2,
                ep2,
                vec![super::BgDiskSyncItem {
                    relative_path: "src/a.rs".into(),
                    content: "v2_old".into(),
                    eol: LineEnding::Lf,
                }],
            )
            .is_none()
        );
        sync.invalidate_path("src/a.rs");
        assert!(
            sync.take_completed(1).is_empty(),
            "unconsumed stale result must be purged on local save"
        );

        // Subsequent external change V4 queued AFTER the save gets a newer epoch and IS delivered.
        let (gen3, ep3, _) = sync
            .queue_targets(
                1,
                vec![("src/a.rs".into(), PathBuf::from("/repo/src/a.rs"))],
            )
            .expect("spawns worker");
        assert!(
            sync.finish_batch(
                gen3,
                ep3,
                vec![super::BgDiskSyncItem {
                    relative_path: "src/a.rs".into(),
                    content: "external_v4".into(),
                    eol: LineEnding::Lf,
                }],
            )
            .is_none()
        );
        let delivered = sync.take_completed(1);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].content, "external_v4");
    }

    #[::core::prelude::v1::test]
    fn reconcile_editor_dirty_clears_on_undo_action_and_unattributed_revert_to_savepoint() {
        let disk = "fn main() {}\r\n";
        let buf_clean = "fn main() {}\n";
        let mut tracker = super::EditSavepointTracker::clean(buf_clean.len(), disk.len());

        // 1. Normal edit increases length: stays dirty without scanning text.
        let edited = "fn main() { x }\n";
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            None,
            edited.len(),
            [edited].into_iter(),
            disk,
            LineEnding::Crlf,
        ));

        // 2. Captured Undo action back to saved content clears dirty.
        assert!(!super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Undo),
            buf_clean.len(),
            [buf_clean].into_iter(),
            disk,
            LineEnding::Crlf,
        ));

        // 3. Even if Undo arrives without a captured history op (e.g. Backspace or uncaptured shortcut),
        // returning to saved content still clears dirty and snaps the savepoint.
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            None,
            edited.len(),
            [edited].into_iter(),
            disk,
            LineEnding::Crlf,
        ));
        assert!(!super::reconcile_editor_dirty_after_change(
            &mut tracker,
            None,
            buf_clean.len(),
            [buf_clean].into_iter(),
            disk,
            LineEnding::Crlf,
        ));

        // 4. Same-length edit that differs from disk stays dirty (even if a stale Undo op existed).
        let same_len_diff = "fn mAin() {}\n";
        assert_eq!(same_len_diff.len(), buf_clean.len());
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Undo),
            same_len_diff.len(),
            [same_len_diff].into_iter(),
            disk,
            LineEnding::Crlf,
        ));

        // 5. Save "AB", undo back to "", then re-type "A" -> "AB": must clear dirty on "AB".
        let mut ab_tracker = super::EditSavepointTracker::clean(0, 0);
        assert!(super::reconcile_editor_dirty_after_change(
            &mut ab_tracker,
            None,
            2,
            ["AB"].into_iter(),
            "",
            LineEnding::Lf,
        ));
        ab_tracker.mark_saved(2, 2);
        assert!(!ab_tracker.is_dirty());
        assert!(super::reconcile_editor_dirty_after_change(
            &mut ab_tracker,
            Some(super::EditorHistoryOp::Undo),
            0,
            [""].into_iter(),
            "AB",
            LineEnding::Lf,
        ));
        assert!(super::reconcile_editor_dirty_after_change(
            &mut ab_tracker,
            None,
            1,
            ["A"].into_iter(),
            "AB",
            LineEnding::Lf,
        ));
        assert_eq!(ab_tracker.saved_revision(), None);
        assert!(!super::reconcile_editor_dirty_after_change(
            &mut ab_tracker,
            None,
            2,
            ["AB"].into_iter(),
            "AB",
            LineEnding::Lf,
        ));
        assert!(!ab_tracker.is_dirty());
    }

    #[::core::prelude::v1::test]
    fn files_mode_searches_domain_like_filenames_without_opening_web() {
        assert_eq!(
            super::files_mode_search_intent("   "),
            super::SearchIntent::Empty
        );
        assert_eq!(
            super::files_mode_search_intent("release.dev"),
            super::SearchIntent::FindFiles {
                query: "release.dev".to_string()
            }
        );
        assert_eq!(
            super::files_mode_search_intent("https://example.com"),
            super::SearchIntent::FindFiles {
                query: "https://example.com".to_string()
            }
        );

        let paths = vec![
            "config/release.dev".to_string(),
            "crates/ove-app/src/main.rs".to_string(),
        ];
        let index = ove_core::FileSearchIndex::build(&paths);
        let hits = index.search(&paths, "release.dev", 50);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "config/release.dev");
    }

    #[::core::prelude::v1::test]
    fn blank_create_input_dismisses_on_outside_click_only_when_empty_or_whitespace() {
        let new_file = super::FileTreeAction::NewFile {
            parent_dir: Some("src".into()),
        };
        let new_folder = super::FileTreeAction::NewFolder { parent_dir: None };
        let rename = super::FileTreeAction::Rename {
            target: "src/main.rs".into(),
        };

        assert!(super::should_dismiss_file_action_on_outside_click(
            Some(&new_file),
            ""
        ));
        assert!(super::should_dismiss_file_action_on_outside_click(
            Some(&new_file),
            "   \t  "
        ));
        assert!(super::should_dismiss_file_action_on_outside_click(
            Some(&new_folder),
            "  "
        ));
        assert!(!super::should_dismiss_file_action_on_outside_click(
            Some(&new_file),
            "mod.rs"
        ));
        assert!(!super::should_dismiss_file_action_on_outside_click(
            Some(&rename),
            ""
        ));
        assert!(!super::should_dismiss_file_action_on_outside_click(
            None, ""
        ));
    }

    #[::core::prelude::v1::test]
    fn auto_save_scheduler_debounces_1s_idle_and_format_guard_drops_stale_results() {
        let mut sched = super::AutoSaveScheduler::default();

        // Typing at tick 10 schedules auto-save at 10 + 63 = 73 (~1.0 s).
        sched.schedule(1, 10);
        assert!(sched.take_due(50).is_empty());

        // Continued typing at tick 50 resets the ~1s idle deadline to 113.
        sched.schedule(1, 50);
        assert!(sched.take_due(73).is_empty());
        assert!(sched.take_due(112).is_empty());
        assert_eq!(sched.take_due(113), vec![1]);
        assert!(sched.take_due(200).is_empty());

        // Cancelling (e.g. undo back to savepoint or manual Ctrl+S) prevents firing.
        sched.schedule(2, 200);
        sched.cancel(2);
        assert!(sched.take_due(300).is_empty());

        // Transient file-lock retry schedules stepped backoff (16, 32, 63, ..., 125 ticks)
        // and preserves retry_count across take_due until cancelled, re-edited, or exhausted.
        assert!(sched.schedule_retry(3, 500));
        assert_eq!(sched.retry_count(3), 1);
        assert!(sched.take_due(515).is_empty());
        assert_eq!(sched.take_due(516), vec![3]);
        assert_eq!(sched.retry_count(3), 1);

        assert!(sched.schedule_retry(3, 516));
        assert_eq!(sched.retry_count(3), 2);
        assert!(sched.take_due(547).is_empty());
        assert_eq!(sched.take_due(548), vec![3]);

        // Cancel clears retry count so future edits start fresh.
        sched.cancel(3);
        assert_eq!(sched.retry_count(3), 0);

        // Exhausting AUTO_SAVE_MAX_LOCK_RETRIES stops retrying and resets state.
        let mut tick = 1_000;
        for attempt in 1..=super::AUTO_SAVE_MAX_LOCK_RETRIES {
            assert!(sched.schedule_retry(4, tick));
            assert_eq!(sched.retry_count(4), attempt);
            tick += 200;
            assert_eq!(sched.take_due(tick), vec![4]);
        }
        assert!(!sched.schedule_retry(4, tick));
        assert_eq!(sched.retry_count(4), 0);
        assert!(sched.take_due(tick + 500).is_empty());

        // Ctrl+S takeover + cached formatted-save retry lifecycle:
        // 1) Auto-save is already retrying on a locked file.
        let path_a = PathBuf::from("/repo/src/lib.rs");
        let path_renamed = PathBuf::from("/repo/src/renamed.rs");
        assert!(sched.schedule_retry(5, 2_000));
        assert!(sched.schedule_retry(5, 2_016));
        assert_eq!(sched.retry_count(5), 2);

        // 2) Ctrl+S takes over: cancels queued timer while PRESERVING retry_count progress,
        //    then caches formatted text for (edit_version, target_path) on continued lock.
        sched.take_over_for_manual_save(5);
        assert_eq!(
            sched.retry_count(5),
            2,
            "Ctrl+S takeover must preserve lock retry progress"
        );
        assert!(!sched.has_scheduled_save(5));
        assert!(sched.take_due(3_000).is_empty());

        let formatted = super::PendingFormattedSave {
            edit_version: 7,
            target_path: path_a.clone(),
            candidate_raw: "fn main() {}\n".to_string(),
            formatted_by: Some("rustfmt"),
            skipped_formatter: None,
        };
        assert!(sched.schedule_retry_with_formatted(5, 2_050, formatted.clone()));
        assert_eq!(
            sched.retry_count(5),
            3,
            "retry after Ctrl+S takeover continues from prior attempt count"
        );
        // Attempt 3 uses 63-tick (~1s) backoff: 2050 + 63 = 2113.
        assert!(sched.take_due(2_112).is_empty());
        assert_eq!(sched.take_due(2_113), vec![5]);
        // Retry reuses the cached formatted save when BOTH edit_version and target_path match.
        assert_eq!(
            sched.take_valid_pending_formatted(5, 7, &path_a),
            Some(formatted.clone())
        );

        // 3) If still locked on retry, re-storing caches it; if the user edits meanwhile
        //    (`schedule`), the old formatted result is discarded and fresh auto-save is queued.
        assert!(sched.schedule_retry_with_formatted(5, 2_113, formatted.clone()));
        sched.schedule(5, 2_120);
        assert_eq!(sched.retry_count(5), 0);
        assert_eq!(sched.take_valid_pending_formatted(5, 7, &path_a), None);
        assert_eq!(sched.take_valid_pending_formatted(5, 8, &path_a), None);
        assert!(sched.take_due(2_182).is_empty());
        assert_eq!(sched.take_due(2_183), vec![5]);

        // 4) Pending formatted save marks the tab as having unsaved work for close guards
        //    even when `code.dirty` is false, is invalidated on edit OR target_path rename,
        //    and is PRESERVED on `stop_retrying` / retry exhaustion (cleared only on `cancel`).
        assert!(sched.schedule_retry_with_formatted(6, 2_200, formatted.clone()));
        assert!(sched.has_pending_formatted_save(6, 7, &path_a));
        assert!(!sched.has_pending_formatted_save(6, 8, &path_a));
        assert!(
            !sched.has_pending_formatted_save(6, 7, &path_renamed),
            "renaming target path must invalidate cached formatted result"
        );
        assert_eq!(
            sched.take_valid_pending_formatted(6, 7, &path_renamed),
            None
        );
        assert!(!sched.has_pending_formatted_save(6, 7, &path_a));

        // Stopping retries (e.g. DiskConflict or write failure) preserves pending_formatted.
        sched.stop_retrying_with_formatted(6, formatted.clone());
        assert!(!sched.has_scheduled_save(6));
        assert_eq!(sched.retry_count(6), 0);
        assert!(
            sched.has_pending_formatted_save(6, 7, &path_a),
            "disk conflict / failure must preserve pending formatted result"
        );

        // Exhausting lock retries stops retrying while STILL preserving pending_formatted.
        let mut ex_tick = 4_000;
        for _ in 1..=super::AUTO_SAVE_MAX_LOCK_RETRIES {
            assert!(sched.schedule_retry_with_formatted(7, ex_tick, formatted.clone()));
            ex_tick += 200;
            assert_eq!(sched.take_due(ex_tick), vec![7]);
        }
        assert!(!sched.schedule_retry_with_formatted(7, ex_tick, formatted.clone()));
        assert_eq!(sched.retry_count(7), 0);
        assert!(!sched.has_scheduled_save(7));
        assert!(
            sched.has_pending_formatted_save(7, 7, &path_a),
            "retry exhaustion must preserve pending formatted result"
        );
        sched.cancel(7);
        assert!(!sched.has_pending_formatted_save(7, 7, &path_a));

        // Explicit cancel (e.g. Saved or Discard & Close) clears everything.
        assert!(sched.schedule_retry_with_formatted(6, 2_210, formatted));
        assert!(sched.has_pending_formatted_save(6, 7, &path_a));
        sched.cancel(6);
        assert!(!sched.has_pending_formatted_save(6, 7, &path_a));
        assert_eq!(sched.take_valid_pending_formatted(6, 7, &path_a), None);
        assert!(sched.take_due(3_000).is_empty());

        // Format result guard accepts matching workspace/edit/seq/path and rejects stale ones.
        assert!(super::should_apply_bg_format_result(
            1,
            1,
            5,
            5,
            10,
            Some(10),
            &path_a,
            &path_a
        ));
        assert!(
            !super::should_apply_bg_format_result(1, 2, 5, 5, 10, Some(10), &path_a, &path_a),
            "stale workspace generation"
        );
        assert!(
            !super::should_apply_bg_format_result(1, 1, 5, 6, 10, Some(10), &path_a, &path_a),
            "user typed after Ctrl+S"
        );
        assert!(
            !super::should_apply_bg_format_result(1, 1, 5, 5, 10, Some(11), &path_a, &path_a),
            "superseded by newer Ctrl+S"
        );
        assert!(
            !super::should_apply_bg_format_result(1, 1, 5, 5, 10, None, &path_a, &path_a),
            "invalidated by Discard & Close or edit"
        );
        assert!(
            !super::should_apply_bg_format_result(1, 1, 5, 5, 10, Some(10), &path_a, &path_renamed),
            "file renamed while formatter was running"
        );

        // Cursor clamping stays safely within shortened formatted text.
        let pos = super::Position {
            line: 5,
            character: 20,
        };
        let clamped = super::clamp_cursor_position(pos, "fn main() {}\n");
        assert_eq!(clamped.line, 1);
        assert_eq!(clamped.character, 0);

        let mid = super::clamp_cursor_position(
            super::Position {
                line: 0,
                character: 50,
            },
            "fn main() {}\nlet x = 1;",
        );
        assert_eq!(mid.line, 0);
        assert_eq!(mid.character, 12);
    }

    #[::core::prelude::v1::test]
    fn minimal_utf16_format_edit_handles_unicode_and_preserves_savepoint_undo_history() {
        // Identical text yields no edit.
        assert_eq!(super::compute_minimal_utf16_edit("abc", "abc"), None);

        // Minimal middle replacement across ASCII and 4-byte emoji surrogate pairs (2 UTF-16 units).
        assert_eq!(
            super::compute_minimal_utf16_edit("😀a!", "😀bc!"),
            Some((2..3, "bc"))
        );
        assert_eq!(
            super::compute_minimal_utf16_edit("中文ab结束", "中文XYZ结束"),
            Some((2..4, "XYZ"))
        );

        // Applying an edit on top of a formatted save preserves prior undo steps cleanly.
        let orig = "fn main() {}\n";
        let user_edited = "fn main(){let x=1;}\n";
        let formatted = "fn main() {\n    let x = 1;\n}\n";
        let mut tracker = super::EditSavepointTracker::clean(orig.len(), orig.len());
        assert!(tracker.record_edit()); // user edit -> rev 1
        tracker.mark_saved(user_edited.len(), user_edited.len()); // auto-save at rev 1
        assert!(tracker.record_edit()); // Ctrl+S format edit -> rev 2
        tracker.mark_saved(formatted.len(), formatted.len()); // savepoint at rev 2
        assert!(!tracker.is_dirty());

        // Undo 1: reverts formatting back to user_edited (dirty vs formatted disk).
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Undo),
            user_edited.len(),
            [user_edited].into_iter(),
            formatted,
            LineEnding::Lf,
        ));
        // Undo 2: reverts user_edited back to orig (prior history still intact!).
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Undo),
            orig.len(),
            [orig].into_iter(),
            formatted,
            LineEnding::Lf,
        ));
        // Redo 1 + Redo 2: restores formatted text and clears dirty.
        assert!(super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Redo),
            user_edited.len(),
            [user_edited].into_iter(),
            formatted,
            LineEnding::Lf,
        ));
        assert!(!super::reconcile_editor_dirty_after_change(
            &mut tracker,
            Some(super::EditorHistoryOp::Redo),
            formatted.len(),
            [formatted].into_iter(),
            formatted,
            LineEnding::Lf,
        ));
    }

    #[::core::prelude::v1::test]
    fn closing_unrelated_tab_preserves_pending_quit() {
        use super::{CloseIntentTracker, PostSaveCloseAction, SaveAttemptResult};

        let mut intents = CloseIntentTracker::default();
        intents.begin_save_all_and_quit(&[(1, SaveAttemptResult::WaitingRetry)], true);

        intents.on_tab_closed(2);

        assert_eq!(intents.waiting_quit_count(), 1);
        assert_eq!(
            intents.on_tab_save_attempt(1, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::QuitWindow
        );
    }

    #[::core::prelude::v1::test]
    fn closing_tab_in_pending_quit_aborts_quit() {
        use super::{CloseIntentTracker, PostSaveCloseAction, SaveAttemptResult};

        let mut intents = CloseIntentTracker::default();
        intents.begin_save_all_and_quit(&[(1, SaveAttemptResult::WaitingRetry)], true);

        intents.on_tab_closed(1);

        assert_eq!(intents.waiting_quit_count(), 0);
        assert_eq!(
            intents.on_tab_save_attempt(1, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );
    }

    #[::core::prelude::v1::test]
    fn close_prompt_keyboard_navigation_cycles_in_both_directions() {
        use super::CloseChoice::{Cancel, Discard, Save};
        assert!(Cancel.next(false) == Save);
        assert!(Cancel.next(true) == Discard);
        assert!(Save.next(false) == Discard);
        assert!(Discard.next(true) == Save);
        for choice in [Cancel, Discard, Save] {
            assert!(choice.next(false).next(true) == choice);
        }
    }

    #[::core::prelude::v1::test]
    fn close_prompts_only_for_failed_closes_and_keeps_each_failure_separate() {
        use super::{CloseIntentTracker, PostSaveCloseAction, SaveAttemptResult::*};

        let mut intents = CloseIntentTracker::default();
        intents.on_tab_save_attempt(7, Failed, true); // unrelated background autosave
        intents.apply_single_tab_save_and_close(1, WaitingRetry);
        intents.apply_single_tab_save_and_close(2, WaitingRetry);
        assert_eq!(intents.close_prompt(), None);
        intents.on_tab_save_attempt(1, Failed, true);
        intents.on_tab_save_attempt(2, DiskConflict, true);
        assert_eq!(intents.close_prompt(), Some(1));
        intents.cancel_tab_close(1);
        assert_eq!(intents.close_prompt(), Some(2));
        intents.on_tab_closed(2);
        assert_eq!(intents.close_prompt(), None);

        intents.apply_single_tab_save_and_close(3, Failed);
        assert_eq!(intents.close_prompt(), Some(3));
        intents.apply_single_tab_save_and_close(3, WaitingRetry);
        assert_eq!(intents.close_prompt(), None);
        assert_eq!(
            intents.on_tab_save_attempt(3, Saved, false),
            PostSaveCloseAction::CloseTab(3)
        );

        intents.apply_single_tab_save_and_close(4, DiskConflict);
        intents.cancel_for_tab(4); // buffer changed while the close was pending
        assert_eq!(intents.close_prompt(), None);
        assert_eq!(
            intents.on_tab_save_attempt(4, Saved, false),
            PostSaveCloseAction::None
        );
    }

    #[::core::prelude::v1::test]
    fn save_and_close_intent_tracker_covers_lock_retry_conflict_cancel_edit_and_quit_failure() {
        use super::{CloseIntentTracker, PostSaveCloseAction, SaveAttemptResult};

        let mut intents = CloseIntentTracker::default();

        // Direct success on Save & Close immediately closes the tab.
        assert_eq!(
            intents.apply_single_tab_save_and_close(1, SaveAttemptResult::Saved),
            PostSaveCloseAction::CloseTab(1)
        );
        assert!(!intents.is_waiting_to_close_tab(1));

        // Scenario 1: File locked -> Save & Close stays open in WaitingRetry -> unlock Saved auto-closes.
        assert_eq!(
            intents.apply_single_tab_save_and_close(2, SaveAttemptResult::WaitingRetry),
            PostSaveCloseAction::None
        );
        assert!(intents.is_waiting_to_close_tab(2));
        assert!(intents.tracks_tab(2));
        assert_eq!(intents.waiting_close_tab(Some(2)), Some(2));
        assert_eq!(
            intents.on_tab_save_attempt(2, SaveAttemptResult::WaitingRetry, true),
            PostSaveCloseAction::None
        );
        assert!(intents.is_waiting_to_close_tab(2));
        assert_eq!(
            intents.on_tab_save_attempt(2, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::CloseTab(2)
        );
        assert!(!intents.is_waiting_to_close_tab(2));
        assert!(!intents.has_any_waiting());

        // Scenario 2a: Immediate DiskConflict on Save & Close keeps tab open and never registers auto-close.
        assert_eq!(
            intents.apply_single_tab_save_and_close(3, SaveAttemptResult::DiskConflict),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_close_tab(3));
        assert_eq!(
            intents.on_tab_save_attempt(3, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );

        // Scenario 2b: Waiting tab encounters DiskConflict or Failed upon unlock -> keeps tab open
        // and cancels auto-close so a subsequent manual Overwrite does not auto-close.
        assert_eq!(
            intents.apply_single_tab_save_and_close(4, SaveAttemptResult::WaitingRetry),
            PostSaveCloseAction::None
        );
        assert_eq!(
            intents.on_tab_save_attempt(4, SaveAttemptResult::DiskConflict, true),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_close_tab(4));
        assert_eq!(
            intents.on_tab_save_attempt(4, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );

        // Scenario 2c: Retry exhaustion / permanent write failure cancels auto-close too.
        assert_eq!(
            intents.apply_single_tab_save_and_close(5, SaveAttemptResult::WaitingRetry),
            PostSaveCloseAction::None
        );
        assert_eq!(
            intents.on_tab_save_attempt(5, SaveAttemptResult::Failed, true),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_close_tab(5));

        // Scenario 3a: Clicking Cancel during wait revokes close intent while save can still succeed.
        assert_eq!(
            intents.apply_single_tab_save_and_close(6, SaveAttemptResult::WaitingRetry),
            PostSaveCloseAction::None
        );
        intents.cancel_all();
        assert!(!intents.is_waiting_to_close_tab(6));
        assert_eq!(
            intents.on_tab_save_attempt(6, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );

        // Scenario 3b: Continued editing during wait revokes tab close (and any quit) intent.
        assert_eq!(
            intents.apply_single_tab_save_and_close(7, SaveAttemptResult::WaitingRetry),
            PostSaveCloseAction::None
        );
        intents.cancel_for_tab(7);
        assert!(!intents.is_waiting_to_close_tab(7));
        assert_eq!(
            intents.on_tab_save_attempt(7, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );

        // Scenario 4a: Save All & Quit with multiple files where one fails or conflicts keeps window open.
        assert_eq!(
            intents.begin_save_all_and_quit(
                &[
                    (10, SaveAttemptResult::Saved),
                    (11, SaveAttemptResult::Failed)
                ],
                true,
            ),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_quit());

        assert_eq!(
            intents.begin_save_all_and_quit(
                &[
                    (10, SaveAttemptResult::Saved),
                    (11, SaveAttemptResult::WaitingRetry),
                    (12, SaveAttemptResult::DiskConflict),
                ],
                true,
            ),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_quit());

        // Scenario 4b: Save All & Quit where two files wait, first succeeds, second fails -> window stays open.
        assert_eq!(
            intents.begin_save_all_and_quit(
                &[
                    (20, SaveAttemptResult::WaitingRetry),
                    (21, SaveAttemptResult::WaitingRetry),
                ],
                true,
            ),
            PostSaveCloseAction::None
        );
        assert!(intents.is_waiting_to_quit());
        assert_eq!(intents.waiting_quit_count(), 2);
        assert_eq!(
            intents.on_tab_save_attempt(20, SaveAttemptResult::Saved, true),
            PostSaveCloseAction::None
        );
        assert_eq!(intents.waiting_quit_count(), 1);
        assert_eq!(
            intents.on_tab_save_attempt(21, SaveAttemptResult::Failed, true),
            PostSaveCloseAction::None
        );
        assert!(!intents.is_waiting_to_quit());
        assert_eq!(intents.waiting_quit_count(), 0);

        // Scenario 4c: Save All & Quit where all waiting files confirm Saved -> quits only once all succeed.
        assert_eq!(
            intents.begin_save_all_and_quit(
                &[
                    (30, SaveAttemptResult::Saved),
                    (31, SaveAttemptResult::WaitingRetry),
                    (32, SaveAttemptResult::WaitingRetry),
                ],
                true,
            ),
            PostSaveCloseAction::None
        );
        assert_eq!(intents.waiting_quit_count(), 2);
        assert_eq!(
            intents.on_tab_save_attempt(31, SaveAttemptResult::Saved, true),
            PostSaveCloseAction::None
        );
        assert_eq!(intents.waiting_quit_count(), 1);
        assert_eq!(
            intents.on_tab_save_attempt(32, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::QuitWindow
        );
        assert!(!intents.is_waiting_to_quit());

        // Scenario 4d: Editing any tab while waiting to quit cancels auto-quit.
        assert_eq!(
            intents.begin_save_all_and_quit(&[(40, SaveAttemptResult::WaitingRetry)], true),
            PostSaveCloseAction::None
        );
        intents.cancel_for_tab(40);
        assert!(!intents.is_waiting_to_quit());
        assert_eq!(
            intents.on_tab_save_attempt(40, SaveAttemptResult::Saved, false),
            PostSaveCloseAction::None
        );

        // Scenario 4e: Immediate all-Saved quits ONLY when no other dirty tabs remain.
        assert_eq!(
            intents.begin_save_all_and_quit(&[(50, SaveAttemptResult::Saved)], true),
            PostSaveCloseAction::None
        );
        assert_eq!(
            intents.begin_save_all_and_quit(&[(50, SaveAttemptResult::Saved)], false),
            PostSaveCloseAction::QuitWindow
        );
    }
}
