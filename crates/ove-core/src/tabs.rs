use std::path::PathBuf;

use crate::files::LineEnding;

pub type TabId = u64;

/// Tracks document edit versions against the last saved revision so normal typing never copies
/// or re-normalizes the entire document buffer just to compute the unsaved indicator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSavepointTracker {
    next_revision: u64,
    undo_stack: Vec<u64>,
    redo_stack: Vec<u64>,
    saved_revision: Option<u64>,
    saved_buffer_bytes: usize,
    saved_disk_bytes: usize,
}

impl EditSavepointTracker {
    pub fn clean(buffer_bytes: usize, disk_bytes: usize) -> Self {
        Self {
            next_revision: 0,
            undo_stack: vec![0],
            redo_stack: Vec::new(),
            saved_revision: Some(0),
            saved_buffer_bytes: buffer_bytes,
            saved_disk_bytes: disk_bytes,
        }
    }

    pub fn current_revision(&self) -> u64 {
        self.undo_stack.last().copied().unwrap_or(0)
    }

    pub fn saved_revision(&self) -> Option<u64> {
        self.saved_revision
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_revision != Some(self.current_revision())
    }

    /// Records a forward user edit (typing, deletion, paste, `Ctrl+Enter`) in O(1).
    pub fn record_edit(&mut self) -> bool {
        if let Some(saved) = self.saved_revision
            && self.redo_stack.contains(&saved)
        {
            // Branching off an earlier state invalidates a savepoint that lived on the discarded redo path.
            self.saved_revision = None;
        }
        self.redo_stack.clear();
        self.next_revision = self.next_revision.wrapping_add(1);
        self.undo_stack.push(self.next_revision);
        self.is_dirty()
    }

    /// Steps backward on the tracked undo timeline. Returns current dirty state.
    pub fn record_undo(&mut self) -> bool {
        if self.undo_stack.len() > 1
            && let Some(popped) = self.undo_stack.pop()
        {
            self.redo_stack.push(popped);
        }
        self.is_dirty()
    }

    /// Steps forward on the tracked redo timeline. Returns current dirty state.
    pub fn record_redo(&mut self) -> bool {
        if let Some(restored) = self.redo_stack.pop() {
            self.undo_stack.push(restored);
        }
        self.is_dirty()
    }

    /// Marks the current revision as matching the saved file on disk.
    pub fn mark_saved(&mut self, buffer_bytes: usize, disk_bytes: usize) {
        self.saved_revision = Some(self.current_revision());
        self.saved_buffer_bytes = buffer_bytes;
        self.saved_disk_bytes = disk_bytes;
    }

    /// Resets history cleanly after loading or reloading content from disk.
    pub fn reset_clean(&mut self, buffer_bytes: usize, disk_bytes: usize) {
        *self = Self::clean(buffer_bytes, disk_bytes);
    }

    /// Fast O(1) length check used to decide whether the current buffer could possibly match
    /// the saved content on disk (including after branching off an earlier undo state and
    /// re-typing the saved content).
    pub fn could_match_saved_len(&self, current_bytes: usize) -> bool {
        current_bytes == self.saved_buffer_bytes || current_bytes == self.saved_disk_bytes
    }

    /// Synchronizes the tracked revision to the savepoint when Undo/Redo or re-typing
    /// restored the exact saved buffer content.
    pub fn snap_to_savepoint(&mut self) {
        if let Some(saved) = self.saved_revision {
            if let Some(pos) = self.undo_stack.iter().position(|&r| r == saved) {
                while self.undo_stack.len() > pos + 1 {
                    if let Some(popped) = self.undo_stack.pop() {
                        self.redo_stack.push(popped);
                    }
                }
                return;
            }
            if let Some(pos) = self.redo_stack.iter().rposition(|&r| r == saved) {
                while self.redo_stack.len() > pos {
                    if let Some(restored) = self.redo_stack.pop() {
                        self.undo_stack.push(restored);
                    }
                }
                return;
            }
        }
        // Savepoint lived on a discarded redo branch; re-anchor to the current revision
        // now that content matches the saved file on disk.
        self.saved_revision = Some(self.current_revision());
    }
}

