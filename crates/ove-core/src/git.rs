use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};
use similar::{ChangeTag, TextDiff};

use crate::files::{FileOpenResult, LineEnding, MAX_EDITABLE_FILE_BYTES, read_code_file};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl FileChangeKind {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFileStat {
    pub path: String,
    pub kind: FileChangeKind,
    pub staged: bool,
    pub unstaged: bool,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitDiffSummary {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub branches: Vec<String>,
    pub files: Vec<GitFileStat>,
    pub total_added: usize,
    pub total_removed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    HunkHeader,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[cfg(any(target_os = "windows", test))]
fn wsl_git_path(path: &str) -> Option<(&str, String)> {
    let unc = path
        .strip_prefix(r"\\")
        .or_else(|| path.strip_prefix("//"))?;
    let mut parts = unc.split(['\\', '/']);
    let mut host = parts.next()?;
    if host == "?" {
        if !parts.next()?.eq_ignore_ascii_case("UNC") {
            return None;
        }
        host = parts.next()?;
    }
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }

    let distro = parts.next().filter(|name| !name.is_empty())?;
    let directory = parts
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    Some((distro, format!("/{directory}")))
}

fn git_command(root: &Path) -> Command {
    #[cfg(target_os = "windows")]
    let wsl = root.to_str().and_then(wsl_git_path);
    #[cfg(target_os = "windows")]
    let (mut cmd, git_root) = match &wsl {
        Some((distro, directory)) => {
            let mut cmd = Command::new("wsl.exe");
            cmd.args(["--distribution", *distro, "--exec", "git"]);
            (cmd, Path::new(directory))
        }
        None => (Command::new("git"), root),
    };
    #[cfg(not(target_os = "windows"))]
    let (mut cmd, git_root) = (Command::new("git"), root);

    cmd.args([
        "--literal-pathspecs",
        "-c",
        "core.quotepath=false",
        "-c",
        "diff.suppressBlankEmpty=false",
    ])
    .arg("-C")
    .arg(git_root);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_git_checked(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = git_command(root)
        .args(args)
        .output()
        .with_context(|| format!("failed to run git {:?}", args))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("{detail}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_worktree_prefix(root: &Path) -> Option<String> {
    let output = git_command(root)
        .args(["rev-parse", "--is-inside-work-tree", "--show-prefix"])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (inside, prefix) = stdout.split_once('\n')?;
    (inside.trim_end() == "true").then(|| prefix.trim_end_matches(['\r', '\n']).to_owned())
}

/// Computes the Git status snapshot for the open workspace.
pub fn collect_git_summary(root: &Path) -> GitDiffSummary {
    let Some(prefix) = git_worktree_prefix(root) else {
        return GitDiffSummary::default();
    };

    let branch = run_git_checked(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok();

    let branches = git_list_branches(root);

    // `-z` emits NUL-terminated raw UTF-8 paths without octal C-escaping (`core.quotepath`),
    // ensuring CJK/non-ASCII filenames, spaces, and renames parse unambiguously.
    let status_out = git_command(root)
        .args(["status", "--porcelain=v1", "-z", "-uall", "--", "."])
        .output();

    let Ok(status_out) = status_out else {
        return GitDiffSummary {
            is_git_repo: true,
            branch,
            branches,
            ..Default::default()
        };
    };

    let mut entries: BTreeMap<String, GitFileStat> = BTreeMap::new();
    let mut records = status_out
        .stdout
        .split(|&b| b == 0)
        .filter(|rec| !rec.is_empty());

    while let Some(rec) = records.next() {
        if rec.len() < 4 || rec[2] != b' ' {
            continue;
        }
        let x = rec[0] as char;
        let y = rec[1] as char;
        let repository_path = String::from_utf8_lossy(&rec[3..]);

        // In porcelain v1 `-z`, rename/copy records are followed by an extra NUL-terminated
        // original source path (`XY <new>\0<orig>\0`) which must be consumed.
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _orig_path = records.next();
        }
        let Some(path) = repository_path.strip_prefix(&prefix) else {
            continue;
        };
        let path = path.to_owned();

        let staged = x != ' ' && x != '?';
        let unstaged = y != ' ' || (x == '?' && y == '?');
        let kind = match (x, y) {
            ('?', '?') => FileChangeKind::Added,
            ('D', _) | (_, 'D') => FileChangeKind::Deleted,
            ('R', _) | (_, 'R') => FileChangeKind::Renamed,
            ('A', _) | (_, 'A') => FileChangeKind::Added,
            _ => FileChangeKind::Modified,
        };

        entries.insert(
            path.clone(),
            GitFileStat {
                path,
                kind,
                staged,
                unstaged,
                added: 0,
                removed: 0,
            },
        );
    }

    // Populate added/removed line counts against HEAD (or staged/unstaged when HEAD is unborn).
    let numstat = git_command(root)
        .args(["diff", "HEAD", "--relative", "--numstat", "-z", "--", "."])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .or_else(|| {
            git_command(root)
                .args(["diff", "--relative", "--numstat", "-z", "--", "."])
                .output()
                .ok()
                .filter(|o| o.status.success())
        });

    if let Some(out) = numstat {
        apply_numstat_z(&out.stdout, &mut entries);
    }

    // Count lines for untracked / newly added text files with 0 recorded numstat.
    for entry in entries.values_mut() {
        if entry.kind == FileChangeKind::Added && entry.added == 0 && entry.removed == 0 {
            let full_path = root.join(&entry.path);
            if std::fs::symlink_metadata(&full_path).is_ok_and(|m| m.file_type().is_symlink()) {
                if let Ok(target) = std::fs::read_link(&full_path) {
                    entry.added = target.to_string_lossy().lines().count();
                }
            } else if let Ok(FileOpenResult::Text { content, .. }) = read_code_file(&full_path) {
                entry.added = content.lines().count();
            }
        }
    }

    let files: Vec<GitFileStat> = entries.into_values().collect();
    let total_added = files.iter().map(|f| f.added).sum();
    let total_removed = files.iter().map(|f| f.removed).sum();

    GitDiffSummary {
        is_git_repo: true,
        branch,
        branches,
        files,
        total_added,
        total_removed,
    }
}

pub fn git_stage_file(root: &Path, rel_path: &str) -> anyhow::Result<()> {
    let _ = run_git_checked(root, &["add", "--", rel_path])?;
    Ok(())
}

pub fn git_unstage_file(root: &Path, rel_path: &str) -> anyhow::Result<()> {
    if run_git_checked(root, &["reset", "HEAD", "--", rel_path]).is_ok() {
        return Ok(());
    }
    let _ = run_git_checked(root, &["rm", "--cached", "--", rel_path])?;
    Ok(())
}

pub fn git_stage_all(root: &Path) -> anyhow::Result<()> {
    let _ = run_git_checked(root, &["add", "-A", "--", "."])?;
    Ok(())
}

pub fn git_unstage_all(root: &Path) -> anyhow::Result<()> {
    if run_git_checked(root, &["reset", "HEAD", "--", "."]).is_ok() {
        return Ok(());
    }
    let _ = run_git_checked(root, &["rm", "--cached", "-r", "."])?;
    Ok(())
}

pub fn git_commit(root: &Path, message: &str) -> anyhow::Result<String> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        bail!("commit message cannot be empty");
    }
    if let Some(prefix) = git_worktree_prefix(root)
        && !prefix.is_empty()
    {
        let staged = git_command(root)
            .args([
                "diff",
                "--cached",
                "--no-relative",
                "--no-renames",
                "--name-only",
                "-z",
            ])
            .output()
            .context("failed to inspect staged changes")?;
        if !staged.status.success() {
            bail!("{}", String::from_utf8_lossy(&staged.stderr).trim());
        }
        if staged
            .stdout
            .split(|&b| b == 0)
            .any(|path| !path.is_empty() && !path.starts_with(prefix.as_bytes()))
        {
            bail!(
                "Staged changes exist outside the open folder. Open the repository root to commit."
            );
        }
    }
    let out = run_git_checked(root, &["commit", "-m", trimmed])?;
    Ok(out.lines().next().unwrap_or("Committed").to_string())
}

pub fn git_list_branches(root: &Path) -> Vec<String> {
    git_command(root)
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn git_checkout_branch(root: &Path, branch: &str) -> anyhow::Result<()> {
    let _ = run_git_checked(root, &["checkout", branch])?;
    Ok(())
}

pub fn git_init(root: &Path) -> anyhow::Result<()> {
    if git_worktree_prefix(root).is_none() {
        run_git_checked(root, &["init", "--quiet"])?;
    }
    Ok(())
}

pub fn git_create_branch(root: &Path, branch: &str) -> anyhow::Result<()> {
    run_git_checked(root, &["switch", "-c", branch])?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitSummary {
    pub short_id: String,
    pub subject: String,
}

pub fn git_history(root: &Path) -> anyhow::Result<Vec<GitCommitSummary>> {
    if run_git_checked(root, &["rev-parse", "--verify", "HEAD"]).is_err() {
        if git_worktree_prefix(root).is_some() {
            return Ok(Vec::new());
        }
        bail!("Open a Git repository to view its history.");
    }

    let log = run_git_checked(root, &["log", "-z", "-n", "50", "--format=%h%x00%s"])?;
    let mut fields = log.split_terminator('\0');
    let mut commits = Vec::new();
    while let (Some(id), Some(subject)) = (fields.next(), fields.next()) {
        commits.push(GitCommitSummary {
            short_id: id.to_owned(),
            subject: subject.to_owned(),
        });
    }
    Ok(commits)
}

pub fn git_pull(root: &Path) -> anyhow::Result<()> {
    run_git_checked(root, &["pull", "--ff-only", "--no-rebase"])?;
    Ok(())
}

pub fn git_push(root: &Path) -> anyhow::Result<()> {
    let branch = run_git_checked(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .context("Switch to a branch before pushing.")?;
    run_git_checked(root, &["rev-parse", "--verify", "HEAD"])
        .context("Create a commit before pushing.")?;

    let remote = run_git_checked(
        root,
        &["config", "--get", &format!("branch.{branch}.remote")],
    );
    let target = run_git_checked(
        root,
        &["config", "--get", &format!("branch.{branch}.merge")],
    );
    if let (Ok(remote), Ok(target)) = (remote, target)
        && !remote.is_empty()
        && target.starts_with("refs/heads/")
    {
        run_git_checked(root, &["push", "--", &remote, &format!("HEAD:{target}")])?;
        return Ok(());
    }

    let remotes = run_git_checked(root, &["remote"])?;
    let mut names = remotes.lines();
    let remote = if names.clone().any(|name| name == "origin") {
        "origin"
    } else {
        match (names.next(), names.next()) {
            (Some(only), None) => only,
            (Some(_), Some(_)) => {
                bail!("Set an upstream for this branch in the terminal before pushing.")
            }
            (None, _) => bail!("Add a Git remote in the terminal before pushing."),
        }
    };
    let refspec = format!("HEAD:refs/heads/{branch}");
    run_git_checked(root, &["push", "--set-upstream", "--", remote, &refspec])?;
    Ok(())
}

fn apply_numstat_z(stdout: &[u8], entries: &mut BTreeMap<String, GitFileStat>) {
    let mut parts = stdout.split(|&b| b == 0);
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(rec);
        let mut cols = text.splitn(3, '\t');
        let (Some(a), Some(r), Some(p)) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let added = a.parse::<usize>().unwrap_or(0);
        let removed = r.parse::<usize>().unwrap_or(0);

        // For renames/copies in `--numstat -z`, git emits `<added>\t<removed>\t\0<old>\0<new>\0`.
        let path = if p.is_empty() {
            let _old = parts.next();
            let Some(new_bytes) = parts.next() else {
                continue;
            };
            String::from_utf8_lossy(new_bytes).into_owned()
        } else {
            p.to_string()
        };

        if let Some(entry) = entries.get_mut(&path) {
            entry.added = added;
            entry.removed = removed;
        }
    }
}

/// Loads `HEAD:<rel_path>` for line-by-line diffing; returns empty string for new files.
pub fn read_git_head_file(root: &Path, rel_path: &str) -> String {
    match read_git_head_text_file(root, rel_path) {
        FileOpenResult::Text { content, .. } => content,
        _ => String::new(),
    }
}

/// Loads `HEAD:<rel_path>` with binary and size protection so binary Git objects never
/// produce bogus or garbled line diffs.
pub fn read_git_head_text_file(root: &Path, rel_path: &str) -> FileOpenResult {
    let git_path = rel_path.replace('\\', "/");
    let spec = format!("HEAD:./{git_path}");
    let Some(out) = git_command(root)
        .args(["show", &spec])
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        return FileOpenResult::Text {
            content: String::new(),
            eol: LineEnding::Lf,
        };
    };

    let bytes = out.stdout;
    let size_bytes = bytes.len() as u64;
    if size_bytes > MAX_EDITABLE_FILE_BYTES {
        return FileOpenResult::TooLarge {
            size_bytes,
            limit_bytes: MAX_EDITABLE_FILE_BYTES,
        };
    }
    let probe_len = bytes.len().min(8192);
    if bytes[..probe_len].contains(&0) {
        return FileOpenResult::Binary { size_bytes };
    }
    match String::from_utf8(bytes) {
        Ok(content) => {
            let eol = LineEnding::detect(&content);
            FileOpenResult::Text { content, eol }
        }
        Err(_) => FileOpenResult::Binary { size_bytes },
    }
}

/// Outcome of loading a Git working-tree line diff using the repository's own Git patch rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPatchResult {
    Lines {
        lines: Vec<DiffLine>,
        added: usize,
        removed: usize,
    },
    Binary,
    TooLarge {
        size_bytes: u64,
        limit_bytes: u64,
    },
}

fn find_rename_source_in_head(root: &Path, git_path: &str) -> Option<String> {
    let out = git_command(root)
        .args([
            "diff",
            "HEAD",
            "--relative",
            "-M",
            "--diff-filter=R",
            "--name-status",
            "-z",
            "--",
            ".",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let mut parts = out.stdout.split(|&b| b == 0).filter(|p| !p.is_empty());
    while let Some(status) = parts.next() {
        let status_str = String::from_utf8_lossy(status);
        if status_str.starts_with('R') {
            let old_path = parts
                .next()
                .map(|b| String::from_utf8_lossy(b).into_owned())?;
            let new_path = parts
                .next()
                .map(|b| String::from_utf8_lossy(b).into_owned())?;
            if new_path == git_path {
                return Some(old_path);
            }
        } else {
            let _ = parts.next();
        }
    }
    None
}

fn git_object_size(root: &Path, spec: &str) -> Option<u64> {
    git_command(root)
        .args(["cat-file", "-s", spec])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u64>()
                .ok()
        })
}

/// Reads the line-by-line diff for `rel_path` using the exact same Git comparison range
/// (`HEAD` vs working tree, or index/untracked when `HEAD` is unborn) and repository
/// line-ending configuration (`core.autocrlf` / `.gitattributes`) as `collect_git_summary`.
pub fn read_git_working_diff(root: &Path, rel_path: &str) -> anyhow::Result<GitPatchResult> {
    let git_path = rel_path.replace('\\', "/");

    // Enforce the 5 MiB size guard for regular working-tree files before spawning `git diff`.
    // Use `symlink_metadata` so symlinks are never judged by their target file's size.
    if let Ok(meta) = std::fs::symlink_metadata(root.join(rel_path))
        && !meta.file_type().is_symlink()
        && meta.is_file()
        && meta.len() > MAX_EDITABLE_FILE_BYTES
    {
        return Ok(GitPatchResult::TooLarge {
            size_bytes: meta.len(),
            limit_bytes: MAX_EDITABLE_FILE_BYTES,
        });
    }

    let has_head = git_command(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .is_ok_and(|o| o.status.success());

    let rename_source = if has_head {
        find_rename_source_in_head(root, &git_path)
    } else {
        None
    };

    // Guard against >5 MiB HEAD or staged blobs (e.g. deleted or heavily truncated tracked files).
    let base_blob_spec = if has_head {
        let base_path = rename_source.as_deref().unwrap_or(&git_path);
        format!("HEAD:./{base_path}")
    } else {
        format!(":./{git_path}")
    };
    if let Some(blob_size) = git_object_size(root, &base_blob_spec)
        && blob_size > MAX_EDITABLE_FILE_BYTES
    {
        return Ok(GitPatchResult::TooLarge {
            size_bytes: blob_size,
            limit_bytes: MAX_EDITABLE_FILE_BYTES,
        });
    }

    let diff_out = if has_head {
        let mut cmd = git_command(root);
        cmd.args([
            "diff",
            "HEAD",
            "-M",
            "--unified=3",
            "--no-color",
            "--no-ext-diff",
            "--",
        ]);
        if let Some(old_path) = rename_source.as_deref() {
            cmd.arg(old_path);
        }
        cmd.arg(&git_path).output()
    } else {
        git_command(root)
            .args([
                "diff",
                "--unified=3",
                "--no-color",
                "--no-ext-diff",
                "--",
                &git_path,
            ])
            .output()
    };

    if let Ok(out) = diff_out
        && out.status.success()
        && !out.stdout.is_empty()
    {
        if out.stdout.len() as u64 > MAX_EDITABLE_FILE_BYTES {
            return Ok(GitPatchResult::TooLarge {
                size_bytes: out.stdout.len() as u64,
                limit_bytes: MAX_EDITABLE_FILE_BYTES,
            });
        }
        let mut parsed = parse_git_patch_bytes(&out.stdout);
        if let Some(old_path) = rename_source
            && let GitPatchResult::Lines { ref mut lines, .. } = parsed
        {
            lines.insert(
                0,
                DiffLine {
                    kind: DiffLineKind::HunkHeader,
                    old_line: None,
                    new_line: None,
                    text: format!("Renamed: {old_path} → {git_path}"),
                },
            );
        }
        return Ok(parsed);
    }

    // When HEAD is unborn, a newly staged file appears in `git diff --cached`.
    if !has_head
        && let Ok(cached_out) = git_command(root)
            .args([
                "diff",
                "--cached",
                "--unified=3",
                "--no-color",
                "--no-ext-diff",
                "--",
                &git_path,
            ])
            .output()
        && cached_out.status.success()
        && !cached_out.stdout.is_empty()
    {
        if cached_out.stdout.len() as u64 > MAX_EDITABLE_FILE_BYTES {
            return Ok(GitPatchResult::TooLarge {
                size_bytes: cached_out.stdout.len() as u64,
                limit_bytes: MAX_EDITABLE_FILE_BYTES,
            });
        }
        return Ok(parse_git_patch_bytes(&cached_out.stdout));
    }

    // Untracked files do not appear in `git diff HEAD`; render them as pure additions.
    let is_untracked = git_command(root)
        .args([
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
            &git_path,
        ])
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty());

    if is_untracked {
        let full_path = root.join(rel_path);
        if std::fs::symlink_metadata(&full_path).is_ok_and(|m| m.file_type().is_symlink()) {
            let target = std::fs::read_link(&full_path)?;
            let target_text = target.to_string_lossy();
            return Ok(added_text_patch(&target_text));
        }
        return match read_code_file(&full_path)? {
            FileOpenResult::Binary { .. } => Ok(GitPatchResult::Binary),
            FileOpenResult::TooLarge {
                size_bytes,
                limit_bytes,
            } => Ok(GitPatchResult::TooLarge {
                size_bytes,
                limit_bytes,
            }),
            FileOpenResult::Text { content, .. } => Ok(added_text_patch(&content)),
        };
    }

    Ok(GitPatchResult::Lines {
        lines: Vec::new(),
        added: 0,
        removed: 0,
    })
}

fn added_text_patch(content: &str) -> GitPatchResult {
    let raw_lines: Vec<&str> = content.lines().collect();
    let count = raw_lines.len();
    let mut lines = Vec::with_capacity(count + 1);
    if count > 0 {
        lines.push(DiffLine {
            kind: DiffLineKind::HunkHeader,
            old_line: None,
            new_line: None,
            text: format!("@@ -0,0 +1,{count} @@"),
        });
        for (idx, text) in raw_lines.into_iter().enumerate() {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(idx + 1),
                text: text.to_string(),
            });
        }
    }
    GitPatchResult::Lines {
        lines,
        added: count,
        removed: 0,
    }
}

