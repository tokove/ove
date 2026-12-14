use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

const MAX_TRACKED_CHANGED_PATHS: usize = 512;

/// Coalesced impact of one or more filesystem watcher events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchImpact {
    /// Files or folders were created, removed, or renamed (rebuild file tree & search index).
    pub tree_dirty: bool,
    /// File contents or Git state changed (refresh Git diff).
    pub content_dirty: bool,
    /// Normalized workspace-relative paths of changed workspace files (excluding `.git`).
    pub changed_paths: Vec<String>,
}

/// Drained batch of changed workspace-relative file paths from [`WorkspaceWatcher`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChangedPathsBatch {
    #[default]
    None,
    /// Exact normalized workspace-relative paths observed since the last drain.
    Paths(Vec<String>),
    /// Event burst exceeded path tracking budget (e.g. large checkout); check all open buffers.
    AllOpenFiles,
}

/// Real-time recursive workspace watcher backed by `notify`.
///
/// Coalesces bursts of OS filesystem events into lock-free atomic flags
/// (`tree_dirty`, `content_dirty`) plus a bounded set of actual changed file paths
/// so the UI thread can debounce refreshes and only read modified open files off-thread.
pub struct WorkspaceWatcher {
    _watcher: RecommendedWatcher,
    tree_dirty: Arc<AtomicBool>,
    content_dirty: Arc<AtomicBool>,
    changed_paths: Arc<Mutex<HashSet<String>>>,
    all_paths_dirty: Arc<AtomicBool>,
}

impl WorkspaceWatcher {
    pub fn start(root: PathBuf) -> anyhow::Result<Self> {
        let tree_dirty = Arc::new(AtomicBool::new(false));
        let content_dirty = Arc::new(AtomicBool::new(false));
        let changed_paths = Arc::new(Mutex::new(HashSet::new()));
        let all_paths_dirty = Arc::new(AtomicBool::new(false));

        let root_for_cb = root.clone();
        let tree_flag = tree_dirty.clone();
        let content_flag = content_dirty.clone();
        let paths_slot = changed_paths.clone();
        let all_flag = all_paths_dirty.clone();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                let impact = classify_watch_event(&root_for_cb, &event);
                if impact.tree_dirty {
                    tree_flag.store(true, Ordering::Release);
                }
                if impact.content_dirty {
                    content_flag.store(true, Ordering::Release);
                }
                if !impact.changed_paths.is_empty()
                    && !all_flag.load(Ordering::Relaxed)
                    && let Ok(mut guard) = paths_slot.lock()
                {
                    for rel in impact.changed_paths {
                        guard.insert(rel);
                        if guard.len() > MAX_TRACKED_CHANGED_PATHS {
                            guard.clear();
                            all_flag.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        })?;

        watcher.watch(&root, RecursiveMode::Recursive)?;

        Ok(Self {
            _watcher: watcher,
            tree_dirty,
            content_dirty,
            changed_paths,
            all_paths_dirty,
        })
    }

    pub fn take_tree_dirty(&self) -> bool {
        self.tree_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn take_content_dirty(&self) -> bool {
        self.content_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn take_changed_paths(&self) -> ChangedPathsBatch {
        if self.all_paths_dirty.swap(false, Ordering::AcqRel) {
            if let Ok(mut guard) = self.changed_paths.lock() {
                guard.clear();
            }
            return ChangedPathsBatch::AllOpenFiles;
        }
        let Ok(mut guard) = self.changed_paths.lock() else {
            return ChangedPathsBatch::None;
        };
        if guard.is_empty() {
            return ChangedPathsBatch::None;
        }
        ChangedPathsBatch::Paths(guard.drain().collect())
    }
}

/// Pure event classifier used by [`WorkspaceWatcher`] and unit tests.
pub fn classify_watch_event(root: &Path, event: &Event) -> WatchImpact {
    if matches!(event.kind, EventKind::Access(_)) {
        return WatchImpact::default();
    }

    let is_structural = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Name(
                RenameMode::Any | RenameMode::Both | RenameMode::From | RenameMode::To
            ))
    );
    let is_content = is_structural
        || matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) | EventKind::Any
        );

    if !is_content {
        return WatchImpact::default();
    }

    let mut impact = WatchImpact::default();
    let root_norm = normalize_match_path(root);
    for path in &event.paths {
        let Some(norm) = strip_normalized_root(&root_norm, path) else {
            continue;
        };
        if norm.is_empty() {
            continue;
        }

        if is_ignored_noise_path(&norm) {
            continue;
        }

        if norm == ".git" || norm.starts_with(".git/") {
            // Refresh Git when the worktree metadata appears, disappears, or changes.
            // Ignore object/pack writes and lock churn.
            if is_relevant_git_meta(&norm) {
                impact.content_dirty = true;
            }
            continue;
        }

        if is_structural {
            impact.tree_dirty = true;
        }
        impact.content_dirty = true;
        if !impact.changed_paths.contains(&norm) {
            impact.changed_paths.push(norm);
        }
    }

    impact
}