/// Compares streaming editor text chunks against `disk_snapshot` with zero full-document copy,
/// matching either exact bytes or `LineEnding::apply`-normalized bytes.
pub fn chunks_match_disk_snapshot<'a>(
    chunks: impl Iterator<Item = &'a str> + Clone,
    disk_snapshot: &str,
    eol: LineEnding,
) -> bool {
    let target = disk_snapshot.as_bytes();

    // 1. Direct exact byte match (zero allocation).
    {
        let mut cursor = 0usize;
        let mut exact = true;
        for chunk in chunks.clone() {
            let b = chunk.as_bytes();
            let end = cursor + b.len();
            if end > target.len() || &target[cursor..end] != b {
                exact = false;
                break;
            }
            cursor = end;
        }
        if exact && cursor == target.len() {
            return true;
        }
    }

    // 2. Line-ending normalized streaming match (zero allocation).
    match eol {
        LineEnding::Mixed => false,
        LineEnding::Lf => {
            // Normalize `\r\n` -> `\n` across chunk boundaries.
            let mut cursor = 0usize;
            let mut pending_cr = false;
            for chunk in chunks {
                for &b in chunk.as_bytes() {
                    if pending_cr {
                        pending_cr = false;
                        if b == b'\n' {
                            if target.get(cursor) != Some(&b'\n') {
                                return false;
                            }
                            cursor += 1;
                            continue;
                        }
                        if target.get(cursor) != Some(&b'\r') {
                            return false;
                        }
                        cursor += 1;
                    }
                    if b == b'\r' {
                        pending_cr = true;
                    } else {
                        if target.get(cursor) != Some(&b) {
                            return false;
                        }
                        cursor += 1;
                    }
                }
            }
            if pending_cr {
                if target.get(cursor) != Some(&b'\r') {
                    return false;
                }
                cursor += 1;
            }
            cursor == target.len()
        }
        LineEnding::Crlf => {
            // Normalize any `\r\n` or bare `\n` -> `\r\n` across chunk boundaries.
            let mut cursor = 0usize;
            let mut prev_was_cr = false;
            for chunk in chunks {
                for &b in chunk.as_bytes() {
                    if b == b'\n' {
                        if !prev_was_cr {
                            if target.get(cursor) != Some(&b'\r') {
                                return false;
                            }
                            cursor += 1;
                        }
                        if target.get(cursor) != Some(&b'\n') {
                            return false;
                        }
                        cursor += 1;
                        prev_was_cr = false;
                    } else {
                        if target.get(cursor) != Some(&b) {
                            return false;
                        }
                        cursor += 1;
                        prev_was_cr = b == b'\r';
                    }
                }
            }
            cursor == target.len()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeTab {
    pub path: PathBuf,
    pub relative_path: String,
    pub language: String,
    pub eol: LineEnding,
    pub dirty: bool,
    pub disk_conflict: bool,
    pub disk_snapshot: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffSourceKind {
    HeadVsWorkingTree,
    BufferVsDisk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskSyncAction {
    ReloadClean,
    ConflictDirty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTab {
    pub relative_path: String,
    pub added: usize,
    pub removed: usize,
    pub source: DiffSourceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebTab {
    pub url: String,
    pub title: String,
    pub loading: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabKind {
    Code(CodeTab),
    Diff(DiffTab),
    Web(WebTab),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub kind: TabKind,
}

impl Tab {
    pub fn is_dirty(&self) -> bool {
        matches!(&self.kind, TabKind::Code(code) if code.dirty)
    }

    pub fn is_web(&self) -> bool {
        matches!(&self.kind, TabKind::Web(_))
    }
}

/// Manages the single unified center tab bar shared by Code, Diff, and Web tabs.
#[derive(Debug, Default)]
pub struct TabManager {
    tabs: Vec<Tab>,
    active_id: Option<TabId>,
    next_id: TabId,
}

impl TabManager {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_id: None,
            next_id: 1,
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active_id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let id = self.active_id?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn activate(&mut self, id: TabId) -> bool {
        if self.tabs.iter().any(|t| t.id == id) {
            self.active_id = Some(id);
            true
        } else {
            false
        }
    }

    /// Opens a code tab or activates the existing tab for `relative_path`.
    /// Returns `(tab_id, was_newly_created)`.
    pub fn open_code_tab(&mut self, code: CodeTab) -> (TabId, bool) {
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|t| matches!(&t.kind, TabKind::Code(c) if c.relative_path == code.relative_path))
        {
            let id = existing.id;
            self.active_id = Some(id);
            return (id, false);
        }

        let title = code
            .relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&code.relative_path)
            .to_string();
        let id = self.alloc_id();
        self.tabs.push(Tab {
            id,
            title,
            kind: TabKind::Code(code),
        });
        self.active_id = Some(id);
        (id, true)
    }

    /// Opens a diff tab or activates the existing diff tab for `relative_path`.
    pub fn open_diff_tab(&mut self, diff: DiffTab) -> (TabId, bool) {
        if let Some(existing) = self
            .tabs
            .iter_mut()
            .find(|t| matches!(&t.kind, TabKind::Diff(d) if d.relative_path == diff.relative_path))
        {
            let id = existing.id;
            existing.kind = TabKind::Diff(diff);
            self.active_id = Some(id);
            return (id, false);
        }

        let name = diff
            .relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&diff.relative_path);
        let id = self.alloc_id();
        self.tabs.push(Tab {
            id,
            title: format!("{name} (Diff)"),
            kind: TabKind::Diff(diff),
        });
        self.active_id = Some(id);
        (id, true)
    }

    /// Opens a new web tab (or reuses an identical URL tab if already open).
    pub fn open_web_tab(&mut self, url: String, display_host: String) -> (TabId, bool) {
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|t| matches!(&t.kind, TabKind::Web(w) if w.url == url))
        {
            let id = existing.id;
            self.active_id = Some(id);
            return (id, false);
        }

        let id = self.alloc_id();
        self.tabs.push(Tab {
            id,
            title: display_host.clone(),
            kind: TabKind::Web(WebTab {
                url,
                title: display_host,
                loading: true,
            }),
        });
        self.active_id = Some(id);
        (id, true)
    }

    pub fn close_tab(&mut self, id: TabId) -> Option<Tab> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        let removed = self.tabs.remove(idx);
        if self.active_id == Some(id) {
            self.active_id = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].id)
            };
        }
        Some(removed)
    }

    /// Checks whether open code tabs for `relative_path` diverged from their last saved snapshot.
    ///
    /// - Clean tabs (`dirty == false`) update their `disk_snapshot` + `eol` and emit `ReloadClean`
    ///   so the editor view reloads fresh disk contents automatically.
    /// - Dirty tabs (`dirty == true`) preserve the user's buffer and emit `ConflictDirty`.
    pub fn notify_disk_content(
        &mut self,
        relative_path: &str,
        disk_content: &str,
    ) -> Vec<(TabId, DiskSyncAction)> {
        self.notify_disk_content_where_busy(relative_path, disk_content, |_| false)
    }

    /// Reconciles an external disk read against open code tabs matching `relative_path`.
    /// Any tab that is dirty, already conflicted, or reported busy by `is_busy` (e.g. an in-flight
    /// format job, a pending formatted save awaiting lock retry, or a pending close flush) is
    /// marked conflicted while preserving its `disk_snapshot` instead of silently reloading.
    pub fn notify_disk_content_where_busy(
        &mut self,
        relative_path: &str,
        disk_content: &str,
        is_busy: impl Fn(TabId) -> bool,
    ) -> Vec<(TabId, DiskSyncAction)> {
        let mut actions = Vec::new();
        for tab in &mut self.tabs {
            if let TabKind::Code(code) = &mut tab.kind
                && code.relative_path == relative_path
                && code.disk_snapshot != disk_content
            {
                if code.dirty || code.disk_conflict || is_busy(tab.id) {
                    code.disk_conflict = true;
                    actions.push((tab.id, DiskSyncAction::ConflictDirty));
                } else {
                    code.disk_snapshot = disk_content.to_string();
                    code.eol = LineEnding::detect(disk_content);
                    actions.push((tab.id, DiskSyncAction::ReloadClean));
                }
            }
        }
        actions
    }

    fn alloc_id(&mut self) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_savepoint_tracker_clears_dirty_on_undo_to_savepoint_and_invalidates_branched_savepoint()
    {
        let mut tracker = EditSavepointTracker::clean(10, 10);
        assert!(!tracker.is_dirty());
        assert_eq!(tracker.current_revision(), 0);
        assert_eq!(tracker.saved_revision(), Some(0));

        // Forward edits mark dirty in O(1).
        assert!(tracker.record_edit());
        assert!(tracker.record_edit());
        assert!(tracker.is_dirty());

        // Undoing back to rev 0 clears dirty cleanly.
        assert!(tracker.record_undo());
        assert!(tracker.is_dirty());
        assert!(!tracker.record_undo());
        assert!(!tracker.is_dirty());

        // Redoing moves past savepoint -> dirty again.
        assert!(tracker.record_redo());
        assert!(tracker.is_dirty());

        // Saving at rev 1 moves savepoint to rev 1 -> clean.
        tracker.mark_saved(14, 14);
        assert!(!tracker.is_dirty());
        assert_eq!(tracker.saved_revision(), Some(1));

        // Undoing past savepoint (to rev 0) is dirty; branching with a new edit invalidates savepoint.
        assert!(tracker.record_undo());
        assert!(tracker.is_dirty());
        assert!(tracker.record_edit());
        assert_eq!(tracker.saved_revision(), None);
        // Even with saved_revision invalidated, O(1) saved-byte-length check still works so
        // re-typing the saved content can re-anchor the savepoint and clear dirty.
        assert!(tracker.could_match_saved_len(14));
        assert!(!tracker.could_match_saved_len(13));
        assert!(tracker.record_undo());
        assert!(
            tracker.is_dirty(),
            "branched edit invalidated old savepoint"
        );
        assert!(tracker.record_edit());
        tracker.snap_to_savepoint();
        assert!(!tracker.is_dirty(), "re-anchored savepoint clears dirty");
        assert_eq!(tracker.saved_revision(), Some(tracker.current_revision()));

        // Grouped undo snap-to-savepoint: 3 recorded edits collapsed by editor's single Undo.
        tracker.reset_clean(20, 22);
        assert!(tracker.record_edit());
        assert!(tracker.record_edit());
        assert!(tracker.record_edit());
        assert!(tracker.could_match_saved_len(20));
        assert!(tracker.could_match_saved_len(22));
        assert!(!tracker.could_match_saved_len(25));
        tracker.snap_to_savepoint();
        assert!(!tracker.is_dirty());

        // Zero-copy streaming chunk comparisons across LF, CRLF, Mixed, and split `\r|\n` chunks.
        assert!(chunks_match_disk_snapshot(
            ["a\n", "b\n"].into_iter(),
            "a\r\nb\r\n",
            LineEnding::Crlf
        ));
        assert!(chunks_match_disk_snapshot(
            ["a\r", "\nb\r\n"].into_iter(),
            "a\nb\n",
            LineEnding::Lf
        ));
        assert!(chunks_match_disk_snapshot(
            ["a\r\n", "b\n"].into_iter(),
            "a\r\nb\n",
            LineEnding::Mixed
        ));
        assert!(!chunks_match_disk_snapshot(
            ["a\n", "b\n"].into_iter(),
            "a\r\nb\n",
            LineEnding::Mixed
        ));
        assert!(!chunks_match_disk_snapshot(
            ["a\n", "c\n"].into_iter(),
            "a\r\nb\r\n",
            LineEnding::Crlf
        ));
    }

    #[test]
    fn manages_unified_code_diff_and_web_tabs() {
        let mut mgr = TabManager::new();
        let (c1, created) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("src/main.rs"),
            relative_path: "src/main.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: false,
            disk_conflict: false,
            disk_snapshot: "fn main() {}".into(),
        });
        assert!(created);

        let (c1_again, created_again) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("src/main.rs"),
            relative_path: "src/main.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: false,
            disk_conflict: false,
            disk_snapshot: "fn main() {}".into(),
        });
        assert!(!created_again);
        assert_eq!(c1, c1_again);

        let (w1, web_created) =
            mgr.open_web_tab("http://localhost:3000/".into(), "localhost:3000".into());
        assert!(web_created);
        assert_eq!(mgr.active_id(), Some(w1));

        // Closing active web tab falls back cleanly to code tab.
        mgr.close_tab(w1);
        assert_eq!(mgr.active_id(), Some(c1));
    }

    #[test]
    fn detects_external_disk_conflict_when_buffer_is_dirty_and_reloads_when_clean() {
        let mut mgr = TabManager::new();
        let (dirty_id, _) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("a.rs"),
            relative_path: "a.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: true,
            disk_conflict: false,
            disk_snapshot: "v1".into(),
        });
        let (clean_id, _) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("b.rs"),
            relative_path: "b.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: false,
            disk_conflict: false,
            disk_snapshot: "v1".into(),
        });

        assert_eq!(
            mgr.notify_disk_content("a.rs", "v2-from-terminal"),
            vec![(dirty_id, DiskSyncAction::ConflictDirty)]
        );
        assert_eq!(
            mgr.notify_disk_content("b.rs", "v2\r\nfrom-terminal"),
            vec![(clean_id, DiskSyncAction::ReloadClean)]
        );

        let TabKind::Code(dirty_code) = &mgr.tab_mut(dirty_id).unwrap().kind else {
            panic!("expected code tab");
        };
        assert!(dirty_code.disk_conflict);

        let TabKind::Code(clean_code) = &mgr.tab_mut(clean_id).unwrap().kind else {
            panic!("expected code tab");
        };
        assert!(!clean_code.disk_conflict);
        assert_eq!(clean_code.disk_snapshot, "v2\r\nfrom-terminal");
        assert_eq!(clean_code.eol, LineEnding::Crlf);
    }

    #[test]
    fn notify_disk_content_where_busy_flags_conflict_and_preserves_snapshot_for_clean_pending_tab()
    {
        let mut mgr = TabManager::new();
        let (pending_fmt_id, _) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("fmt.rs"),
            relative_path: "fmt.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: false,
            disk_conflict: false,
            disk_snapshot: "auto_saved_v1".into(),
        });

        assert_eq!(
            mgr.notify_disk_content_where_busy("fmt.rs", "external_v2", |id| {
                id == pending_fmt_id
            }),
            vec![(pending_fmt_id, DiskSyncAction::ConflictDirty)]
        );

        let TabKind::Code(code) = &mgr.tab_mut(pending_fmt_id).unwrap().kind else {
            panic!("expected code tab");
        };
        assert!(
            code.disk_conflict,
            "external change while formatted save is pending must raise disk conflict"
        );
        assert_eq!(
            code.disk_snapshot, "auto_saved_v1",
            "disk_snapshot must remain unchanged so checked saves still detect conflict"
        );
    }
}
