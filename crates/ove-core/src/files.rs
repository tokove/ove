use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ignore::WalkBuilder;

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
    pub build_duration_ms: f64,
}

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<String>,
}

impl ProjectIndex {
    /// Scans `root` honoring `.gitignore` while skipping `.git`, `target`, and `node_modules`.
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
                    && matches!(name.as_ref(), ".git" | "target" | "node_modules" | ".hg")
                {
                    return false;
                }
                true
            })
            .build();

        for result in walker {
            if file_paths.len() >= max_files {
                break;
            }
            let Ok(entry) = result else {
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            let normalized = normalize_rel_path(rel);
            if normalized.is_empty() {
                continue;
            }
            insert_path(&mut tree_builder, &normalized);
            file_paths.push(normalized);
        }

        file_paths.sort();
        let mut tree = Vec::with_capacity(file_paths.len() + 32);
        flatten_dir(&tree_builder, "", 0, &mut tree);

        Self {
            root: root.to_path_buf(),
            tree,
            file_paths,
            build_duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        }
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
    files.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));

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
        Some("js" | "mjs" | "cjs") => "javascript",
        Some("jsx") => "javascript",
        Some("json") => "json",
        Some("toml") => "toml",
        Some("md" | "markdown") => "markdown",
        Some("py") => "python",
        Some("html" | "htm") => "html",
        Some("css" | "scss") => "css",
        Some("sh" | "bash" | "zsh") => "bash",
        Some("yaml" | "yml") => "yaml",
        Some("diff" | "patch") => "diff",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn builds_sorted_tree_and_file_index() {
        let dir = std::env::temp_dir().join(format!("ove_files_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        let index = ProjectIndex::build(&dir, 1000);
        assert_eq!(index.file_paths, vec!["Cargo.toml", "src/main.rs"]);
        assert_eq!(index.tree.len(), 3); // dir `src`, `src/main.rs`, `Cargo.toml`
        assert!(index.tree[0].is_dir && index.tree[0].name == "src");
        assert_eq!(language_from_path("src/main.rs"), "rust");

        let _ = fs::remove_dir_all(&dir);
    }
}
