use std::cmp::Ordering;
use std::path::Path;
use url::Url;

use crate::files::{FileOpenResult, read_code_file_with_limit};

/// Classification of the unified left-rail search input
/// (`Search files or enter a URL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchIntent {
    Empty,
    OpenUrl {
        raw: String,
        normalized: String,
        display_host: String,
    },
    FindFiles {
        query: String,
    },
}

/// Ranked file match returned by [`fuzzy_search_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub path: String,
    pub score: i32,
    pub matched_indices: Vec<usize>,
}

/// One full-text match returned by [`search_project_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSearchMatch {
    pub path: String,
    pub line_number: usize,
    pub line_text: String,
}

/// Splits an optional trailing `:line` (1-based) from a file search query.
///
/// Examples:
/// - `"workbench.rs:142"` -> `("workbench.rs", Some(142))`
/// - `"src/main.rs:10"` -> `("src/main.rs", Some(10))`
/// - `"main.rs"` -> `("main.rs", None)`
pub fn parse_file_line_query(query: &str) -> (&str, Option<usize>) {
    let trimmed = query.trim();
    if let Some((path_part, line_part)) = trimmed.rsplit_once(':')
        && !path_part.is_empty()
        && !line_part.is_empty()
        && line_part.chars().all(|c| c.is_ascii_digit())
        && let Ok(line_num) = line_part.parse::<usize>()
        && line_num > 0
    {
        return (path_part, Some(line_num));
    }
    (trimmed, None)
}

const WEB_TLDS: &[&str] = &[
    "com", "org", "net", "io", "dev", "app", "ai", "co", "edu", "gov", "cn", "me", "gg", "tv",
    "xyz", "site", "cloud", "tech", "info", "biz", "uk", "de", "jp", "fr", "ca", "au",
];

const CODE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "toml", "json", "md", "mdx", "py", "go", "c",
    "cc", "cpp", "h", "hpp", "java", "kt", "swift", "rb", "php", "cs", "sh", "bash", "zsh", "ps1",
    "bat", "cmd", "html", "htm", "css", "scss", "less", "sql", "yaml", "yml", "xml", "svg", "txt",
    "lock", "ini", "cfg", "conf", "env", "diff", "patch", "lua", "zig", "vue", "svelte",
];

/// Classifies raw user input from the unified search field.
///
/// Rules:
/// - Explicit `http://` or `https://` -> `OpenUrl`.
/// - `localhost`, `localhost:<port>[/...]`, or IPv4/IPv6 with optional port -> `OpenUrl` (`http://`).
/// - `<host>:<port>[/...]` where `<port>` is valid `u16` -> `OpenUrl` (`http://`).
/// - Bare domain `<name>.<tld>[/...]` -> `OpenUrl` (`https://`) ONLY when the TLD is a known
///   web TLD and the input does not look like a source filename (e.g. `main.rs`, `Cargo.toml`).
/// - Everything else -> `FindFiles`.
pub fn classify_search_input(input: &str) -> SearchIntent {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return SearchIntent::Empty;
    }

    // Reject whitespace inside URLs.
    if trimmed.contains(char::is_whitespace) {
        return SearchIntent::FindFiles {
            query: trimmed.to_string(),
        };
    }

    let lower = trimmed.to_ascii_lowercase();

    // 1. Explicit HTTP(S) scheme.
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if let Ok(parsed) = Url::parse(trimmed) {
            return SearchIntent::OpenUrl {
                raw: trimmed.to_string(),
                display_host: format_display_host(&parsed),
                normalized: parsed.to_string(),
            };
        }
    }

    // 2. localhost / loopback IP (e.g., localhost:3000, 127.0.0.1:5173/demo, [::1]:8080).
    let is_localhost = lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/");
    let is_loopback_ip = looks_like_ipv4_host(&lower) || lower.starts_with("[::1]");
    if is_localhost || is_loopback_ip {
        let candidate = format!("http://{trimmed}");
        if let Ok(parsed) = Url::parse(&candidate) {
            return SearchIntent::OpenUrl {
                raw: trimmed.to_string(),
                display_host: format_display_host(&parsed),
                normalized: parsed.to_string(),
            };
        }
    }

    // 3. Explicit host:port (e.g., my-dev.local:3000, app:8080/health) without file-line syntax.
    if let Some((host, rest)) = trimmed.split_once(':') {
        let port_str = rest.split('/').next().unwrap_or("");
        if !host.is_empty()
            && !host.contains('/')
            && !host.contains('\\')
            && !port_str.is_empty()
            && port_str.chars().all(|c| c.is_ascii_digit())
            && port_str.parse::<u16>().is_ok()
            && !looks_like_code_filename(host)
        {
            let candidate = format!("http://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return SearchIntent::OpenUrl {
                    raw: trimmed.to_string(),
                    display_host: format_display_host(&parsed),
                    normalized: parsed.to_string(),
                };
            }
        }
    }

    // 4. Bare domain like `example.com` or `github.com/org/repo`.
    let authority = trimmed.split('/').next().unwrap_or(trimmed);
    if !authority.contains('\\')
        && !looks_like_code_filename(authority)
        && let Some((_, tld)) = authority.rsplit_once('.')
    {
        let tld_lower = tld.to_ascii_lowercase();
        let host_prefix = &authority[..authority.len() - tld.len() - 1];
        if !host_prefix.is_empty()
            && host_prefix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            && WEB_TLDS.contains(&tld_lower.as_str())
        {
            let candidate = format!("https://{trimmed}");
            if let Ok(parsed) = Url::parse(&candidate) {
                return SearchIntent::OpenUrl {
                    raw: trimmed.to_string(),
                    display_host: format_display_host(&parsed),
                    normalized: parsed.to_string(),
                };
            }
        }
    }

    SearchIntent::FindFiles {
        query: trimmed.to_string(),
    }
}

