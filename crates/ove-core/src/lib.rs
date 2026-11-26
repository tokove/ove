pub mod files;
pub mod git;
pub mod layout;
pub mod search;
pub mod tabs;
pub mod telemetry;

pub use files::{FileEntry, ProjectIndex, language_from_path};
pub use git::{DiffLine, DiffLineKind, FileChangeKind, GitDiffSummary, GitFileStat, compute_line_diff};
pub use layout::{SplitAxis, TerminalLayoutNode, WorkspaceLayoutState};
pub use search::{SearchIntent, SearchMatch, classify_search_input, fuzzy_search_files};
pub use tabs::{CodeTab, DiffTab, Tab, TabId, TabKind, TabManager, WebTab};
pub use telemetry::{TelemetrySnapshot, TelemetryTracker};