fn normalize_match_path(path: &Path) -> String {
    let clean = crate::files::strip_windows_verbatim_prefix(path.to_path_buf());
    clean
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

fn strip_normalized_root(root_norm: &str, path: &Path) -> Option<String> {
    let candidate = normalize_match_path(path);
    if let Some(rest) = candidate.strip_prefix(root_norm) {
        if rest.is_empty() {
            return Some(String::new());
        }
        if let Some(rel) = rest.strip_prefix('/') {
            return Some(rel.to_string());
        }
    }
    // Case-insensitive fallback for Windows drive letters / mixed-case directory notifications.
    let root_lower = root_norm.to_ascii_lowercase();
    let cand_lower = candidate.to_ascii_lowercase();
    if cand_lower.starts_with(&root_lower) {
        let rest_bytes = candidate.len().checked_sub(root_norm.len())?;
        if rest_bytes == 0 {
            return Some(String::new());
        }
        let suffix = candidate.get(root_norm.len()..)?;
        if let Some(rel) = suffix.strip_prefix('/') {
            return Some(rel.to_string());
        }
    }
    None
}

fn is_ignored_noise_path(norm: &str) -> bool {
    norm.split('/').any(|seg| {
        matches!(
            seg,
            "target" | "node_modules" | ".hg" | ".worktrees" | ".superpowers"
        )
    })
}

fn is_relevant_git_meta(norm: &str) -> bool {
    if norm.ends_with(".lock") {
        return false;
    }
    norm == ".git"
        || norm == ".git/HEAD"
        || norm == ".git/index"
        || norm == ".git/MERGE_HEAD"
        || norm == ".git/REBASE_HEAD"
        || norm.starts_with(".git/refs/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn make_event(kind: EventKind, paths: Vec<PathBuf>) -> Event {
        let mut ev = Event::new(kind);
        ev.paths = paths;
        ev
    }

    #[test]
    fn root_git_metadata_appearing_or_disappearing_refreshes_git() {
        let root = PathBuf::from("/workspace/ove");
        for kind in [
            EventKind::Create(notify::event::CreateKind::Any),
            EventKind::Remove(notify::event::RemoveKind::Any),
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
        ] {
            let event = make_event(kind, vec![root.join(".git")]);
            assert_eq!(
                classify_watch_event(&root, &event),
                WatchImpact {
                    content_dirty: true,
                    ..WatchImpact::default()
                }
            );
        }
    }

    #[test]
    fn classifies_structural_content_git_and_ignored_paths() {
        let root = PathBuf::from("/workspace/ove");

        let created = make_event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![root.join("src/new_file.rs")],
        );
        assert_eq!(
            classify_watch_event(&root, &created),
            WatchImpact {
                tree_dirty: true,
                content_dirty: true,
                changed_paths: vec!["src/new_file.rs".into()],
            }
        );

        let modified = make_event(
            EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content)),
            vec![root.join("src/main.rs")],
        );
        assert_eq!(
            classify_watch_event(&root, &modified),
            WatchImpact {
                tree_dirty: false,
                content_dirty: true,
                changed_paths: vec!["src/main.rs".into()],
            }
        );

        let git_index = make_event(
            EventKind::Modify(ModifyKind::Any),
            vec![root.join(".git/index")],
        );
        assert_eq!(
            classify_watch_event(&root, &git_index),
            WatchImpact {
                tree_dirty: false,
                content_dirty: true,
                changed_paths: Vec::new(),
            }
        );

        let git_objects = make_event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![root.join(".git/objects/ab/123456")],
        );
        assert_eq!(
            classify_watch_event(&root, &git_objects),
            WatchImpact::default()
        );

        let target_build = make_event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![root.join("target/debug/ove")],
        );
        assert_eq!(
            classify_watch_event(&root, &target_build),
            WatchImpact::default()
        );

        // Windows verbatim `\\?\` event path matches non-verbatim workspace root.
        let win_root = PathBuf::from(r"C:\Users\dev\ove");
        let win_created = make_event(
            EventKind::Create(notify::event::CreateKind::Any),
            vec![PathBuf::from(r"\\?\c:\Users\dev\ove\src\fresh.rs")],
        );
        assert_eq!(
            classify_watch_event(&win_root, &win_created),
            WatchImpact {
                tree_dirty: true,
                content_dirty: true,
                changed_paths: vec!["src/fresh.rs".into()],
            }
        );
    }

    #[test]
    fn workspace_watcher_detects_real_file_creation() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ove_watch_test_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let watcher = WorkspaceWatcher::start(dir.clone()).expect("watcher must start");
        fs::write(dir.join("hello.txt"), "hi").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_path = false;
        while Instant::now() < deadline {
            let _ = watcher.take_content_dirty();
            let _ = watcher.take_tree_dirty();
            match watcher.take_changed_paths() {
                ChangedPathsBatch::Paths(paths) if paths.iter().any(|p| p == "hello.txt") => {
                    saw_path = true;
                    break;
                }
                ChangedPathsBatch::AllOpenFiles => {
                    saw_path = true;
                    break;
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        drop(watcher);
        let _ = fs::remove_dir_all(&dir);
        assert!(
            saw_path,
            "expected watcher to report exact changed path hello.txt"
        );
    }
}