/// Parses a `git diff --unified=N --no-color` stdout byte stream into `DiffLine` rows and counts.
pub fn parse_git_patch_bytes(stdout: &[u8]) -> GitPatchResult {
    let text = String::from_utf8_lossy(stdout);
    let mut lines = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut in_hunk = false;
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    let mut old_rem = 0usize;
    let mut new_rem = 0usize;

    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if !in_hunk {
            if (line.starts_with("Binary files ") && line.ends_with(" differ"))
                || line == "GIT binary patch"
            {
                return GitPatchResult::Binary;
            }
            if let Some((o_start, o_count, n_start, n_count)) = parse_hunk_header(line) {
                in_hunk = o_count > 0 || n_count > 0;
                old_ln = o_start;
                new_ln = n_start;
                old_rem = o_count;
                new_rem = n_count;
                lines.push(DiffLine {
                    kind: DiffLineKind::HunkHeader,
                    old_line: None,
                    new_line: None,
                    text: line.to_string(),
                });
            }
            continue;
        }

        if let Some((o_start, o_count, n_start, n_count)) = parse_hunk_header(line) {
            in_hunk = o_count > 0 || n_count > 0;
            old_ln = o_start;
            new_ln = n_start;
            old_rem = o_count;
            new_rem = n_count;
            lines.push(DiffLine {
                kind: DiffLineKind::HunkHeader,
                old_line: None,
                new_line: None,
                text: line.to_string(),
            });
            continue;
        }

        if line.starts_with("diff --git ") {
            in_hunk = false;
            old_rem = 0;
            new_rem = 0;
            continue;
        }

        if let Some(rest) = line.strip_prefix('+') {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(new_ln),
                text: rest.to_string(),
            });
            new_ln += 1;
            new_rem = new_rem.saturating_sub(1);
            added += 1;
        } else if let Some(rest) = line.strip_prefix('-') {
            lines.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line: Some(old_ln),
                new_line: None,
                text: rest.to_string(),
            });
            old_ln += 1;
            old_rem = old_rem.saturating_sub(1);
            removed += 1;
        } else if let Some(rest) = line.strip_prefix(' ') {
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                text: rest.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
            old_rem = old_rem.saturating_sub(1);
            new_rem = new_rem.saturating_sub(1);
        } else if line.is_empty() && old_rem > 0 && new_rem > 0 {
            // Support patches generated with `diff.suppressBlankEmpty = true`, where blank
            // context lines omit the leading space prefix.
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                text: String::new(),
            });
            old_ln += 1;
            new_ln += 1;
            old_rem = old_rem.saturating_sub(1);
            new_rem = new_rem.saturating_sub(1);
        }
        // Ignore `\ No newline at end of file` markers cleanly.

        if old_rem == 0 && new_rem == 0 {
            in_hunk = false;
        }
    }

    GitPatchResult::Lines {
        lines,
        added,
        removed,
    }
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let end_marker = rest.find(" @@")?;
    let header_body = &rest[..end_marker];
    let (old_part, new_part) = header_body.split_once(" +")?;
    let parse_span = |part: &str| -> Option<(usize, usize)> {
        if let Some((start_s, count_s)) = part.split_once(',') {
            Some((start_s.parse().ok()?, count_s.parse().ok()?))
        } else {
            Some((part.parse().ok()?, 1))
        }
    };
    let (old_start, old_count) = parse_span(old_part)?;
    let (new_start, new_count) = parse_span(new_part)?;
    Some((old_start, old_count, new_start, new_count))
}

