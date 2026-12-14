use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, bail};
use ignore::WalkBuilder;

use crate::search::{FileSearchIndex, SearchMatch};

/// Default maximum editable text file size (5 MiB).
pub const MAX_EDITABLE_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// Detected line ending style of a text buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Mixed,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Mixed => "Mixed",
        }
    }

    pub fn detect(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut has_crlf = false;
        let mut has_lf = false;
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                if idx > 0 && bytes[idx - 1] == b'\r' {
                    has_crlf = true;
                } else {
                    has_lf = true;
                }
                if has_crlf && has_lf {
                    return Self::Mixed;
                }
            }
        }
        if has_crlf { Self::Crlf } else { Self::Lf }
    }

    /// Normalizes line breaks for uniform `Lf` / `Crlf` files so saving a pure CRLF file
    /// after inserting lines preserves CRLF. For `Mixed` files, leaves existing LF and CRLF
    /// line endings untouched so saving never silently rewrites LF lines into CRLF.
    pub fn apply(self, text: &str) -> String {
        match self {
            Self::Lf => text.replace("\r\n", "\n"),
            Self::Crlf => {
                let lf = text.replace("\r\n", "\n");
                lf.replace('\n', "\r\n")
            }
            Self::Mixed => text.to_string(),
        }
    }
}

/// Returns `(end_char_col, leading_indent)` for the 0-based logical line `line_0based` in `text`.
///
/// `end_char_col` is the Unicode character (`char`) length of the logical line excluding any
/// trailing `\r` or `\n`, matching `gpui_kit`'s `Position { line, character }` coordinates.
/// `leading_indent` preserves leading spaces and tabs from that logical line.
pub fn logical_line_end_col_and_indent(text: &str, line_0based: usize) -> (u32, String) {
    let raw_line = text.split('\n').nth(line_0based).unwrap_or("");
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let end_col = line.chars().count() as u32;
    let indent: String = line
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();
    (end_col, indent)
}

/// Safe text-file load outcome protecting the editor from binary or oversized files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpenResult {
    Text { content: String, eol: LineEnding },
    Binary { size_bytes: u64 },
    TooLarge { size_bytes: u64, limit_bytes: u64 },
}

/// Outcome of a conflict-checked code buffer save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveCheckOutcome {
    Saved,
    DiskConflict,
}

const WIN32_ERROR_SHARING_VIOLATION: i32 = 32;
const WIN32_ERROR_LOCK_VIOLATION: i32 = 33;

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn is_windows_transient_lock_code(code: i32) -> bool {
    matches!(
        code,
        WIN32_ERROR_SHARING_VIOLATION | WIN32_ERROR_LOCK_VIOLATION
    )
}

/// Returns `true` when a save failure was caused by another process temporarily locking or
/// holding a write/delete handle on the target file (e.g. Windows `ERROR_SHARING_VIOLATION`
/// / `ERROR_LOCK_VIOLATION`), indicating that auto-save should retry after a short backoff.
pub fn is_transient_file_lock_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        let Some(io_err) = cause.downcast_ref::<std::io::Error>() else {
            return false;
        };
        if io_err.kind() == std::io::ErrorKind::WouldBlock {
            return true;
        }
        #[cfg(windows)]
        if io_err
            .raw_os_error()
            .is_some_and(is_windows_transient_lock_code)
        {
            return true;
        }
        false
    })
}

/// One node in the flattened project tree displayed in the `Files` rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Forward-slash normalized relative path from the project root.
    pub relative_path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub extension: Option<String>,
}

/// Indexed snapshot of a workspace directory, built on a background thread.
#[derive(Debug, Clone, Default)]
pub struct ProjectIndex {
    pub root: PathBuf,
    pub tree: Vec<FileEntry>,
    pub file_paths: Vec<String>,
    pub search_index: FileSearchIndex,
    pub build_duration_ms: f64,
}

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<String>,
}

impl ProjectIndex {
    /// Scans `root` honoring `.gitignore` while skipping `.git`, `target`, and `node_modules`.
    /// Empty directories are preserved so users can view and manage newly created folders.
    pub fn build(root: &Path, max_files: usize) -> Self {
        let started = Instant::now();
        let mut tree_builder = DirNode::default();
        let mut file_paths = Vec::new();

        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .filter_entry(|entry| {
                let name = entry.file_name().to_string_lossy();
                if entry.depth() > 0
                    && entry.file_type().is_some_and(|ft| ft.is_dir())
                    && excluded_tree_directory(&name)
                {
                    return false;
                }
                true
            })
            .build();

        for result in walker {
            let Ok(entry) = result else {
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }
            let Some(ft) = entry.file_type() else {
                continue;
            };
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            let normalized = normalize_rel_path(rel);
            if normalized.is_empty() {
                continue;
            }
            if ft.is_dir() {
                insert_dir(&mut tree_builder, &normalized);
            } else if ft.is_file() {
                if file_paths.len() >= max_files {
                    continue;
                }
                insert_path(&mut tree_builder, &normalized);
                file_paths.push(normalized);
            }
        }

        file_paths.sort();
        let search_index = FileSearchIndex::build(&file_paths);
        let mut tree = Vec::with_capacity(file_paths.len() + 32);
        flatten_dir(&tree_builder, "", 0, &mut tree);

        Self {
            root: root.to_path_buf(),
            tree,
            file_paths,
            search_index,
            build_duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        }
    }