/// Resolved navigation target when the user submits input in Search `Web` mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSearchTarget {
    Empty,
    DirectUrl {
        url: String,
        display_host: String,
    },
    SearchQuery {
        query: String,
        url: String,
        engine_name: &'static str,
    },
}

/// Builds a default search-engine URL (Google) for free-form web keywords.
pub fn build_web_search_url(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    Url::parse_with_params("https://www.google.com/search", &[("q", trimmed)])
        .ok()
        .map(|u| u.to_string())
}

/// Resolves input entered in Search `Web` mode:
/// - URLs (`http(s)://...`, `localhost:3000`, `127.0.0.1:8080`, `example.com`) open directly.
/// - Any other keywords are sent to the default search engine.
pub fn resolve_web_search_input(input: &str) -> WebSearchTarget {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return WebSearchTarget::Empty;
    }
    match classify_search_input(trimmed) {
        SearchIntent::OpenUrl {
            normalized,
            display_host,
            ..
        } => WebSearchTarget::DirectUrl {
            url: normalized,
            display_host,
        },
        SearchIntent::FindFiles { query } => match build_web_search_url(&query) {
            Some(url) => WebSearchTarget::SearchQuery {
                query,
                url,
                engine_name: "Google",
            },
            None => WebSearchTarget::Empty,
        },
        SearchIntent::Empty => WebSearchTarget::Empty,
    }
}

/// Normalizes a URL entered in the Web tab's own address bar.
/// Unlike the unified search box, the address bar assumes navigation intent.
pub fn normalize_address_bar_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("about:")
    {
        return Url::parse(trimmed).ok().map(|u| u.to_string());
    }

    let use_http = lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/")
        || looks_like_ipv4_host(&lower)
        || lower.starts_with("[::1]")
        || trimmed.contains(':');

    let scheme = if use_http { "http" } else { "https" };
    Url::parse(&format!("{scheme}://{trimmed}"))
        .ok()
        .map(|u| u.to_string())
}

fn format_display_host(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        _ => url.as_str().to_string(),
    }
}

fn looks_like_code_filename(token: &str) -> bool {
    if let Some((_, ext)) = token.rsplit_once('.') {
        CODE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    } else {
        false
    }
}

fn looks_like_ipv4_host(lower: &str) -> bool {
    let host = lower
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let mut parts = host.split('.');
    let mut count = 0;
    for part in parts.by_ref() {
        if part.is_empty() || part.parse::<u8>().is_err() {
            return false;
        }
        count += 1;
    }
    count == 4
}

/// Fast, allocation-light fuzzy file path search over a prebuilt path index.
/// Prefers basename matches, word-boundary hits, consecutive characters, and shorter paths.
pub fn fuzzy_search_files(paths: &[String], query: &str, limit: usize) -> Vec<SearchMatch> {
    let (file_query, _) = parse_file_line_query(query);
    if file_query.is_empty() || limit == 0 {
        return Vec::new();
    }

    let needle: Vec<char> = file_query.to_lowercase().chars().collect();
    let mut matches: Vec<SearchMatch> = paths
        .iter()
        .filter_map(|path| score_path(path, &needle))
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.path.len().cmp(&b.path.len()))
            .then_with(|| a.path.cmp(&b.path))
    });
    matches.truncate(limit);
    matches
}

