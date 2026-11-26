use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use similar::{ChangeTag, TextDiff};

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
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitDiffSummary {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub files: Vec<GitFileStat>,
    pub total_added: usize,
    pub total_removed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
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

/// Computes a Git status + per-file +/- line count snapshot for `root`.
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

    // `-z` emits NUL-terminated raw UTF-8 paths without octal C-escaping (`core.quotepath`),
    // ensuring CJK/non-ASCII filenames, spaces, and renames parse unambiguously.
    let status_out = git_command(root)
        .args(["status", "--porcelain=v1", "-z", "-uall"])
        .output();

    let Ok(status_out) = status_out else {
        return GitDiffSummary {
            is_git_repo: true,
            branch,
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

    // Count lines for untracked / newly added files with 0 recorded numstat.
    for entry in entries.values_mut() {
        if entry.kind == FileChangeKind::Added && entry.added == 0 && entry.removed == 0 {
            if let Ok(content) = std::fs::read_to_string(root.join(&entry.path)) {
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
        files,
        total_added,
        total_removed,
    }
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
    let git_path = rel_path.replace('\\', "/");
    let spec = format!("HEAD:{git_path}");
    git_command(root)
        .args(["show", &spec])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Computes a clean line-by-line diff suitable for on-demand rendering in the center stage.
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

        // Make sure old rename source did not leak as a bogus entry.
        assert!(!summary.files.iter().any(|f| f.path == "原名.txt"));
        assert_eq!(summary.total_added, 4);
        assert_eq!(summary.total_removed, 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
