use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Coalesced impact of one or more filesystem watcher events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchImpact {
    /// Files or folders were created, removed, or renamed (rebuild file tree & search index).
    pub tree_dirty: bool,
    /// File contents or Git state changed (refresh Git diff & check open buffers on disk).
    pub content_dirty: bool,
}

/// Real-time recursive workspace watcher backed by `notify`.
///
/// Coalesces bursts of OS filesystem events into two lock-free atomic flags
/// (`tree_dirty`, `content_dirty`) so the UI thread can debounce refreshes at a
/// fixed cadence without stalling keyboard or mouse input.
pub struct WorkspaceWatcher {
    _watcher: RecommendedWatcher,
    tree_dirty: Arc<AtomicBool>,
    content_dirty: Arc<AtomicBool>,
}

impl WorkspaceWatcher {
    pub fn start(root: PathBuf) -> anyhow::Result<Self> {
        let tree_dirty = Arc::new(AtomicBool::new(false));
        let content_dirty = Arc::new(AtomicBool::new(false));

        let root_for_cb = root.clone();
        let tree_flag = tree_dirty.clone();
        let content_flag = content_dirty.clone();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                let impact = classify_watch_event(&root_for_cb, &event);
                if impact.tree_dirty {
                    tree_flag.store(true, Ordering::Release);
                }
                if impact.content_dirty {
                    content_flag.store(true, Ordering::Release);
                }
            }
        })?;

        watcher.watch(&root, RecursiveMode::Recursive)?;

        Ok(Self {
            _watcher: watcher,
            tree_dirty,
            content_dirty,
        })
    }

    pub fn take_tree_dirty(&self) -> bool {
        self.tree_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn take_content_dirty(&self) -> bool {
        self.content_dirty.swap(false, Ordering::AcqRel)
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
    for path in &event.paths {
        let rel = match path.strip_prefix(root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let norm = crate::files::normalize_rel_path(rel);
        if norm.is_empty() {
            continue;
        }

        if is_ignored_noise_path(&norm) {
            continue;
        }

        if norm == ".git" || norm.starts_with(".git/") {
            // Track HEAD, index, refs, and merge state so terminal git commands refresh Diff
            // immediately, while ignoring noisy object/pack writes and lock churn.
            if is_relevant_git_meta(&norm) {
                impact.content_dirty = true;
            }
            continue;
        }

        if is_structural {
            impact.tree_dirty = true;
        }
        impact.content_dirty = true;
    }

    impact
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
    norm == ".git/HEAD"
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
            }
        );

        let git_objects = make_event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![root.join(".git/objects/ab/123456")],
        );
        assert_eq!(classify_watch_event(&root, &git_objects), WatchImpact::default());

        let target_build = make_event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![root.join("target/debug/ove")],
        );
        assert_eq!(
            classify_watch_event(&root, &target_build),
            WatchImpact::default()
        );
    }

    #[test]
    fn workspace_watcher_detects_real_file_creation() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ove_watch_test_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let watcher = WorkspaceWatcher::start(dir.clone()).expect("watcher must start");
        fs::write(dir.join("hello.txt"), "hi").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_content = false;
        while Instant::now() < deadline {
            if watcher.take_content_dirty() || watcher.take_tree_dirty() {
                saw_content = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        drop(watcher);
        let _ = fs::remove_dir_all(&dir);
        assert!(saw_content, "expected watcher to observe newly created file");
    }
}
