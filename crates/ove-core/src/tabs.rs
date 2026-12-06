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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTab {
    pub relative_path: String,
    pub added: usize,
    pub removed: usize,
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

    /// Checks whether a code tab's file on disk diverged from its last saved snapshot.
    pub fn notify_disk_content(&mut self, relative_path: &str, disk_content: &str) -> bool {
        let mut conflicted = false;
        for tab in &mut self.tabs {
            if let TabKind::Code(code) = &mut tab.kind
                && code.relative_path == relative_path
                && code.disk_snapshot != disk_content
            {
                if code.dirty {
                    code.disk_conflict = true;
                    conflicted = true;
                } else {
                    code.disk_snapshot = disk_content.to_string();
                }
            }
        }
        conflicted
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
    fn detects_external_disk_conflict_when_buffer_is_dirty() {
        let mut mgr = TabManager::new();
        let (id, _) = mgr.open_code_tab(CodeTab {
            path: PathBuf::from("a.rs"),
            relative_path: "a.rs".into(),
            language: "rust".into(),
            eol: LineEnding::Lf,
            dirty: true,
            disk_conflict: false,
            disk_snapshot: "v1".into(),
        });
        assert!(mgr.notify_disk_content("a.rs", "v2-from-terminal"));
        let TabKind::Code(code) = &mgr.tab_mut(id).unwrap().kind else {
            panic!("expected code tab");
        };
        assert!(code.disk_conflict);
    }
}