    /// Adds a path just created by the editor to the visible tree while the search index rebuilds.
    pub fn insert_created_tree_path(&mut self, relative_path: &str, is_dir: bool) {
        let mut components = relative_path.split('/').enumerate().peekable();
        let mut path = String::new();
        let mut start = 0;

        while let Some((depth, name)) = components.next() {
            let directory = is_dir || components.peek().is_some();
            if directory && excluded_tree_directory(name) {
                break;
            }
            if depth > 0 {
                path.push('/');
            }
            path.push_str(name);

            let siblings_end = self.tree[start..]
                .iter()
                .position(|entry| entry.depth < depth)
                .map_or(self.tree.len(), |offset| start + offset);
            let siblings = start..siblings_end;
            if let Some(index) = siblings
                .clone()
                .find(|&index| self.tree[index].relative_path == path)
            {
                if self.tree[index].is_dir == directory {
                    start = index + 1;
                    continue;
                }
                let after = self.tree[index + 1..siblings_end]
                    .iter()
                    .position(|entry| entry.depth <= depth)
                    .map_or(siblings_end, |offset| index + 1 + offset);
                self.tree.drain(index..after);
                let siblings_end = siblings_end - (after - index);
                start = self.insert_sorted_tree_entry(
                    start..siblings_end,
                    &path,
                    name,
                    depth,
                    directory,
                ) + 1;
            } else {
                start = self.insert_sorted_tree_entry(siblings, &path, name, depth, directory) + 1;
            }
        }
    }

    fn insert_sorted_tree_entry(
        &mut self,
        siblings: std::ops::Range<usize>,
        path: &str,
        name: &str,
        depth: usize,
        is_dir: bool,
    ) -> usize {
        let end = siblings.end;
        let index = siblings
            .filter(|&index| self.tree[index].depth == depth)
            .find(|&index| {
                let entry = &self.tree[index];
                match (is_dir, entry.is_dir) {
                    (true, false) => true,
                    (false, true) => false,
                    (true, true) => entry.name.as_str() > name,
                    (false, false) => compare_tree_file_names(&entry.name, name).is_gt(),
                }
            })
            .unwrap_or(end);
        self.tree.insert(
            index,
            FileEntry {
                relative_path: path.to_owned(),
                name: name.to_owned(),
                depth,
                is_dir,
                extension: if is_dir {
                    None
                } else {
                    Path::new(name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(str::to_ascii_lowercase)
                },
            },
        );
        index
    }

    /// Runs a fast preprocessed fuzzy filename search returning up to `limit` top-scoring hits.
    pub fn search_files(&self, query: &str, limit: usize) -> Vec<SearchMatch> {
        self.search_index.search(&self.file_paths, query, limit)
    }
}

fn excluded_tree_directory(name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".hg" | ".worktrees" | ".superpowers"
    )
}

/// Safely reads a text file for the code editor, rejecting oversized or binary files.
pub fn read_code_file(path: &Path) -> anyhow::Result<FileOpenResult> {
    read_code_file_with_limit(path, MAX_EDITABLE_FILE_BYTES)
}

pub fn read_code_file_with_limit(path: &Path, limit_bytes: u64) -> anyhow::Result<FileOpenResult> {
    let meta = fs::metadata(path).with_context(|| format!("failed to stat {}", path.display()))?;
    let size_bytes = meta.len();
    if size_bytes > limit_bytes {
        return Ok(FileOpenResult::TooLarge {
            size_bytes,
            limit_bytes,
        });
    }

    let mut file =
        fs::File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut bytes = Vec::with_capacity(size_bytes.min(64 * 1024) as usize);
    file.read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {}", path.display()))?;

    let probe_len = bytes.len().min(8192);
    if bytes[..probe_len].contains(&0) {
        return Ok(FileOpenResult::Binary { size_bytes });
    }

    match String::from_utf8(bytes) {
        Ok(content) => {
            let eol = LineEnding::detect(&content);
            Ok(FileOpenResult::Text { content, eol })
        }
        Err(_) => Ok(FileOpenResult::Binary { size_bytes }),
    }
}