fn score_path(path: &str, needle: &[char]) -> Option<SearchMatch> {
    let haystack: Vec<char> = path.chars().collect();
    let lower: Vec<char> = haystack
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect();

    // If case-folding changed char count (rare Unicode), fall back to simple substring match.
    if lower.len() != haystack.len() {
        let q: String = needle.iter().collect();
        if path.to_lowercase().contains(&q) {
            return Some(SearchMatch {
                path: path.to_string(),
                score: 10,
                matched_indices: Vec::new(),
            });
        }
        return None;
    }

    let basename_start = haystack
        .iter()
        .rposition(|&c| c == '/' || c == '\\')
        .map(|idx| idx + 1)
        .unwrap_or(0);

    // Try matching strictly inside basename first for higher ranking; if not found, match full path.
    let indices = find_subsequence(&lower, needle, basename_start)
        .or_else(|| find_subsequence(&lower, needle, 0))?;

    let mut score: i32 = 100;
    let mut prev: Option<usize> = None;

    for &idx in &indices {
        if idx >= basename_start {
            score += 18;
        } else {
            score += 6;
        }

        if idx == basename_start {
            score += 32;
        } else if idx == 0 {
            score += 16;
        } else {
            let prev_char = haystack[idx - 1];
            if matches!(prev_char, '/' | '\\' | '_' | '-' | '.') {
                score += 20;
            } else if prev_char.is_lowercase() && haystack[idx].is_uppercase() {
                score += 16;
            }
        }

        if let Some(p) = prev {
            match idx.cmp(&(p + 1)) {
                Ordering::Equal => score += 24,
                Ordering::Greater => score -= ((idx - p - 1) as i32).min(12),
                Ordering::Less => {}
            }
        }
        prev = Some(idx);
    }

    // Bonus for exact basename match or prefix match.
    let basename_len = haystack.len().saturating_sub(basename_start);
    if indices.first().copied() == Some(basename_start) {
        score += 25;
        if indices.len() == basename_len {
            score += 40;
        }
    }

    // Mild preference for shallower / shorter paths.
    score -= (haystack.len() as i32) / 3;

    Some(SearchMatch {
        path: path.to_string(),
        score,
        matched_indices: indices,
    })
}

