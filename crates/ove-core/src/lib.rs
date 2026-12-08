pub mod files;
pub mod format;
pub mod git;
pub mod layout;
pub mod search;
pub mod tabs;
pub mod telemetry;
pub mod watcher;

pub use files::{
    FileEntry, FileOpenResult, LineEnding, MAX_EDITABLE_FILE_BYTES, ProjectIndex, SaveCheckOutcome,
    canonicalize_workspace_path, create_dir_in_workspace, create_file_in_workspace,
    delete_in_workspace, is_transient_file_lock_error, language_from_path,
    logical_line_end_col_and_indent, read_code_file, rename_in_workspace, save_code_file_checked,
    strip_windows_verbatim_prefix,
};
pub use format::{FormatOutcome, format_code, language_has_formatter_candidates};
pub use git::{
    DiffLine, DiffLineKind, FileChangeKind, GitDiffSummary, GitFileStat, GitPatchResult,
    compute_hunk_diff, compute_line_diff, git_checkout_branch, git_commit, git_list_branches,
    git_stage_all, git_stage_file, git_unstage_all, git_unstage_file, parse_git_patch_bytes,
    read_git_working_diff,
};
pub use layout::{SplitAxis, TerminalLayoutNode, WorkspaceLayoutState};
pub use search::{
    FileSearchIndex, SearchIntent, SearchMatch, TextSearchMatch, WebSearchTarget,
    build_web_search_url, classify_search_input, extract_web_search_query,
    format_url_host_and_exact_path, format_url_host_and_path, format_web_search_all_extra_params,
    format_web_search_disambiguator, fuzzy_search_files, parse_file_line_query,
    resolve_web_search_input, search_project_text, search_project_text_cancellable,
};
pub use tabs::{
    CodeTab, DiffSourceKind, DiffTab, DiskSyncAction, EditSavepointTracker, Tab, TabId, TabKind,
    TabManager, WebTab, chunks_match_disk_snapshot,
};
pub use telemetry::{TelemetrySnapshot, TelemetryTracker};
pub use watcher::{ChangedPathsBatch, WatchImpact, WorkspaceWatcher, classify_watch_event};