/// Writes `new_text` to `path` only when the file still exists on disk and its current bytes
/// match `expected_disk_snapshot` (unless `force` is `true`). Prevents auto-save and `Ctrl+S`
/// from silently clobbering external edits or recreating externally deleted files—even if the
/// file is deleted or atomically replaced between reading and writing.
pub fn save_code_file_checked(
    path: &Path,
    new_text: &str,
    expected_disk_snapshot: &str,
    force: bool,
) -> anyhow::Result<SaveCheckOutcome> {
    save_code_file_checked_inner(path, new_text, expected_disk_snapshot, force, || {})
}

fn save_code_file_checked_inner(
    path: &Path,
    new_text: &str,
    expected_disk_snapshot: &str,
    force: bool,
    before_write: impl FnOnce(),
) -> anyhow::Result<SaveCheckOutcome> {
    if force {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to recreate parent dir {}", parent.display()))?;
        }
        fs::write(path, new_text).with_context(|| format!("failed to write {}", path.display()))?;
        return Ok(SaveCheckOutcome::Saved);
    }

    // Open WITHOUT `.create(true)` (`O_RDWR` on Unix / `OPEN_EXISTING` on Windows) so a
    // non-force save can NEVER create a new directory entry for an externally deleted file.
    // On Windows, restrict sharing to `FILE_SHARE_READ` (disallowing concurrent write, rename,
    // and delete) so external processes cannot overwrite, delete, or move-and-replace `path`
    // while we verify and write, while concurrent readers remain unaffected.
    let mut open_opts = fs::OpenOptions::new();
    open_opts.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        open_opts.share_mode(FILE_SHARE_READ);
    }
    let mut file = match open_opts.open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SaveCheckOutcome::DiskConflict);
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to open {} for checked save", path.display()));
        }
    };

    let mut current_bytes = Vec::new();
    file.read_to_end(&mut current_bytes)
        .with_context(|| format!("failed to read disk state of {}", path.display()))?;
    if current_bytes != expected_disk_snapshot.as_bytes() {
        return Ok(SaveCheckOutcome::DiskConflict);
    }

    before_write();

    // Verify the open handle is still linked at `path` (catches external unlink or atomic
    // rename-replace racing between read and write).
    if !handle_still_linked_at_path(&file, path)? {
        return Ok(SaveCheckOutcome::DiskConflict);
    }

    file.set_len(0)
        .with_context(|| format!("failed to truncate {}", path.display()))?;
    file.seek(SeekFrom::Start(0))
        .with_context(|| format!("failed to seek {}", path.display()))?;
    file.write_all(new_text.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", path.display()))?;

    let still_linked = handle_still_linked_at_path(&file, path)?;
    drop(file);
    if !still_linked {
        return Ok(SaveCheckOutcome::DiskConflict);
    }
    #[cfg(windows)]
    {
        // On Windows, a delete-pending file disappears once our handle closes.
        if matches!(
            fs::metadata(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        ) {
            return Ok(SaveCheckOutcome::DiskConflict);
        }
    }

    Ok(SaveCheckOutcome::Saved)
}

fn handle_still_linked_at_path(file: &fs::File, path: &Path) -> anyhow::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let fd_meta = file
            .metadata()
            .with_context(|| format!("failed to stat open handle for {}", path.display()))?;
        if fd_meta.nlink() == 0 {
            return Ok(false);
        }
        match fs::metadata(path) {
            Ok(path_meta) => {
                Ok(path_meta.dev() == fd_meta.dev() && path_meta.ino() == fd_meta.ino())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err)
                .with_context(|| format!("failed to stat {} during checked save", path.display())),
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
        const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;

        let Some(fd_id) = windows_file_identity(file)? else {
            return Ok(false);
        };
        let path_file = match fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_ALL)
            .open(path)
        {
            Ok(f) => f,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                return Ok(false);
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect {} during checked save", path.display())
                });
            }
        };
        let Some(path_id) = windows_file_identity(&path_file)? else {
            return Ok(false);
        };
        Ok(path_id == fd_id)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Ok(path.exists())
    }
}

#[cfg(windows)]
fn windows_file_identity(file: &fs::File) -> anyhow::Result<Option<(u32, u32, u32)>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let raw = file.as_raw_handle();
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    // SAFETY: `raw` is a valid Win32 file handle owned by `file` and `info` is plain C data.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(raw, &mut info) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .context("GetFileInformationByHandle failed during checked save");
    }
    if info.nNumberOfLinks == 0 {
        return Ok(None);
    }
    Ok(Some((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    )))
}

