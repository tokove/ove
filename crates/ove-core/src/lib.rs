pub mod files;
pub mod git;
pub mod layout;
pub mod search;
pub mod tabs;
pub mod telemetry;
pub mod watcher;

pub use files::{
    FileEntry, FileOpenResult, LineEnding, MAX_EDITABLE_FILE_BYTES, ProjectIndex,
    create_dir_in_workspace, create_file_in_workspace, delete_in_workspace, language_from_path,
    read_code_file, rename_in_workspace,
};
pub use git::{DiffLine, DiffLineKind, FileChangeKind, GitDiffSummary, GitFileStat, compute_line_diff};
pub use layout::{SplitAxis, TerminalLayoutNode, WorkspaceLayoutState};
pub use search::{SearchIntent, SearchMatch, classify_search_input, fuzzy_search_files};
pub use tabs::{CodeTab, DiffTab, Tab, TabId, TabKind, TabManager, WebTab};
pub use telemetry::{TelemetrySnapshot, TelemetryTracker};
pub use watcher::{WatchImpact, WorkspaceWatcher, classify_watch_event};