fn find_subsequence(lower: &[char], needle: &[char], start: usize) -> Option<Vec<usize>> {
    let mut indices = Vec::with_capacity(needle.len());
    let mut cursor = start;
    for &ch in needle {
        let mut found = None;
        while cursor < lower.len() {
            if lower[cursor] == ch {
                found = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        indices.push(found?);
    }
    Some(indices)
}

/// Searches indexed text files under `root` for case-insensitive substring matches of `query`.
/// Skips binary files and files larger than 512 KiB to keep interactive queries fast.
pub fn search_project_text(
    root: &Path,
    file_paths: &[String],
    query: &str,
    limit: usize,
) -> Vec<TextSearchMatch> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() || limit == 0 {
        return Vec::new();
    }

    const MAX_SEARCH_FILE_BYTES: u64 = 512 * 1024;
    let mut results = Vec::new();

    for rel in file_paths {
        if results.len() >= limit {
            break;
        }
        let Ok(FileOpenResult::Text { content, .. }) =
            read_code_file_with_limit(&root.join(rel), MAX_SEARCH_FILE_BYTES)
        else {
            continue;
        };

        for (idx, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                let preview = line.trim();
                let preview = if preview.chars().count() > 140 {
                    let clipped: String = preview.chars().take(140).collect();
                    format!("{clipped}…")
                } else {
                    preview.to_string()
                };
                results.push(TextSearchMatch {
                    path: rel.clone(),
                    line_number: idx + 1,
                    line_text: preview,
                });
                if results.len() >= limit {
                    break;
                }
            }
        }
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_web_mode_direct_urls_and_keyword_search_queries() {
        assert_eq!(resolve_web_search_input("   "), WebSearchTarget::Empty);
        assert_eq!(
            resolve_web_search_input("localhost:3000"),
            WebSearchTarget::DirectUrl {
                url: "http://localhost:3000/".into(),
                display_host: "localhost:3000".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("https://docs.rs/gpui"),
            WebSearchTarget::DirectUrl {
                url: "https://docs.rs/gpui".into(),
                display_host: "docs.rs".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("rust gpui uniform_list"),
            WebSearchTarget::SearchQuery {
                query: "rust gpui uniform_list".into(),
                url: "https://www.google.com/search?q=rust+gpui+uniform_list".into(),
                engine_name: "Google",
            }
        );
        assert_eq!(
            resolve_web_search_input("a+b & c"),
            WebSearchTarget::SearchQuery {
                query: "a+b & c".into(),
                url: "https://www.google.com/search?q=a%2Bb+%26+c".into(),
                engine_name: "Google",
            }
        );
    }

    #[test]
    fn classifies_localhost_and_http_urls() {
        assert_eq!(
            classify_search_input("localhost:3000"),
            SearchIntent::OpenUrl {
                raw: "localhost:3000".into(),
                normalized: "http://localhost:3000/".into(),
                display_host: "localhost:3000".into(),
            }
        );
        assert_eq!(
            classify_search_input("http://127.0.0.1:5173/demo"),
            SearchIntent::OpenUrl {
                raw: "http://127.0.0.1:5173/demo".into(),
                normalized: "http://127.0.0.1:5173/demo".into(),
                display_host: "127.0.0.1:5173".into(),
            }
        );
        assert_eq!(
            classify_search_input("127.0.0.1:8080"),
            SearchIntent::OpenUrl {
                raw: "127.0.0.1:8080".into(),
                normalized: "http://127.0.0.1:8080/".into(),
                display_host: "127.0.0.1:8080".into(),
            }
        );
        assert_eq!(
            classify_search_input("https://example.com/docs"),
            SearchIntent::OpenUrl {
                raw: "https://example.com/docs".into(),
                normalized: "https://example.com/docs".into(),
                display_host: "example.com".into(),
            }
        );
        assert_eq!(
            classify_search_input("example.com"),
            SearchIntent::OpenUrl {
                raw: "example.com".into(),
                normalized: "https://example.com/".into(),
                display_host: "example.com".into(),
            }
        );
    }

    #[test]
    fn keeps_source_filenames_as_file_search() {
        for sample in [
            "main.rs",
            "Cargo.toml",
            "src/workbench.rs",
            "index.tsx",
            "README.md",
            "package.json",
            "main.rs:42",
        ] {
            assert_eq!(
                classify_search_input(sample),
                SearchIntent::FindFiles {
                    query: sample.into()
                },
                "expected FindFiles for {sample}"
            );
        }
    }

    #[test]
    fn fuzzy_search_ranks_basename_and_exact_matches_first() {
        let paths = vec![
            "crates/ove-core/src/search.rs".into(),
            "docs/search_notes.md".into(),
            "crates/ove-app/src/workbench.rs".into(),
            "search.rs".into(),
        ];
        let results = fuzzy_search_files(&paths, "search.rs", 10);
        assert!(results.len() >= 2);
        assert_eq!(results[0].path, "search.rs");
        assert_eq!(results[1].path, "crates/ove-core/src/search.rs");
        assert!(results[0].score > results[1].score);
    }

    #[test]
    fn parses_file_line_query_and_searches_project_text() {
        assert_eq!(parse_file_line_query("workbench.rs:42"), ("workbench.rs", Some(42)));
        assert_eq!(parse_file_line_query("src/main.rs:0"), ("src/main.rs:0", None));
        assert_eq!(parse_file_line_query("main.rs"), ("main.rs", None));

        let paths = vec!["crates/ove-app/src/workbench.rs".into()];
        let hits = fuzzy_search_files(&paths, "workbench.rs:42", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "crates/ove-app/src/workbench.rs");

        let dir = std::env::temp_dir().join(format!("ove_text_search_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "fn alpha() {}\nfn FocusGuard() {}\n").unwrap();
        std::fs::write(dir.join("bin.dat"), b"\x00\x01FocusGuard\x00").unwrap();

        let text_hits = search_project_text(
            &dir,
            &["a.rs".into(), "bin.dat".into()],
            "focusguard",
            20,
        );
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].path, "a.rs");
        assert_eq!(text_hits[0].line_number, 2);
        assert!(text_hits[0].line_text.contains("FocusGuard"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