/// Strips the Windows extended-length verbatim path prefix (`\\?\` or `\\?\UNC\`)
/// returned by `std::fs::canonicalize` on Windows so shells like PowerShell and UI
/// path labels always receive standard filesystem paths.
pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

/// Canonicalizes a workspace path while stripping Windows `\\?\` verbatim prefixes.
pub fn canonicalize_workspace_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim_prefix(resolved)
}

/// Validates and resolves a workspace-relative path, rejecting absolute paths and `..` traversal.
pub fn resolve_workspace_rel_path(root: &Path, rel: &str) -> anyhow::Result<(String, PathBuf)> {
    let cleaned = rel.trim().replace('\\', "/");
    let cleaned = cleaned.trim_start_matches("./").trim_matches('/');
    if cleaned.is_empty() {
        bail!("path cannot be empty");
    }

    let rel_path = Path::new(cleaned);
    let mut parts = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(s) => {
                let text = s.to_string_lossy();
                if text == ".git" {
                    bail!("modifying .git internals is not allowed");
                }
                if text
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
                    || text.ends_with('.')
                    || text.ends_with(' ')
                {
                    bail!("invalid name: {text}");
                }
                parts.push(text.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path must stay inside workspace: {rel}");
            }
        }
    }

    if parts.is_empty() {
        bail!("path cannot be empty");
    }

    let normalized = parts.join("/");
    Ok((normalized.clone(), root.join(&normalized)))
}

pub fn create_file_in_workspace(root: &Path, rel: &str) -> anyhow::Result<String> {
    let (norm, full) = resolve_workspace_rel_path(root, rel)?;
    if full.exists() {
        bail!("already exists: {norm}");
    }
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory for {norm}"))?;
    }
    fs::write(&full, "").with_context(|| format!("failed to create file {norm}"))?;
    Ok(norm)
}

pub fn create_dir_in_workspace(root: &Path, rel: &str) -> anyhow::Result<String> {
    let (norm, full) = resolve_workspace_rel_path(root, rel)?;
    if full.exists() {
        bail!("already exists: {norm}");
    }
    fs::create_dir_all(&full).with_context(|| format!("failed to create folder {norm}"))?;
    Ok(norm)
}

pub fn rename_in_workspace(root: &Path, old_rel: &str, new_rel: &str) -> anyhow::Result<String> {
    let (old_norm, old_full) = resolve_workspace_rel_path(root, old_rel)?;
    let (new_norm, new_full) = resolve_workspace_rel_path(root, new_rel)?;
    if !old_full.exists() {
        bail!("not found: {old_norm}");
    }
    if old_norm == new_norm {
        return Ok(new_norm);
    }
    if new_full.exists() {
        bail!("destination already exists: {new_norm}");
    }
    if let Some(parent) = new_full.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory for {new_norm}"))?;
    }
    fs::rename(&old_full, &new_full)
        .with_context(|| format!("failed to rename {old_norm} to {new_norm}"))?;
    Ok(new_norm)
}

/// Recycle the selected entry. Unsupported volumes must leave it in place.
pub fn delete_in_workspace(root: &Path, rel: &str) -> anyhow::Result<String> {
    let (norm, full) = resolve_workspace_rel_path(root, rel)?;
    if norm != rel.replace('\\', "/") {
        bail!("the selected path changed during normalization: {rel}");
    }
    // Resolve the parent only: deleting a symlink must recycle the link itself.
    let parent = full
        .parent()
        .context("missing parent directory")?
        .canonicalize()?;
    if !parent.starts_with(root.canonicalize()?) {
        bail!("path must stay inside workspace: {rel}");
    }
    trash::delete(&full).with_context(|| format!("could not move {norm} to the trash"))?;
    Ok(norm)
}

fn insert_dir(root: &mut DirNode, rel: &str) {
    let mut current = root;
    for dir in rel.split('/').filter(|s| !s.is_empty()) {
        current = current.dirs.entry(dir.to_string()).or_default();
    }
}

fn insert_path(root: &mut DirNode, rel: &str) {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.is_empty() {
        return;
    }
    let mut current = root;
    for dir in &parts[..parts.len() - 1] {
        current = current.dirs.entry((*dir).to_string()).or_default();
    }
    current.files.push(parts[parts.len() - 1].to_string());
}

