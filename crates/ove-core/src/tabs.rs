use std::path::PathBuf;

use crate::files::LineEnding;

pub type TabId = u64;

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
        if let Some(existing) = self.tabs.iter().find(|t| {
            matches!(&t.kind, TabKind::Code(c) if c.relative_path == code.relative_path)
        }) {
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
        if let Some(existing) = self.tabs.iter_mut().find(|t| {
            matches!(&t.kind, TabKind::Diff(d) if d.relative_path == diff.relative_path)
        }) {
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
        let mut actions = Vec::new();
        for tab in &mut self.tabs {
            if let TabKind::Code(code) = &mut tab.kind
                && code.relative_path == relative_path
                && code.disk_snapshot != disk_content
            {
                if code.dirty {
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
}
