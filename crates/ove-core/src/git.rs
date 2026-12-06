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

fn git_command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.quotepath=false"]).arg("-C").arg(root);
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

/// Computes a Git status + per-file +/- line count + staged state + branch list snapshot for `root`.
/// Intended to be invoked on a background worker thread.
pub fn collect_git_summary(root: &Path) -> GitDiffSummary {
    let check = git_command(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output();

    let Ok(check_out) = check else {
        return GitDiffSummary::default();
    };
    if !check_out.status.success() {
        return GitDiffSummary::default();
    }

    let branch = git_command(root)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let branches = git_list_branches(root);

    // `-z` emits NUL-terminated raw UTF-8 paths without octal C-escaping (`core.quotepath`),
    // ensuring CJK/non-ASCII filenames, spaces, and renames parse unambiguously.
    let status_out = git_command(root)
        .args(["status", "--porcelain=v1", "-z", "-uall"])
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
        let path = String::from_utf8_lossy(&rec[3..]).into_owned();

        // In porcelain v1 `-z`, rename/copy records are followed by an extra NUL-terminated
        // original source path (`XY <new>\0<orig>\0`) which must be consumed.
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _orig_path = records.next();
        }

        let staged = x != ' ' && x != '?';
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
                added: 0,
                removed: 0,
            },
        );
    }

    // Populate added/removed line counts against HEAD (or staged/unstaged when HEAD is unborn).
    let numstat = git_command(root)
        .args(["diff", "HEAD", "--numstat", "-z"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .or_else(|| {
            git_command(root)
                .args(["diff", "--numstat", "-z"])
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
            if let Ok(FileOpenResult::Text { content, .. }) =
                read_code_file(&root.join(&entry.path))
            {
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
    let _ = run_git_checked(root, &["add", "-A"])?;
    Ok(())
}

pub fn git_unstage_all(root: &Path) -> anyhow::Result<()> {
    if run_git_checked(root, &["reset", "HEAD"]).is_ok() {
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
    let spec = format!("HEAD:{git_path}");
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
        let old_start = group.first().map(|op| op.old_range().start + 1).unwrap_or(1);
        let old_end = group.last().map(|op| op.old_range().end).unwrap_or(0);
        let new_start = group.first().map(|op| op.new_range().start + 1).unwrap_or(1);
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

    fn make_temp_git_repo(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ove_git_{tag}_{}_{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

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
        assert!(hunks.len() < 10, "expected collapsed hunk, got {}", hunks.len());
        assert!(hunks.iter().any(|l| l.kind == DiffLineKind::Removed && l.text == "line 25"));
        assert!(hunks.iter().any(|l| l.kind == DiffLineKind::Added && l.text == "line 25 edited"));
    }

    #[test]
    fn real_git_stage_unstage_commit_and_branch_switch() {
        let dir = make_temp_git_repo("ops");
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git_stage_file(&dir, "a.txt").unwrap();
        let s1 = collect_git_summary(&dir);
        assert_eq!(s1.files.len(), 1);
        assert!(s1.files[0].staged);

        git_commit(&dir, "feat: add a").unwrap();
        assert!(collect_git_summary(&dir).files.is_empty());

        fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        let s2 = collect_git_summary(&dir);
        assert!(!s2.files[0].staged);

        git_stage_all(&dir).unwrap();
        assert!(collect_git_summary(&dir).files[0].staged);

        git_unstage_file(&dir, "a.txt").unwrap();
        assert!(!collect_git_summary(&dir).files[0].staged);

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
        assert_eq!(collect_git_summary(&dir).branch.as_deref(), Some("feature-x"));

        let _ = fs::remove_dir_all(&dir);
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
}