fn compare_tree_file_names(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

fn flatten_dir(node: &DirNode, prefix: &str, depth: usize, out: &mut Vec<FileEntry>) {
    for (dir_name, child) in &node.dirs {
        let rel = if prefix.is_empty() {
            dir_name.clone()
        } else {
            format!("{prefix}/{dir_name}")
        };
        out.push(FileEntry {
            relative_path: rel.clone(),
            name: dir_name.clone(),
            depth,
            is_dir: true,
            extension: None,
        });
        flatten_dir(child, &rel, depth + 1, out);
    }

    let mut files = node.files.clone();
    files.sort_by(|a, b| compare_tree_file_names(a, b));

    for file_name in files {
        let rel = if prefix.is_empty() {
            file_name.clone()
        } else {
            format!("{prefix}/{file_name}")
        };
        let extension = Path::new(&file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        out.push(FileEntry {
            relative_path: rel,
            name: file_name,
            depth,
            is_dir: false,
            extension,
        });
    }
}

pub fn normalize_rel_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Maps a file path to a GPUI Kit Tree-sitter language identifier.
pub fn language_from_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        Some("rs") => "rust",
        Some("ts") => "typescript",
        Some("tsx") => "tsx",
        Some("js" | "mjs" | "cjs" | "jsx") => "javascript",
        Some("json" | "jsonc") => "json",
        Some("toml") => "toml",
        Some("md" | "markdown" | "mdx") => "markdown",
        Some("py" | "pyi") => "python",
        Some("go") => "go",
        Some("c" | "h") => "c",
        Some("cc" | "cpp" | "cxx" | "hpp" | "hh") => "cpp",
        Some("java") => "java",
        Some("cs") => "csharp",
        Some("rb") => "ruby",
        Some("php") => "php",
        Some("swift") => "swift",
        Some("kt" | "kts") => "kotlin",
        Some("zig") => "zig",
        Some("lua") => "lua",
        Some("sql") => "sql",
        Some("html" | "htm" | "vue" | "svelte") => "html",
        Some("xml" | "svg") => "xml",
        Some("css" | "scss" | "less") => "css",
        Some("sh" | "bash" | "zsh") => "bash",
        Some("ps1" | "psm1" | "psd1") => "powershell",
        Some("yaml" | "yml") => "yaml",
        Some("diff" | "patch") => "diff",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ove_files_{tag}_{}_{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builds_sorted_tree_including_empty_dirs() {
        let dir = make_temp_dir("tree");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("empty_folder/nested_empty")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        let index = ProjectIndex::build(&dir, 1000);
        assert_eq!(index.file_paths, vec!["Cargo.toml", "src/main.rs"]);
        assert!(
            index
                .tree
                .iter()
                .any(|e| e.is_dir && e.relative_path == "empty_folder")
        );
        assert!(
            index
                .tree
                .iter()
                .any(|e| e.is_dir && e.relative_path == "empty_folder/nested_empty")
        );
        assert!(
            !index
                .tree
                .iter()
                .any(|e| e.relative_path.starts_with(".git"))
        );
        assert_eq!(language_from_path("src/main.rs"), "rust");
        assert_eq!(language_from_path("cmd/app.go"), "go");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn created_paths_appear_in_the_same_order_as_a_full_scan() {
        let root = make_temp_dir("create_tree");
        fs::create_dir_all(root.join("src/replace")).unwrap();
        fs::write(root.join("src/replace/old.txt"), "").unwrap();
        fs::write(root.join("src/old.rs"), "").unwrap();
        fs::write(root.join("root.txt"), "").unwrap();
        let mut index = ProjectIndex::build(&root, 1000);

        let file = create_file_in_workspace(&root, "src/Alpha.RS").unwrap();
        index.insert_created_tree_path(&file, false);
        let folder = create_dir_in_workspace(&root, "nested/empty").unwrap();
        index.insert_created_tree_path(&folder, true);
        let nested = create_file_in_workspace(&root, "src/missing/created.txt").unwrap();
        index.insert_created_tree_path(&nested, false);
        index.insert_created_tree_path(&nested, false);

        fs::remove_dir_all(root.join("src/replace")).unwrap();
        let replaced = create_file_in_workspace(&root, "src/replace").unwrap();
        index.insert_created_tree_path(&replaced, false);
        let hidden = create_dir_in_workspace(&root, "target/new").unwrap();
        index.insert_created_tree_path(&hidden, true);

        assert_eq!(index.tree, ProjectIndex::build(&root, 1000).tree);
        assert!(!index.file_paths.contains(&file));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn guards_binary_and_oversized_files_and_detects_eol() {
        let dir = make_temp_dir("guard");
        let lf_path = dir.join("lf.rs");
        let crlf_path = dir.join("crlf.rs");
        let bin_path = dir.join("img.bin");
        let big_path = dir.join("big.txt");

        fs::write(&lf_path, "fn a() {}\nfn b() {}\n").unwrap();
        fs::write(&crlf_path, "fn a() {}\r\nfn b() {}\r\n").unwrap();
        fs::write(&bin_path, b"\x89PNG\r\n\x1a\n\x00\x00\x00IHDR").unwrap();
        fs::write(&big_path, vec![b'a'; 2048]).unwrap();

        assert_eq!(
            read_code_file(&lf_path).unwrap(),
            FileOpenResult::Text {
                content: "fn a() {}\nfn b() {}\n".into(),
                eol: LineEnding::Lf,
            }
        );
        assert_eq!(
            read_code_file(&crlf_path).unwrap(),
            FileOpenResult::Text {
                content: "fn a() {}\r\nfn b() {}\r\n".into(),
                eol: LineEnding::Crlf,
            }
        );
        assert!(matches!(
            read_code_file(&bin_path).unwrap(),
            FileOpenResult::Binary { .. }
        ));
        assert!(matches!(
            read_code_file_with_limit(&big_path, 1024).unwrap(),
            FileOpenResult::TooLarge {
                size_bytes: 2048,
                limit_bytes: 1024
            }
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_crud_helpers_work_and_block_traversal() {
        let dir = make_temp_dir("crud");

        assert!(create_file_in_workspace(&dir, "../escape.rs").is_err());
        assert!(create_file_in_workspace(&dir, ".git/config").is_err());
        assert!(create_file_in_workspace(&dir, "bad:name.rs").is_err());
        assert!(create_file_in_workspace(&dir, "bad?.rs").is_err());
        assert!(create_file_in_workspace(&dir, "   ").is_err());

        assert_eq!(create_dir_in_workspace(&dir, "notes").unwrap(), "notes");
        assert!(dir.join("notes").is_dir());
        assert!(create_dir_in_workspace(&dir, "notes").is_err());

        assert_eq!(
            create_file_in_workspace(&dir, "notes/todo.md").unwrap(),
            "notes/todo.md"
        );
        assert!(dir.join("notes/todo.md").is_file());
        assert!(create_file_in_workspace(&dir, "notes/todo.md").is_err());

        assert_eq!(
            rename_in_workspace(&dir, "notes/todo.md", "notes/done.md").unwrap(),
            "notes/done.md"
        );
        assert!(!dir.join("notes/todo.md").exists());
        assert!(dir.join("notes/done.md").is_file());

        assert!(delete_in_workspace(&dir, "../notes").is_err());
        assert!(delete_in_workspace(&dir, ".git/config").is_err());
        assert!(delete_in_workspace(&dir, " notes").is_err());
        assert!(dir.join("notes/done.md").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn delete_recycles_files_and_folders() {
        // Give the child its own trash without mutating the parallel test process's environment.
        if std::env::var_os("OVE_TEST_TRASH_CHILD").is_none() {
            let dir = make_temp_dir("trash");
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "files::tests::delete_recycles_files_and_folders"])
                .env("OVE_TEST_TRASH_CHILD", "1")
                .env("XDG_DATA_HOME", &dir)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert_eq!(fs::read(dir.join("Trash/files/a.rs")).unwrap(), b"file");
            assert_eq!(
                fs::read(dir.join("Trash/files/notes/b.rs")).unwrap(),
                b"folder"
            );
            fs::remove_dir_all(dir).unwrap();
            return;
        }
        let root = make_temp_dir("recycle");
        fs::create_dir(root.join("notes")).unwrap();
        fs::write(root.join("a.rs"), b"file").unwrap();
        fs::write(root.join("notes/b.rs"), b"folder").unwrap();
        delete_in_workspace(&root, "a.rs").unwrap();
        delete_in_workspace(&root, "notes").unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn save_code_file_checked_refuses_overwrite_on_external_disk_change() {
        let dir = make_temp_dir("save_guard");
        let file = dir.join("sample.rs");
        fs::write(&file, "v1\n").unwrap();

        // Clean save when disk matches snapshot succeeds.
        assert_eq!(
            save_code_file_checked(&file, "v2_editor\n", "v1\n", false).unwrap(),
            SaveCheckOutcome::Saved
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "v2_editor\n");

        // External tool writes to disk while editor still holds snapshot "v2_editor\n".
        fs::write(&file, "v3_external\n").unwrap();

        // Normal Ctrl+S MUST NOT clobber external write.
        assert_eq!(
            save_code_file_checked(&file, "v3_editor\n", "v2_editor\n", false).unwrap(),
            SaveCheckOutcome::DiskConflict
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "v3_external\n");

        // Explicit forced overwrite writes through.
        assert_eq!(
            save_code_file_checked(&file, "v3_editor\n", "v2_editor\n", true).unwrap(),
            SaveCheckOutcome::Saved
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "v3_editor\n");

        // External deletion MUST report DiskConflict and MUST NOT recreate the deleted file
        // on non-force saves (auto-save or Ctrl+S).
        fs::remove_file(&file).unwrap();
        assert_eq!(
            save_code_file_checked(&file, "v4_editor\n", "v3_editor\n", false).unwrap(),
            SaveCheckOutcome::DiskConflict
        );
        assert!(
            !file.exists(),
            "non-force save must not recreate deleted file"
        );

        // Explicit forced overwrite (Overwrite Disk) recreates even if parent dir was removed.
        let nested = dir.join("removed_sub").join("nested.rs");
        assert_eq!(
            save_code_file_checked(&nested, "v1\n", "v0\n", false).unwrap(),
            SaveCheckOutcome::DiskConflict
        );
        assert!(!nested.exists());
        assert_eq!(
            save_code_file_checked(&nested, "v1\n", "v0\n", true).unwrap(),
            SaveCheckOutcome::Saved
        );
        assert_eq!(fs::read_to_string(&nested).unwrap(), "v1\n");

        // Race tests (Unix): POSIX allows unlinking or atomically replacing an open file;
        // checked save MUST detect the inode/link change, return DiskConflict, and never recreate
        // a deleted file or overwrite a replacement.
        #[cfg(unix)]
        {
            let race_del = dir.join("race_deleted.rs");
            fs::write(&race_del, "v1\n").unwrap();
            let race_del_hook = race_del.clone();
            assert_eq!(
                save_code_file_checked_inner(&race_del, "v2_editor\n", "v1\n", false, move || {
                    fs::remove_file(&race_del_hook).unwrap();
                })
                .unwrap(),
                SaveCheckOutcome::DiskConflict
            );
            assert!(
                !race_del.exists(),
                "file deleted between read and write must never be recreated"
            );

            let race_rep = dir.join("race_replaced.rs");
            fs::write(&race_rep, "v1\n").unwrap();
            let race_rep_hook = race_rep.clone();
            assert_eq!(
                save_code_file_checked_inner(&race_rep, "v2_editor\n", "v1\n", false, move || {
                    fs::remove_file(&race_rep_hook).unwrap();
                    fs::write(&race_rep_hook, "v_replaced_external\n").unwrap();
                })
                .unwrap(),
                SaveCheckOutcome::DiskConflict
            );
            assert_eq!(
                fs::read_to_string(&race_rep).unwrap(),
                "v_replaced_external\n"
            );
        }

        // Race tests (Windows):
        // 1. Checked save opens with `FILE_SHARE_READ` only, blocking mid-save external delete,
        //    move-and-replace, and concurrent overwrite while still permitting readers.
        // 2. Even if an open handle did allow rename/delete (e.g., non-locking redirector),
        //    `handle_still_linked_at_path` compares Win32 `(volume, file_index)` and reports false
        //    instead of misreporting Saved.
        #[cfg(windows)]
        {
            let race_win = dir.join("race_win_locked.rs");
            let moved_away = dir.join("race_win_moved.rs");
            fs::write(&race_win, "v1\n").unwrap();
            let race_win_hook = race_win.clone();
            let moved_away_hook = moved_away.clone();
            assert_eq!(
                save_code_file_checked_inner(&race_win, "v2_editor\n", "v1\n", false, move || {
                    assert!(
                        fs::remove_file(&race_win_hook).is_err(),
                        "mid-save delete must be blocked by FILE_SHARE_READ"
                    );
                    assert!(
                        fs::rename(&race_win_hook, &moved_away_hook).is_err(),
                        "mid-save move must be blocked by FILE_SHARE_READ"
                    );
                    assert!(
                        fs::write(&race_win_hook, "v_external\n").is_err(),
                        "mid-save overwrite must be blocked by FILE_SHARE_READ"
                    );
                    assert_eq!(fs::read_to_string(&race_win_hook).unwrap(), "v1\n");
                })
                .unwrap(),
                SaveCheckOutcome::Saved
            );
            assert_eq!(fs::read_to_string(&race_win).unwrap(), "v2_editor\n");
            assert!(!moved_away.exists());

            // Defense-in-depth: verify `handle_still_linked_at_path` detects move+replace on Windows.
            let rep_win = dir.join("race_win_replaced.rs");
            let rep_moved = dir.join("race_win_replaced_old.rs");
            fs::write(&rep_win, "v1\n").unwrap();
            let old_handle = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&rep_win)
                .unwrap();
            assert!(handle_still_linked_at_path(&old_handle, &rep_win).unwrap());
            fs::rename(&rep_win, &rep_moved).unwrap();
            fs::write(&rep_win, "v_replaced_external\n").unwrap();
            assert!(
                !handle_still_linked_at_path(&old_handle, &rep_win).unwrap(),
                "handle to moved-away file must NOT match replacement file at original path"
            );
            drop(old_handle);

            // Also verify delete-pending handle is detected as unlinked.
            let del_win = dir.join("race_win_del_pending.rs");
            fs::write(&del_win, "v1\n").unwrap();
            let del_handle = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&del_win)
                .unwrap();
            fs::remove_file(&del_win).unwrap();
            assert!(
                !handle_still_linked_at_path(&del_handle, &del_win).unwrap(),
                "delete-pending file handle must NOT report as still linked"
            );
            drop(del_handle);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_windows_verbatim_path_prefixes() {
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\dev\project")),
            PathBuf::from(r"C:\Users\dev\project")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\repo")),
            PathBuf::from(r"\\server\share\repo")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from("/home/dev/project")),
            PathBuf::from("/home/dev/project")
        );
    }

    #[test]
    fn line_ending_apply_preserves_target_eol_without_doubling_cr() {
        assert_eq!(LineEnding::detect("a\nb\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\r\n"), LineEnding::Crlf);
        assert_eq!(LineEnding::detect("a\r\nb\nc\r\n"), LineEnding::Mixed);
        assert_eq!(LineEnding::detect("single"), LineEnding::Lf);

        assert_eq!(LineEnding::Crlf.apply("a\r\nb\nc\r\n"), "a\r\nb\r\nc\r\n");
        assert_eq!(LineEnding::Lf.apply("a\r\nb\nc\n"), "a\nb\nc\n");
        assert_eq!(LineEnding::Mixed.apply("a\r\nb\nc\r\n"), "a\r\nb\nc\r\n");
        assert_eq!(LineEnding::Crlf.apply("single"), "single");

        // End-to-end check: reading and saving a mixed LF/CRLF file keeps original LF intact.
        let dir = make_temp_dir("mixed_eol");
        let path = dir.join("mixed.txt");
        let original = "crlf-line\r\nlf-line\ncrlf-end\r\n";
        fs::write(&path, original).unwrap();
        let FileOpenResult::Text { content, eol } = read_code_file(&path).unwrap() else {
            panic!("expected text");
        };
        assert_eq!(eol, LineEnding::Mixed);
        let to_save = eol.apply(&content);
        assert_eq!(to_save, original);
        assert_eq!(
            save_code_file_checked(&path, &to_save, &content, false).unwrap(),
            SaveCheckOutcome::Saved
        );
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logical_line_end_col_and_indent_handles_spaces_tabs_crlf_cjk_and_emoji() {
        // Space-indented CRLF lines + CJK + 4-byte emoji (1 Unicode scalar char each)
        let text = "fn main() {\r\n    let s = \"你好🚀\";\r\n\t\treturn;\r\n}";
        assert_eq!(
            logical_line_end_col_and_indent(text, 0),
            (11, String::new())
        );
        assert_eq!(
            logical_line_end_col_and_indent(text, 1),
            (18, "    ".to_string())
        );
        assert_eq!(
            logical_line_end_col_and_indent(text, 2),
            (9, "\t\t".to_string())
        );
        assert_eq!(logical_line_end_col_and_indent(text, 3), (1, String::new()));
        assert_eq!(logical_line_end_col_and_indent("", 0), (0, String::new()));
    }

    #[test]
    fn identifies_transient_file_lock_errors_for_auto_save_retry() {
        assert!(is_windows_transient_lock_code(
            WIN32_ERROR_SHARING_VIOLATION
        ));
        assert!(is_windows_transient_lock_code(WIN32_ERROR_LOCK_VIOLATION));
        assert!(!is_windows_transient_lock_code(5)); // ERROR_ACCESS_DENIED
        assert!(!is_windows_transient_lock_code(2)); // ERROR_FILE_NOT_FOUND

        let would_block: anyhow::Result<()> =
            Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "busy"))
                .context("failed to open file for checked save");
        assert!(is_transient_file_lock_error(&would_block.unwrap_err()));

        let denied: anyhow::Result<()> = Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "read-only",
        ))
        .context("failed to open file for checked save");
        assert!(!is_transient_file_lock_error(&denied.unwrap_err()));

        #[cfg(windows)]
        {
            let dir = make_temp_dir("checked_save_lock_retry");
            let file = dir.join("busy.rs");
            fs::write(&file, "v1\n").unwrap();

            // External writer holding a write handle causes a transient sharing violation.
            let external_writer = fs::OpenOptions::new().write(true).open(&file).unwrap();
            let err = save_code_file_checked(&file, "v2\n", "v1\n", false).unwrap_err();
            assert!(
                is_transient_file_lock_error(&err),
                "expected transient sharing violation, got: {err:#}"
            );

            // Once released, the subsequent checked save succeeds immediately.
            drop(external_writer);
            assert_eq!(
                save_code_file_checked(&file, "v2\n", "v1\n", false).unwrap(),
                SaveCheckOutcome::Saved
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), "v2\n");
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