/// Computes a full line-by-line diff (all lines).
pub fn compute_line_diff(old_text: &str, new_text: &str) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut lines = Vec::new();
    for change in diff.iter_all_changes() {
        let kind = match change.tag() {
            ChangeTag::Equal => DiffLineKind::Context,
            ChangeTag::Insert => DiffLineKind::Added,
            ChangeTag::Delete => DiffLineKind::Removed,
        };
        let text = change.value().trim_end_matches(['\r', '\n']).to_string();
        lines.push(DiffLine {
            kind,
            old_line: change.old_index().map(|i| i + 1),
            new_line: change.new_index().map(|i| i + 1),
            text,
        });
    }
    lines
}

/// Computes a hunk-collapsed diff with `context_lines` surrounding each changed group,
/// emitting `DiffLineKind::HunkHeader` (`@@ -old_start,old_len +new_start,new_len @@`).
pub fn compute_hunk_diff(old_text: &str, new_text: &str, context_lines: usize) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old_text, new_text);
    let groups = diff.grouped_ops(context_lines);
    let mut lines = Vec::new();

    for group in groups {
        let old_start = group
            .first()
            .map(|op| op.old_range().start + 1)
            .unwrap_or(1);
        let old_end = group.last().map(|op| op.old_range().end).unwrap_or(0);
        let new_start = group
            .first()
            .map(|op| op.new_range().start + 1)
            .unwrap_or(1);
        let new_end = group.last().map(|op| op.new_range().end).unwrap_or(0);
        let old_len = old_end.saturating_sub(old_start.saturating_sub(1));
        let new_len = new_end.saturating_sub(new_start.saturating_sub(1));

        lines.push(DiffLine {
            kind: DiffLineKind::HunkHeader,
            old_line: None,
            new_line: None,
            text: format!("@@ -{old_start},{old_len} +{new_start},{new_len} @@"),
        });

        for op in group {
            for change in diff.iter_changes(&op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => DiffLineKind::Context,
                    ChangeTag::Insert => DiffLineKind::Added,
                    ChangeTag::Delete => DiffLineKind::Removed,
                };
                let text = change.value().trim_end_matches(['\r', '\n']).to_string();
                lines.push(DiffLine {
                    kind,
                    old_line: change.old_index().map(|i| i + 1),
                    new_line: change.new_index().map(|i| i + 1),
                    text,
                });
            }
        }
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_git_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ove_git_{tag}_{}_{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_temp_git_repo(tag: &str) -> PathBuf {
        let dir = make_temp_git_dir(tag);
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .expect("git must be installed to run git tests");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.name", "ove test"]);
        run_git(&["config", "user.email", "test@ove.local"]);
        // Force default quoting behavior (core.quotepath=true) so tests reproduce real defaults.
        run_git(&["config", "core.quotepath", "true"]);
        dir
    }

    #[test]
    fn maps_wsl_shares_to_the_selected_distro_and_linux_path() {
        assert_eq!(
            wsl_git_path(r"\\wsl.localhost\Ubuntu-22.04\home\用户\my project"),
            Some(("Ubuntu-22.04", "/home/用户/my project".to_string())),
        );
        assert_eq!(
            wsl_git_path(r"\\?\UNC\WSL$\Debian\home\user\"),
            Some(("Debian", "/home/user".to_string())),
        );
        assert_eq!(
            wsl_git_path("//wsl$/Debian"),
            Some(("Debian", "/".to_string()))
        );
        assert_eq!(wsl_git_path(r"\\wsl.localhost\"), None);
        assert_eq!(wsl_git_path(r"\\server\share\home"), None);
        assert_eq!(wsl_git_path(r"C:\home\user"), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dispatches_git_for_wsl_to_the_selected_distro() {
        let cmd = git_command(Path::new(r"\\wsl.localhost\Debian\home\user\my project"));
        assert_eq!(cmd.get_program(), "wsl.exe");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(&args[..4], &["--distribution", "Debian", "--exec", "git"]);
        assert_eq!(&args[args.len() - 2..], &["-C", "/home/user/my project"]);

        let ordinary = git_command(Path::new(r"C:\work\project"));
        assert_eq!(ordinary.get_program(), "git");
    }

    #[test]
    fn computes_line_by_line_diff() {
        let old = "alpha\nbeta\ngamma\n";
        let new = "alpha\nbeta2\ngamma\ndelta\n";
        let diff = compute_line_diff(old, new);
        assert_eq!(diff.len(), 5);
        assert_eq!(diff[0].kind, DiffLineKind::Context);
        assert_eq!(diff[1].kind, DiffLineKind::Removed);
        assert_eq!(diff[1].text, "beta");
        assert_eq!(diff[2].kind, DiffLineKind::Added);
        assert_eq!(diff[2].text, "beta2");
        assert_eq!(diff[4].kind, DiffLineKind::Added);
        assert_eq!(diff[4].text, "delta");
    }

    #[test]
    fn computes_hunk_collapsed_diff_for_large_files() {
        let old: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let new: String = (1..=40)
            .map(|i| {
                if i == 25 {
                    "line 25 edited\n".to_string()
                } else {
                    format!("line {i}\n")
                }
            })
            .collect();

        let hunks = compute_hunk_diff(&old, &new, 2);
        assert_eq!(hunks[0].kind, DiffLineKind::HunkHeader);
        assert!(hunks[0].text.starts_with("@@ -23,"));
        assert!(
            hunks.len() < 10,
            "expected collapsed hunk, got {}",
            hunks.len()
        );
        assert!(
            hunks
                .iter()
                .any(|l| l.kind == DiffLineKind::Removed && l.text == "line 25")
        );
        assert!(
            hunks
                .iter()
                .any(|l| l.kind == DiffLineKind::Added && l.text == "line 25 edited")
        );
    }

    #[test]
    fn git_operations_keep_file_paths_inside_the_open_workspace() {
        let root = make_temp_git_repo("workspace_scope");
        let workspace = root.join("nested project");
        fs::create_dir(&workspace).unwrap();
        fs::write(root.join("outside.txt"), "original\n").unwrap();
        let file = workspace.join("file.txt");
        fs::write(&file, "original\n").unwrap();
        git_stage_all(&root).unwrap();
        git_commit(&root, "Initial commit").unwrap();

        fs::write(root.join("outside.txt"), "outside change\n").unwrap();
        fs::write(&file, "inside change\n").unwrap();
        let summary = collect_git_summary(&workspace);
        assert_eq!(summary.files.len(), 1);
        assert_eq!(summary.files[0].path, "file.txt");
        assert_eq!((summary.total_added, summary.total_removed), (1, 1));
        assert_eq!(read_git_head_file(&workspace, "file.txt"), "original\n");
        let patch = read_git_working_diff(&workspace, "file.txt").unwrap();
        assert!(matches!(
            patch,
            GitPatchResult::Lines {
                added: 1,
                removed: 1,
                ..
            }
        ));

        git_stage_all(&workspace).unwrap();
        let staged = run_git_checked(&root, &["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(staged, "nested project/file.txt");
        git_stage_file(&root, "outside.txt").unwrap();
        assert!(git_commit(&workspace, "Scoped commit").is_err());
        git_unstage_all(&workspace).unwrap();
        let staged = run_git_checked(&root, &["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(staged, "outside.txt");

        git_unstage_all(&root).unwrap();
        git_stage_all(&workspace).unwrap();
        git_commit(&workspace, "Scoped commit").unwrap();
        assert_eq!(read_git_head_file(&root, "outside.txt"), "original\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn real_git_stage_unstage_commit_and_branch_switch() {
        let dir = make_temp_git_repo("ops");
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git_stage_file(&dir, "a.txt").unwrap();
        let s1 = collect_git_summary(&dir);
        assert_eq!(s1.files.len(), 1);
        assert!(s1.files[0].staged);
        assert!(!s1.files[0].unstaged);

        git_commit(&dir, "feat: add a").unwrap();
        assert!(collect_git_summary(&dir).files.is_empty());

        fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        let s2 = collect_git_summary(&dir);
        assert!(!s2.files[0].staged);
        assert!(s2.files[0].unstaged);

        git_stage_all(&dir).unwrap();
        let s3 = collect_git_summary(&dir);
        assert!(s3.files[0].staged);
        assert!(!s3.files[0].unstaged);

        // Partially staged file (`MM`): both staged and unstaged are true
        fs::write(dir.join("a.txt"), "hello\nworld\nagain\n").unwrap();
        let s4 = collect_git_summary(&dir);
        assert!(s4.files[0].staged);
        assert!(s4.files[0].unstaged);

        git_unstage_file(&dir, "a.txt").unwrap();
        let s5 = collect_git_summary(&dir);
        assert!(!s5.files[0].staged);
        assert!(s5.files[0].unstaged);

        // Create and switch branch
        let out = Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "branch", "feature-x"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let branches = git_list_branches(&dir);
        assert!(branches.contains(&"main".to_string()));
        assert!(branches.contains(&"feature-x".to_string()));

        git_checkout_branch(&dir, "feature-x").unwrap();
        assert_eq!(
            collect_git_summary(&dir).branch.as_deref(),
            Some("feature-x")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_actions_initialize_show_history_and_sync_a_branch_with_a_local_remote() {
        let fixture = make_temp_git_dir("sync");
        let root = fixture.join("workspace");
        let bare = fixture.join("origin.git");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&bare).unwrap();
        run_git_checked(&bare, &["init", "--bare", "--quiet"]).unwrap();

        git_init(&root).unwrap();
        assert!(collect_git_summary(&root).is_git_repo);
        assert!(git_history(&root).unwrap().is_empty());
        assert!(git_push(&root).is_err());

        run_git_checked(&root, &["config", "user.name", "ove test"]).unwrap();
        run_git_checked(&root, &["config", "user.email", "test@ove.local"]).unwrap();
        fs::write(root.join("file.txt"), "first\n").unwrap();
        git_stage_all(&root).unwrap();
        git_commit(&root, "Initial commit").unwrap();
        git_create_branch(&root, "feature/with-history").unwrap();
        assert!(git_pull(&root).is_err());
        assert!(git_push(&root).is_err());
        run_git_checked(&root, &["remote", "add", "origin", bare.to_str().unwrap()]).unwrap();
        git_push(&root).unwrap();
        assert_eq!(
            run_git_checked(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).unwrap(),
            "origin/feature/with-history",
        );

        let peer = fixture.join("peer");
        run_git_checked(
            &fixture,
            &[
                "clone",
                "--quiet",
                "--branch",
                "feature/with-history",
                bare.to_str().unwrap(),
                peer.to_str().unwrap(),
            ],
        )
        .unwrap();
        run_git_checked(&peer, &["config", "user.name", "ove test"]).unwrap();
        run_git_checked(&peer, &["config", "user.email", "test@ove.local"]).unwrap();
        fs::write(peer.join("file.txt"), "remote change\n").unwrap();
        git_stage_all(&peer).unwrap();
        git_commit(&peer, "Remote change").unwrap();
        git_push(&peer).unwrap();

        run_git_checked(
            &root,
            &[
                "update-ref",
                "-d",
                "refs/remotes/origin/feature/with-history",
            ],
        )
        .unwrap();
        git_pull(&root).unwrap();
        let pulled_content = fs::read_to_string(root.join("file.txt")).unwrap();
        assert_eq!(
            pulled_content.lines().collect::<Vec<_>>(),
            ["remote change"]
        );
        let commits = git_history(&root).unwrap();
        assert_eq!(
            commits
                .iter()
                .map(|commit| commit.subject.as_str())
                .collect::<Vec<_>>(),
            ["Remote change", "Initial commit"]
        );
        assert!(commits.iter().all(|commit| !commit.short_id.is_empty()));

        fs::write(root.join("local.txt"), "local change\n").unwrap();
        git_stage_all(&root).unwrap();
        git_commit(&root, "Local commit").unwrap();
        fs::write(peer.join("peer.txt"), "another remote change\n").unwrap();
        git_stage_all(&peer).unwrap();
        git_commit(&peer, "Diverging remote commit").unwrap();
        git_push(&peer).unwrap();
        assert!(git_pull(&root).is_err());
        assert!(git_push(&root).is_err());
        assert_eq!(git_history(&root).unwrap()[0].subject, "Local commit");
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn handles_non_ascii_chinese_filename_modify_add_delete_and_rename() {
        let dir = make_temp_git_repo("cjk");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        fs::write(dir.join("中文.txt"), "第一行\n").unwrap();
        fs::write(dir.join("待删除.txt"), "旧内容\n第二行\n").unwrap();
        fs::write(dir.join("原名.txt"), "hello\nworld\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "initial commit"]);

        // 1. Modify 中文.txt (+1/-0)
        fs::write(dir.join("中文.txt"), "第一行\n新增一行\n").unwrap();
        // 2. Delete 待删除.txt (+0/-2)
        fs::remove_file(dir.join("待删除.txt")).unwrap();
        // 3. Untracked file in nested CJK dir with space (+2/-0)
        fs::create_dir_all(dir.join("子目录")).unwrap();
        fs::write(dir.join("子目录/新 文件.txt"), "a\nb\n").unwrap();
        // 4. Staged rename 原名.txt -> 新名.txt with 1 added line
        run_git(&["mv", "原名.txt", "新名.txt"]);
        fs::write(dir.join("新名.txt"), "hello\nworld\nextra\n").unwrap();

        let summary = collect_git_summary(&dir);
        assert!(summary.is_git_repo);
        assert_eq!(summary.branch.as_deref(), Some("main"));

        let cjk = summary
            .files
            .iter()
            .find(|f| f.path == "中文.txt")
            .unwrap_or_else(|| panic!("missing 中文.txt in {:?}", summary.files));
        assert_eq!(cjk.kind, FileChangeKind::Modified);
        assert_eq!(cjk.added, 1);
        assert_eq!(cjk.removed, 0);

        let head_cjk = read_git_head_file(&dir, "中文.txt");
        assert_eq!(head_cjk, "第一行\n");
        let lines = compute_line_diff(&head_cjk, "第一行\n新增一行\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].kind, DiffLineKind::Added);
        assert_eq!(lines[1].text, "新增一行");

        let deleted = summary
            .files
            .iter()
            .find(|f| f.path == "待删除.txt")
            .unwrap_or_else(|| panic!("missing 待删除.txt in {:?}", summary.files));
        assert_eq!(deleted.kind, FileChangeKind::Deleted);
        assert_eq!(deleted.removed, 2);

        let untracked = summary
            .files
            .iter()
            .find(|f| f.path == "子目录/新 文件.txt")
            .unwrap_or_else(|| panic!("missing 子目录/新 文件.txt in {:?}", summary.files));
        assert_eq!(untracked.kind, FileChangeKind::Added);
        assert_eq!(untracked.added, 2);

        let renamed = summary
            .files
            .iter()
            .find(|f| f.path == "新名.txt")
            .unwrap_or_else(|| panic!("missing 新名.txt in {:?}", summary.files));
        assert_eq!(renamed.kind, FileChangeKind::Renamed);
        assert_eq!(renamed.added, 1);
        assert_eq!(renamed.removed, 0);
        assert!(renamed.staged);

        // Make sure old rename source did not leak as a bogus entry.
        assert!(!summary.files.iter().any(|f| f.path == "原名.txt"));
        assert_eq!(summary.total_added, 4);
        assert_eq!(summary.total_removed, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_git_head_text_file_guards_binary_and_reads_text() {
        let dir = make_temp_git_repo("head_bin");
        fs::write(dir.join("ok.txt"), "hello\n").unwrap();
        fs::write(dir.join("bad.bin"), b"\x00\xFF\x01\x02\x03").unwrap();
        let out = Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "add", "."])
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "commit", "-m", "init"])
            .output()
            .unwrap();
        assert!(out.status.success());

        assert!(matches!(
            read_git_head_text_file(&dir, "bad.bin"),
            FileOpenResult::Binary { size_bytes: 5 }
        ));
        assert_eq!(
            read_git_head_text_file(&dir, "ok.txt"),
            FileOpenResult::Text {
                content: "hello\n".to_string(),
                eol: LineEnding::Lf,
            }
        );
        assert_eq!(
            read_git_head_text_file(&dir, "untracked.txt"),
            FileOpenResult::Text {
                content: String::new(),
                eol: LineEnding::Lf,
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crlf_working_tree_diff_matches_git_numstat_without_false_positives() {
        let dir = make_temp_git_repo("crlf_patch");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // Simulate Windows Git checkout: LF in index/HEAD, CRLF in working tree (`core.autocrlf=true`).
        run_git(&["config", "core.autocrlf", "true"]);
        fs::write(dir.join("sample.rs"), "line1\nline2\nline3\nline4\n").unwrap();
        run_git(&["add", "sample.rs"]);
        run_git(&["commit", "-m", "initial lf"]);

        // Replace only line 2, saving the entire file with CRLF endings.
        fs::write(
            dir.join("sample.rs"),
            "line1\r\nline2_updated\r\nline3\r\nline4\r\n",
        )
        .unwrap();

        let summary = collect_git_summary(&dir);
        assert_eq!(summary.files.len(), 1);
        assert_eq!(summary.files[0].added, 1);
        assert_eq!(summary.files[0].removed, 1);

        let patch = read_git_working_diff(&dir, "sample.rs").unwrap();
        match patch {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!(added, 1);
                assert_eq!(removed, 1);
                assert_eq!(
                    lines
                        .iter()
                        .filter(|l| l.kind == DiffLineKind::Removed)
                        .count(),
                    1
                );
                assert_eq!(
                    lines
                        .iter()
                        .filter(|l| l.kind == DiffLineKind::Added)
                        .count(),
                    1
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Context && l.text == "line1")
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Removed && l.text == "line2")
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Added && l.text == "line2_updated")
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Context && l.text == "line4")
                );
            }
            other => panic!("expected text patch lines, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_and_stage_treat_glob_metacharacters_as_literal_paths() {
        let dir = make_temp_git_repo("literal_glob");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        fs::write(dir.join("item[1].txt"), "base-bracket\n").unwrap();
        fs::write(dir.join("item1.txt"), "base-plain\n").unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "init"]);

        fs::write(dir.join("item[1].txt"), "base-bracket\nfrom-bracket\n").unwrap();
        fs::write(dir.join("item1.txt"), "base-plain\nfrom-plain\n").unwrap();

        let patch = read_git_working_diff(&dir, "item[1].txt").unwrap();
        match patch {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!(
                    added, 1,
                    "expected only item[1].txt addition, lines={lines:?}"
                );
                assert_eq!(removed, 0);
                assert!(lines.iter().any(|l| l.text == "from-bracket"));
                assert!(
                    !lines.iter().any(|l| l.text == "from-plain"),
                    "diff for item[1].txt leaked item1.txt changes: {lines:?}"
                );
            }
            other => panic!("expected text lines, got {other:?}"),
        }

        // Staging item[1].txt must NOT stage item1.txt either.
        git_stage_file(&dir, "item[1].txt").unwrap();
        let summary = collect_git_summary(&dir);
        let bracket = summary
            .files
            .iter()
            .find(|f| f.path == "item[1].txt")
            .unwrap();
        let plain = summary
            .files
            .iter()
            .find(|f| f.path == "item1.txt")
            .unwrap();
        assert!(bracket.staged);
        assert!(
            !plain.staged,
            "staging item[1].txt must not stage item1.txt"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renamed_file_with_edit_diffs_against_old_path_without_counting_old_lines_as_added() {
        let dir = make_temp_git_repo("rename_diff");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        let original: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        fs::write(dir.join("before.txt"), &original).unwrap();
        run_git(&["add", "before.txt"]);
        run_git(&["commit", "-m", "initial 10 lines"]);

        // Rename the 10-line file and append 1 new line (sidebar reports +1, -0).
        run_git(&["mv", "before.txt", "after.txt"]);
        fs::write(dir.join("after.txt"), format!("{original}line 11\n")).unwrap();

        let summary = collect_git_summary(&dir);
        let stat = summary
            .files
            .iter()
            .find(|f| f.path == "after.txt")
            .unwrap_or_else(|| panic!("missing after.txt in {:?}", summary.files));
        assert_eq!(stat.kind, FileChangeKind::Renamed);
        assert_eq!(stat.added, 1);
        assert_eq!(stat.removed, 0);

        // Opening Diff for `after.txt` must match sidebar (+1, -0), NOT +11.
        let patch = read_git_working_diff(&dir, "after.txt").unwrap();
        match patch {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!(
                    added, 1,
                    "renamed file diff should report +1, not +11: {lines:?}"
                );
                assert_eq!(removed, 0);
                assert_eq!(
                    lines
                        .iter()
                        .filter(|l| l.kind == DiffLineKind::Added)
                        .count(),
                    1
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Added && l.text == "line 11")
                );
            }
            other => panic!("expected text lines, got {other:?}"),
        }

        // Pure rename without edits should report +0, -0.
        fs::write(dir.join("after.txt"), &original).unwrap();
        let pure_patch = read_git_working_diff(&dir, "after.txt").unwrap();
        match pure_patch {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!(added, 0);
                assert_eq!(removed, 0);
                assert!(
                    lines.iter().any(
                        |l| l.kind == DiffLineKind::HunkHeader && l.text.contains("before.txt")
                    ),
                    "pure rename should explain origin in header: {lines:?}"
                );
            }
            other => panic!("expected text lines for pure rename, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tracked_large_file_respects_5mib_diff_limit() {
        let dir = make_temp_git_repo("tracked_too_large");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // Create a >5 MiB tracked text file (~5.5 MiB).
        let chunk = "0123456789abcdef0123456789abcdef\n";
        let mut big = String::with_capacity(5_600_000);
        while big.len() < 5_500_000 {
            big.push_str(chunk);
        }
        let big_path = dir.join("huge.txt");
        fs::write(&big_path, &big).unwrap();
        run_git(&["add", "huge.txt"]);
        run_git(&["commit", "-m", "add huge file"]);

        // 1. Modifying a tracked >5 MiB file must return TooLarge instead of parsing huge diff.
        let mut modified = big.clone();
        modified.push_str("extra line\n");
        fs::write(&big_path, &modified).unwrap();
        let res = read_git_working_diff(&dir, "huge.txt").unwrap();
        assert!(
            matches!(
                res,
                GitPatchResult::TooLarge {
                    size_bytes,
                    limit_bytes: MAX_EDITABLE_FILE_BYTES
                } if size_bytes > MAX_EDITABLE_FILE_BYTES
            ),
            "expected TooLarge for modified tracked >5 MiB file, got {res:?}"
        );

        // 2. Deleting a tracked >5 MiB file must also respect the 5 MiB limit via HEAD blob size.
        fs::remove_file(&big_path).unwrap();
        let del_res = read_git_working_diff(&dir, "huge.txt").unwrap();
        assert!(
            matches!(
                del_res,
                GitPatchResult::TooLarge {
                    size_bytes,
                    limit_bytes: MAX_EDITABLE_FILE_BYTES
                } if size_bytes > MAX_EDITABLE_FILE_BYTES
            ),
            "expected TooLarge for deleted tracked >5 MiB file, got {del_res:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_preserves_blank_context_line_numbers_even_with_suppress_blank_empty() {
        // 1. Direct parser check: suppressed blank context line (`""` instead of `" "`) must
        // keep line 2 as Context and report line 3's change at line 3 (NOT line 2).
        let suppressed_patch = b"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n line1\n\n-old3\n+new3\n";
        match parse_git_patch_bytes(suppressed_patch) {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!((added, removed), (1, 1));
                assert!(lines.iter().any(|l| {
                    l.kind == DiffLineKind::Context
                        && l.old_line == Some(2)
                        && l.new_line == Some(2)
                        && l.text.is_empty()
                }));
                let rem = lines
                    .iter()
                    .find(|l| l.kind == DiffLineKind::Removed)
                    .unwrap();
                let add = lines
                    .iter()
                    .find(|l| l.kind == DiffLineKind::Added)
                    .unwrap();
                assert_eq!(rem.old_line, Some(3));
                assert_eq!(add.new_line, Some(3));
            }
            other => panic!("expected lines, got {other:?}"),
        }

        // 2. Real Git repo with `diff.suppressBlankEmpty=true` enabled.
        let dir = make_temp_git_repo("suppress_blank_empty");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["config", "diff.suppressBlankEmpty", "true"]);
        fs::write(dir.join("notes.txt"), "line1\n\nold3\n").unwrap();
        run_git(&["add", "notes.txt"]);
        run_git(&["commit", "-m", "init"]);

        fs::write(dir.join("notes.txt"), "line1\n\nnew3\n").unwrap();
        match read_git_working_diff(&dir, "notes.txt").unwrap() {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!((added, removed), (1, 1));
                let rem = lines
                    .iter()
                    .find(|l| l.kind == DiffLineKind::Removed)
                    .unwrap();
                let add = lines
                    .iter()
                    .find(|l| l.kind == DiffLineKind::Added)
                    .unwrap();
                assert_eq!(rem.old_line, Some(3), "expected line 3 removed: {lines:?}");
                assert_eq!(add.new_line, Some(3), "expected line 3 added: {lines:?}");
            }
            other => panic!("expected lines, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_pointing_to_large_target_is_not_blocked_by_5mib_diff_limit() {
        use std::os::unix::fs::symlink;

        let dir = make_temp_git_repo("symlink_large_target");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // Create two >5 MiB target files outside Git tracking via .gitignore.
        fs::write(dir.join(".gitignore"), "big*.bin\n").unwrap();
        let payload = vec![b'A'; 5_500_000];
        fs::write(dir.join("big1.bin"), &payload).unwrap();
        fs::write(dir.join("big2.bin"), &payload).unwrap();

        // 1. Tracked symlink whose target is >5 MiB: changing link target must diff cleanly.
        let link_path = dir.join("ptr_link");
        symlink("big1.bin", &link_path).unwrap();
        run_git(&["add", ".gitignore", "ptr_link"]);
        run_git(&["commit", "-m", "add symlink to large target"]);

        fs::remove_file(&link_path).unwrap();
        symlink("big2.bin", &link_path).unwrap();

        match read_git_working_diff(&dir, "ptr_link").unwrap() {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!((added, removed), (1, 1));
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Removed && l.text == "big1.bin"),
                    "expected old symlink target in diff: {lines:?}"
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Added && l.text == "big2.bin"),
                    "expected new symlink target in diff: {lines:?}"
                );
            }
            other => panic!("expected symlink patch lines, got {other:?}"),
        }

        // 2. Untracked symlink pointing to a >5 MiB target must also report +1 target line,
        // never TooLarge and never counting the target file's lines.
        let untracked_link = dir.join("untracked_link");
        symlink("big1.bin", &untracked_link).unwrap();

        let summary = collect_git_summary(&dir);
        let untracked_stat = summary
            .files
            .iter()
            .find(|f| f.path == "untracked_link")
            .expect("untracked_link should appear in Git summary");
        assert_eq!(untracked_stat.added, 1);
        assert_eq!(untracked_stat.removed, 0);

        match read_git_working_diff(&dir, "untracked_link").unwrap() {
            GitPatchResult::Lines {
                lines,
                added,
                removed,
            } => {
                assert_eq!((added, removed), (1, 0));
                assert!(
                    lines
                        .iter()
                        .any(|l| l.kind == DiffLineKind::Added && l.text == "big1.bin"),
                    "expected untracked symlink target line: {lines:?}"
                );
            }
            other => panic!("expected untracked symlink lines, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
