use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use url::Url;

use crate::files::{FileOpenResult, read_code_file_with_limit};

/// Classification of input submitted to the search parser.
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
    let is_localhost =
        lower == "localhost" || lower.starts_with("localhost:") || lower.starts_with("localhost/");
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
    DirectUrl { url: String, display_host: String },
    SearchQuery { query: String, url: String },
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

fn is_real_google_search_host(host: &str) -> bool {
    let bare = host.strip_prefix("www.").unwrap_or(host);
    let Some(rest) = bare.strip_prefix("google.") else {
        return false;
    };
    if rest == "com" {
        return true;
    }
    if IANA_CCTLDS.binary_search(&rest).is_ok() {
        return true;
    }
    if let Some((second, tld)) = rest.split_once('.') {
        return matches!(second, "co" | "com") && IANA_CCTLDS.binary_search(&tld).is_ok();
    }
    false
}

/// Extracts the user search query from a real HTTPS Google `/search?q=...` URL
/// so Recent history can display the bare keyword without leaking search-engine branding.
/// Rejects local/dev hosts (such as `http://google.local/search?q=...`) and non-default ports.
pub fn extract_web_search_query(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    if parsed.scheme() != "https" || parsed.port().is_some() || parsed.path() != "/search" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !is_real_google_search_host(&host) {
        return None;
    }
    parsed.query_pairs().find_map(|(k, v)| {
        if k == "q" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    })
}

const GOOGLE_TELEMETRY_QUERY_PARAMS: &[&str] = &[
    "sca_esv", "sei", "ei", "ved", "oq", "gs_lcrp", "gs_lp", "sclient", "source", "sourceid",
    "rlz", "bih", "biw", "dpr", "uact", "iflsig", "aqs", "ie", "oe", "client", "pc", "sa", "rct",
    "usg", "sxsrf", "stick", "psi",
];

fn format_google_search_param(key: &str, val: &str) -> String {
    match key {
        "start" => {
            if let Ok(offset) = val.parse::<usize>()
                && offset > 0
            {
                format!("page {}", offset / 10 + 1)
            } else {
                format!("start={val}")
            }
        }
        "tbm" => match val {
            "isch" => "images".to_string(),
            "nws" => "news".to_string(),
            "vid" => "videos".to_string(),
            "bks" => "books".to_string(),
            "shop" => "shopping".to_string(),
            other => format!("tbm={other}"),
        },
        "udm" => match val {
            "2" => "images".to_string(),
            "7" => "videos".to_string(),
            "14" => "web".to_string(),
            "28" => "shopping".to_string(),
            other => format!("udm={other}"),
        },
        _ => format!("{key}={val}"),
    }
}

/// Formats a compact, engine-free disambiguator (such as `"page 2"` or `"as_epq=ownership"`)
/// for display when multiple Recent entries share the same search query.
/// Includes every non-`q` query parameter except known telemetry/session noise so arbitrary
/// filters (such as `as_epq=ownership`) are always surfaced without a brittle allowlist.
pub fn format_web_search_disambiguator(raw_url: &str) -> Option<String> {
    extract_web_search_query(raw_url)?;
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let mut parts = Vec::new();
    for (k, v) in parsed.query_pairs() {
        let key = k.as_ref();
        let val = v.trim();
        if key == "q" || val.is_empty() || GOOGLE_TELEMETRY_QUERY_PARAMS.contains(&key) {
            continue;
        }
        if key == "start" && val == "0" {
            continue;
        }
        let formatted = format_google_search_param(key, val);
        if !parts.contains(&formatted) {
            parts.push(formatted);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

/// Secondary engine-free disambiguator including all non-`q` query parameters (used only if two
/// distinct search URLs still display identically after [`format_web_search_disambiguator`]).
pub fn format_web_search_all_extra_params(raw_url: &str) -> Option<String> {
    extract_web_search_query(raw_url)?;
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let mut parts = Vec::new();
    for (k, v) in parsed.query_pairs() {
        let key = k.as_ref();
        let val = v.trim();
        if key == "q" || val.is_empty() {
            continue;
        }
        let formatted = format_google_search_param(key, val);
        if !parts.contains(&formatted) {
            parts.push(formatted);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

/// Resolves input entered in Search `Web` mode:
/// - URLs (`http(s)://...`, `localhost:3000`, `127.0.0.1:8080`, `www.example.ch`, `docs.rs`)
///   open directly without relying on a hardcoded TLD allowlist.
/// - Any other keywords are sent to the default search engine.
pub fn resolve_web_search_input(input: &str) -> WebSearchTarget {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return WebSearchTarget::Empty;
    }
    if let Some(parsed) = try_parse_web_mode_url(trimmed) {
        return WebSearchTarget::DirectUrl {
            display_host: format_display_host(&parsed),
            url: parsed.to_string(),
        };
    }
    match build_web_search_url(trimmed) {
        Some(url) => WebSearchTarget::SearchQuery {
            query: trimmed.to_string(),
            url,
        },
        None => WebSearchTarget::Empty,
    }
}

fn try_parse_web_mode_url(trimmed: &str) -> Option<Url> {
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();

    // 1. Explicit HTTP(S) scheme.
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Url::parse(trimmed).ok().filter(|u| u.host_str().is_some());
    }

    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
    if authority.is_empty() || authority.contains('\\') || authority.contains('@') {
        return None;
    }

    // 2. Bracketed IPv6 host (e.g., `[::1]`, `[::1]:8080/path`).
    if authority.starts_with('[') {
        return Url::parse(&format!("http://{trimmed}"))
            .ok()
            .filter(|u| u.host_str().is_some());
    }

    let lower_auth = authority.to_ascii_lowercase();

    // 3. localhost (including FQDN `localhost.`) or IPv4 address (with optional `:port`).
    if lower_auth == "localhost"
        || lower_auth == "localhost."
        || lower_auth.starts_with("localhost:")
        || lower_auth.starts_with("localhost.:")
        || looks_like_ipv4_host(&lower_auth)
    {
        return Url::parse(&format!("http://{trimmed}"))
            .ok()
            .filter(|u| u.host_str().is_some());
    }

    // 4. Explicit `host:port` (e.g., `my-dev.local:3000`, `app:8080/health`, `example.com.:8443`).
    if let Some((host, port_str)) = authority.split_once(':') {
        if !port_str.is_empty()
            && port_str.chars().all(|c| c.is_ascii_digit())
            && let Ok(port) = port_str.parse::<u16>()
            && (is_valid_dns_label(host) || is_valid_domain_host(host))
        {
            let scheme = if port == 443 { "https" } else { "http" };
            return Url::parse(&format!("{scheme}://{trimmed}"))
                .ok()
                .filter(|u| u.host_str().is_some());
        }
        return None;
    }

    // 5. Bare domain name (including FQDN trailing root dot like `example.com.`) with any
    // syntactically valid TLD, while excluding non-TLD file extensions such as `Cargo.toml`.
    if is_valid_domain_host(authority) {
        return Url::parse(&format!("https://{trimmed}"))
            .ok()
            .filter(|u| u.host_str().is_some());
    }

    None
}

/// Official active 2-letter IANA ccTLDs (sorted for binary search) so any country-code domain
/// (e.g. `www.example.ch`, `docs.rs`, `bun.sh`) opens directly while non-TLD 2-letter code
/// extensions (e.g. `.go`, `.ts`, `.js`, `.kt`, `.rb`, `.cs`) fall back to web search.
const IANA_CCTLDS: &[&str] = &[
    "ac", "ad", "ae", "af", "ag", "ai", "al", "am", "ao", "aq", "ar", "as", "at", "au", "aw", "ax",
    "az", "ba", "bb", "bd", "be", "bf", "bg", "bh", "bi", "bj", "bm", "bn", "bo", "br", "bs", "bt",
    "bv", "bw", "by", "bz", "ca", "cc", "cd", "cf", "cg", "ch", "ci", "ck", "cl", "cm", "cn", "co",
    "cr", "cu", "cv", "cw", "cx", "cy", "cz", "de", "dj", "dk", "dm", "do", "dz", "ec", "ee", "eg",
    "er", "es", "et", "eu", "fi", "fj", "fk", "fm", "fo", "fr", "ga", "gb", "gd", "ge", "gf", "gg",
    "gh", "gi", "gl", "gm", "gn", "gp", "gq", "gr", "gs", "gt", "gu", "gw", "gy", "hk", "hm", "hn",
    "hr", "ht", "hu", "id", "ie", "il", "im", "in", "io", "iq", "ir", "is", "it", "je", "jm", "jo",
    "jp", "ke", "kg", "kh", "ki", "km", "kn", "kp", "kr", "kw", "ky", "kz", "la", "lb", "lc", "li",
    "lk", "lr", "ls", "lt", "lu", "lv", "ly", "ma", "mc", "md", "me", "mg", "mh", "mk", "ml", "mm",
    "mn", "mo", "mp", "mq", "mr", "ms", "mt", "mu", "mv", "mw", "mx", "my", "mz", "na", "nc", "ne",
    "nf", "ng", "ni", "nl", "no", "np", "nr", "nu", "nz", "om", "pa", "pe", "pf", "pg", "ph", "pk",
    "pl", "pm", "pn", "pr", "ps", "pt", "pw", "py", "qa", "re", "ro", "rs", "ru", "rw", "sa", "sb",
    "sc", "sd", "se", "sg", "sh", "si", "sj", "sk", "sl", "sm", "sn", "so", "sr", "ss", "st", "su",
    "sv", "sx", "sy", "sz", "tc", "td", "tf", "tg", "th", "tj", "tk", "tl", "tm", "tn", "to", "tr",
    "tt", "tv", "tw", "tz", "ua", "ug", "uk", "us", "uy", "uz", "va", "vc", "ve", "vg", "vi", "vn",
    "vu", "wf", "ws", "ye", "yt", "za", "zm", "zw",
];

/// Common 3+ letter source, config, and asset file extensions that are NOT IANA TLDs
/// (sorted for binary search), so queries like `Cargo.toml`, `package.json`, `index.html`
/// go to the search engine instead of trying to navigate to `https://Cargo.toml/`.
const NON_TLD_FILE_EXTENSIONS: &[&str] = &[
    "adoc",
    "apk",
    "asc",
    "avi",
    "avif",
    "bak",
    "bash",
    "bat",
    "bib",
    "bin",
    "bmp",
    "bz2",
    "cer",
    "cfg",
    "cjs",
    "class",
    "cmake",
    "cmd",
    "conf",
    "config",
    "cpp",
    "crate",
    "crt",
    "csproj",
    "css",
    "csv",
    "cxx",
    "dart",
    "deb",
    "diff",
    "dll",
    "dmg",
    "doc",
    "docx",
    "ear",
    "egg",
    "elf",
    "env",
    "eot",
    "exe",
    "fish",
    "flac",
    "fsproj",
    "gem",
    "gif",
    "gql",
    "gradle",
    "graphql",
    "groovy",
    "hcl",
    "hpp",
    "htm",
    "html",
    "hxx",
    "ico",
    "ini",
    "ipa",
    "jar",
    "java",
    "jpeg",
    "jpg",
    "json",
    "json5",
    "jsonc",
    "jsx",
    "less",
    "lib",
    "lock",
    "log",
    "lua",
    "md5",
    "mdb",
    "mdx",
    "mjs",
    "mkv",
    "mp3",
    "mp4",
    "msi",
    "nix",
    "nupkg",
    "obj",
    "ogg",
    "orig",
    "otf",
    "out",
    "patch",
    "pbxproj",
    "pdb",
    "pdf",
    "pem",
    "perl",
    "php",
    "pkg",
    "png",
    "pptx",
    "prisma",
    "proto",
    "ps1",
    "psm1",
    "pyc",
    "pyo",
    "rar",
    "rej",
    "rlib",
    "rmeta",
    "rpm",
    "rst",
    "rtf",
    "sass",
    "scala",
    "scss",
    "sha256",
    "sig",
    "sln",
    "sql",
    "sqlite",
    "sqlite3",
    "svelte",
    "svg",
    "swift",
    "swo",
    "swp",
    "tar",
    "temp",
    "tex",
    "text",
    "tfvars",
    "tgz",
    "tif",
    "tiff",
    "tmp",
    "toml",
    "tsv",
    "tsx",
    "ttf",
    "txt",
    "vbproj",
    "vcxproj",
    "vue",
    "war",
    "wasm",
    "wat",
    "wav",
    "webm",
    "webp",
    "whl",
    "woff",
    "woff2",
    "xcodeproj",
    "xhtml",
    "xls",
    "xlsx",
    "xml",
    "xsl",
    "xslt",
    "yaml",
    "yml",
    "zig",
    "zsh",
];

fn is_valid_dns_label(label: &str) -> bool {
    let char_count = label.chars().count();
    if char_count == 0 || char_count > 63 {
        return false;
    }
    let mut chars = label.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let last = label.chars().next_back().unwrap_or(first);
    if !first.is_alphanumeric() || !last.is_alphanumeric() {
        return false;
    }
    label.chars().all(|c| c.is_alphanumeric() || c == '-')
}

fn is_valid_tld_label(tld: &str) -> bool {
    if tld.is_ascii() {
        let lower = tld.to_ascii_lowercase();
        if lower.len() == 2 {
            return IANA_CCTLDS.binary_search(&lower.as_str()).is_ok();
        }
        if lower.len() >= 3 && lower.len() <= 63 && lower.bytes().all(|b| b.is_ascii_alphabetic()) {
            return NON_TLD_FILE_EXTENSIONS
                .binary_search(&lower.as_str())
                .is_err();
        }
        if lower.starts_with("xn--")
            && lower.len() >= 6
            && lower.len() <= 63
            && lower[4..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && lower
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
        {
            return true;
        }
        false
    } else {
        let count = tld.chars().count();
        (2..=63).contains(&count) && tld.chars().all(|c| !c.is_ascii() && c.is_alphabetic())
    }
}

fn is_valid_domain_host(host: &str) -> bool {
    let clean_host = host.strip_suffix('.').unwrap_or(host);
    if clean_host.is_empty()
        || clean_host.ends_with('.')
        || clean_host.len() > 253
        || !clean_host.contains('.')
    {
        return false;
    }
    let labels: Vec<&str> = clean_host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(&tld) = labels.last() else {
        return false;
    };
    is_valid_tld_label(tld) && labels.iter().all(|label| is_valid_dns_label(label))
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

/// Formats a URL as `host[:port][/path][?query][#fragment]` without scheme or trailing slash
/// so distinct pages on the same host (e.g. `github.com/tokove/ove` and
/// `github.com/microsoft/vscode`) remain distinguishable when no unique page title is available.
pub fn format_url_host_and_path(raw_url: &str) -> String {
    format_url_host_and_path_inner(raw_url, false)
}

/// Same as [`format_url_host_and_path`], but preserves a non-root trailing slash (e.g.
/// `docs.local/api` vs `docs.local/api/`) so colliding paths remain distinguishable.
pub fn format_url_host_and_exact_path(raw_url: &str) -> String {
    format_url_host_and_path_inner(raw_url, true)
}

fn format_url_host_and_path_inner(raw_url: &str, keep_trailing_slash: bool) -> String {
    let trimmed = raw_url.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        let no_scheme = trimmed
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        return if keep_trailing_slash {
            no_scheme.to_string()
        } else {
            no_scheme.trim_end_matches('/').to_string()
        };
    };
    let mut out = format_display_host(&parsed);
    let path = if keep_trailing_slash {
        if parsed.path() == "/" {
            ""
        } else {
            parsed.path()
        }
    } else {
        parsed.path().trim_end_matches('/')
    };
    if !path.is_empty() {
        out.push_str(path);
    }
    if let Some(q) = parsed.query()
        && !q.is_empty()
    {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = parsed.fragment()
        && !f.is_empty()
    {
        out.push('#');
        out.push_str(f);
    }
    out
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

#[derive(Debug, Clone)]
enum PreprocessedChars {
    Ascii {
        lower: Box<[u8]>,
    },
    Unicode {
        orig: Box<[char]>,
        lower: Box<[char]>,
        aligned: bool,
        lower_str: Box<str>,
    },
}

#[derive(Debug, Clone)]
struct PreprocessedPath {
    path_idx: usize,
    char_mask: u64,
    basename_start: usize,
    char_len: usize,
    chars: PreprocessedChars,
}

/// Preprocessed path index built once during background workspace indexing so interactive
/// fuzzy filename queries scan zero-allocation lowercased buffers and retain only the top-K matches.
#[derive(Debug, Clone, Default)]
pub struct FileSearchIndex {
    entries: Vec<PreprocessedPath>,
}

impl FileSearchIndex {
    pub fn build(paths: &[String]) -> Self {
        let mut entries = Vec::with_capacity(paths.len());
        for (path_idx, path) in paths.iter().enumerate() {
            entries.push(preprocess_path(path_idx, path));
        }
        Self { entries }
    }

    pub fn search(&self, paths: &[String], query: &str, limit: usize) -> Vec<SearchMatch> {
        let (file_query, _) = parse_file_line_query(query);
        if file_query.is_empty() || limit == 0 || self.entries.is_empty() {
            return Vec::new();
        }

        let needle_is_ascii = file_query.is_ascii();
        let needle_ascii: Vec<u8> = if needle_is_ascii {
            file_query.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            Vec::new()
        };
        let needle_chars: Vec<char> = if needle_is_ascii {
            Vec::new()
        } else {
            file_query.to_lowercase().chars().collect()
        };
        let needle_mask = if needle_is_ascii {
            ascii_bytes_mask(&needle_ascii)
        } else {
            chars_mask(&needle_chars)
        };
        let needle_str_lower = if needle_is_ascii {
            String::new()
        } else {
            needle_chars.iter().collect()
        };

        let mut heap: BinaryHeap<HeapCandidate<'_>> = BinaryHeap::with_capacity(limit + 1);
        let mut scratch_indices: Vec<usize> = Vec::with_capacity(file_query.len().max(16));

        for (entry_idx, entry) in self.entries.iter().enumerate() {
            if (entry.char_mask & needle_mask) != needle_mask {
                continue;
            }
            let Some(path) = paths.get(entry.path_idx) else {
                continue;
            };
            let score = score_preprocessed(
                entry,
                path,
                needle_is_ascii,
                &needle_ascii,
                &needle_chars,
                &needle_str_lower,
                &mut scratch_indices,
            );
            let Some(score) = score else {
                continue;
            };
            let cand = HeapCandidate {
                score,
                path_len: path.len(),
                path: path.as_str(),
                entry_idx,
            };
            if heap.len() < limit {
                heap.push(cand);
            } else if let Some(worst) = heap.peek()
                && cand.is_better_than(worst)
            {
                heap.pop();
                heap.push(cand);
            }
        }

        let mut winners: Vec<HeapCandidate<'_>> = heap.into_vec();
        winners.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.path_len.cmp(&b.path_len))
                .then_with(|| a.path.cmp(b.path))
        });

        let mut out = Vec::with_capacity(winners.len());
        for win in winners {
            let entry = &self.entries[win.entry_idx];
            scratch_indices.clear();
            let _ = score_preprocessed(
                entry,
                win.path,
                needle_is_ascii,
                &needle_ascii,
                &needle_chars,
                &needle_str_lower,
                &mut scratch_indices,
            );
            out.push(SearchMatch {
                path: win.path.to_string(),
                score: win.score,
                matched_indices: scratch_indices.clone(),
            });
        }
        out
    }
}

/// Wrapper with inverted ordering so `BinaryHeap::peek()` always holds the *worst* entry
/// among the currently retained top-K candidates.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct HeapCandidate<'a> {
    score: i32,
    path_len: usize,
    path: &'a str,
    entry_idx: usize,
}

impl<'a> HeapCandidate<'a> {
    #[inline]
    fn is_better_than(&self, other: &Self) -> bool {
        self.score
            .cmp(&other.score)
            .then_with(|| other.path_len.cmp(&self.path_len))
            .then_with(|| other.path.cmp(self.path))
            == Ordering::Greater
    }
}

impl Ord for HeapCandidate<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by quality: worse candidate compares Greater so peek() returns worst.
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.path_len.cmp(&other.path_len))
            .then_with(|| self.path.cmp(other.path))
    }
}

impl PartialOrd for HeapCandidate<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
fn ascii_byte_bit(b: u8) -> u64 {
    match b {
        b'a'..=b'z' => 1u64 << (b - b'a'),
        b'A'..=b'Z' => 1u64 << (b - b'A'),
        b'0'..=b'9' => 1u64 << (26 + (b - b'0')),
        b'.' => 1u64 << 36,
        b'_' => 1u64 << 37,
        b'-' => 1u64 << 38,
        b'/' | b'\\' => 1u64 << 39,
        128..=255 => 1u64 << 63,
        _ => 0,
    }
}

#[inline]
fn ascii_bytes_mask(bytes: &[u8]) -> u64 {
    let mut mask = 0u64;
    for &b in bytes {
        mask |= ascii_byte_bit(b);
    }
    mask
}

#[inline]
fn chars_mask(chars: &[char]) -> u64 {
    let mut mask = 0u64;
    for &ch in chars {
        if ch.is_ascii() {
            mask |= ascii_byte_bit(ch as u8);
        } else {
            mask |= 1u64 << 63;
        }
    }
    mask
}

fn preprocess_path(path_idx: usize, path: &str) -> PreprocessedPath {
    if path.is_ascii() {
        let bytes = path.as_bytes();
        let mut lower = Vec::with_capacity(bytes.len());
        let mut mask = 0u64;
        let mut basename_start = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            let lb = b.to_ascii_lowercase();
            lower.push(lb);
            mask |= ascii_byte_bit(lb);
            if b == b'/' || b == b'\\' {
                basename_start = i + 1;
            }
        }
        PreprocessedPath {
            path_idx,
            char_mask: mask,
            basename_start,
            char_len: bytes.len(),
            chars: PreprocessedChars::Ascii {
                lower: lower.into_boxed_slice(),
            },
        }
    } else {
        let orig: Vec<char> = path.chars().collect();
        let lower: Vec<char> = orig.iter().flat_map(|c| c.to_lowercase()).collect();
        let aligned = lower.len() == orig.len();
        let mask = chars_mask(&lower);
        let basename_start = orig
            .iter()
            .rposition(|&c| c == '/' || c == '\\')
            .map(|i| i + 1)
            .unwrap_or(0);
        let lower_str: String = lower.iter().collect();
        PreprocessedPath {
            path_idx,
            char_mask: mask,
            basename_start,
            char_len: orig.len(),
            chars: PreprocessedChars::Unicode {
                orig: orig.into_boxed_slice(),
                lower: lower.into_boxed_slice(),
                aligned,
                lower_str: lower_str.into_boxed_str(),
            },
        }
    }
}

fn score_preprocessed(
    entry: &PreprocessedPath,
    orig_path: &str,
    needle_is_ascii: bool,
    needle_ascii: &[u8],
    needle_chars: &[char],
    needle_str_lower: &str,
    indices_buf: &mut Vec<usize>,
) -> Option<i32> {
    match &entry.chars {
        PreprocessedChars::Ascii { lower } => {
            if !needle_is_ascii {
                return None;
            }
            let orig = orig_path.as_bytes();
            if !find_subsequence_u8(lower, needle_ascii, entry.basename_start, indices_buf)
                && !find_subsequence_u8(lower, needle_ascii, 0, indices_buf)
            {
                return None;
            }
            Some(score_ascii_indices(orig, entry.basename_start, indices_buf))
        }
        PreprocessedChars::Unicode {
            orig,
            lower,
            aligned,
            lower_str,
        } => {
            if !*aligned {
                let matched = if needle_is_ascii {
                    let q = std::str::from_utf8(needle_ascii).unwrap_or("");
                    lower_str.contains(q)
                } else {
                    lower_str.contains(needle_str_lower)
                };
                indices_buf.clear();
                return matched.then_some(10);
            }
            let found = if needle_is_ascii {
                find_subsequence_char_ascii(lower, needle_ascii, entry.basename_start, indices_buf)
                    || find_subsequence_char_ascii(lower, needle_ascii, 0, indices_buf)
            } else {
                find_subsequence_char(lower, needle_chars, entry.basename_start, indices_buf)
                    || find_subsequence_char(lower, needle_chars, 0, indices_buf)
            };
            if !found {
                return None;
            }
            Some(score_char_indices(
                orig,
                entry.basename_start,
                entry.char_len,
                indices_buf,
            ))
        }
    }
}

#[inline]
fn find_subsequence_u8(lower: &[u8], needle: &[u8], start: usize, out: &mut Vec<usize>) -> bool {
    out.clear();
    let mut cursor = start;
    for &b in needle {
        let mut found = None;
        while cursor < lower.len() {
            if lower[cursor] == b {
                found = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        let Some(idx) = found else {
            return false;
        };
        out.push(idx);
    }
    true
}

#[inline]
fn find_subsequence_char_ascii(
    lower: &[char],
    needle: &[u8],
    start: usize,
    out: &mut Vec<usize>,
) -> bool {
    out.clear();
    let mut cursor = start;
    for &b in needle {
        let target = b as char;
        let mut found = None;
        while cursor < lower.len() {
            if lower[cursor] == target {
                found = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        let Some(idx) = found else {
            return false;
        };
        out.push(idx);
    }
    true
}

#[inline]
fn find_subsequence_char(
    lower: &[char],
    needle: &[char],
    start: usize,
    out: &mut Vec<usize>,
) -> bool {
    out.clear();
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
        let Some(idx) = found else {
            return false;
        };
        out.push(idx);
    }
    true
}

#[inline]
fn score_ascii_indices(orig: &[u8], basename_start: usize, indices: &[usize]) -> i32 {
    let mut score: i32 = 100;
    let mut prev: Option<usize> = None;

    for &idx in indices {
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
            let prev_b = orig[idx - 1];
            if matches!(prev_b, b'/' | b'\\' | b'_' | b'-' | b'.') {
                score += 20;
            } else if prev_b.is_ascii_lowercase() && orig[idx].is_ascii_uppercase() {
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

    let basename_len = orig.len().saturating_sub(basename_start);
    if indices.first().copied() == Some(basename_start) {
        score += 25;
        if indices.len() == basename_len {
            score += 40;
        }
    }

    score -= (orig.len() as i32) / 3;
    score
}

#[inline]
fn score_char_indices(
    haystack: &[char],
    basename_start: usize,
    char_len: usize,
    indices: &[usize],
) -> i32 {
    let mut score: i32 = 100;
    let mut prev: Option<usize> = None;

    for &idx in indices {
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

    let basename_len = char_len.saturating_sub(basename_start);
    if indices.first().copied() == Some(basename_start) {
        score += 25;
        if indices.len() == basename_len {
            score += 40;
        }
    }

    score -= (char_len as i32) / 3;
    score
}

/// Fast fuzzy file path search over a slice of paths.
/// For repeated queries over large projects, prefer [`FileSearchIndex::search`] (or `ProjectIndex::search_files`)
/// which reuses pre-lowercased paths and bitmasks built during workspace indexing.
pub fn fuzzy_search_files(paths: &[String], query: &str, limit: usize) -> Vec<SearchMatch> {
    let index = FileSearchIndex::build(paths);
    index.search(paths, query, limit)
}

#[inline]
fn contains_ascii_case_insensitive(haystack: &[u8], lower_needle: &[u8]) -> bool {
    let n = lower_needle.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first_lower = lower_needle[0];
    let first_upper = first_lower.to_ascii_uppercase();
    let last_start = haystack.len() - n;
    let mut i = 0;
    while i <= last_start {
        let b = haystack[i];
        if b == first_lower || b == first_upper {
            let mut j = 1;
            while j < n && haystack[i + j].to_ascii_lowercase() == lower_needle[j] {
                j += 1;
            }
            if j == n {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Searches indexed text files under `root` for case-insensitive substring matches of `query`,
/// cooperatively stopping and returning `None` as soon as `cancel` becomes `true`.
/// Skips binary files and files larger than 512 KiB to keep interactive queries fast.
pub fn search_project_text_cancellable(
    root: &Path,
    file_paths: &[String],
    query: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Option<Vec<TextSearchMatch>> {
    if cancel.load(AtomicOrdering::Relaxed) {
        return None;
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Some(Vec::new());
    }

    let ascii_needle: Option<Vec<u8>> = trimmed
        .is_ascii()
        .then(|| trimmed.bytes().map(|b| b.to_ascii_lowercase()).collect());
    let unicode_needle = if ascii_needle.is_none() {
        trimmed.to_lowercase()
    } else {
        String::new()
    };

    const MAX_SEARCH_FILE_BYTES: u64 = 512 * 1024;
    let mut results = Vec::new();

    for rel in file_paths {
        if cancel.load(AtomicOrdering::Relaxed) {
            return None;
        }
        if results.len() >= limit {
            break;
        }
        let Ok(FileOpenResult::Text { content, .. }) =
            read_code_file_with_limit(&root.join(rel), MAX_SEARCH_FILE_BYTES)
        else {
            continue;
        };
        if cancel.load(AtomicOrdering::Relaxed) {
            return None;
        }

        for (idx, line) in content.lines().enumerate() {
            if (idx & 0xff) == 0 && cancel.load(AtomicOrdering::Relaxed) {
                return None;
            }
            let matched = match &ascii_needle {
                Some(needle) => contains_ascii_case_insensitive(line.as_bytes(), needle),
                None => line.to_lowercase().contains(&unicode_needle),
            };
            if matched {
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

    if cancel.load(AtomicOrdering::Relaxed) {
        return None;
    }
    Some(results)
}

/// Searches indexed text files under `root` for case-insensitive substring matches of `query`.
/// Skips binary files and files larger than 512 KiB to keep interactive queries fast.
pub fn search_project_text(
    root: &Path,
    file_paths: &[String],
    query: &str,
    limit: usize,
) -> Vec<TextSearchMatch> {
    let never_cancel = AtomicBool::new(false);
    search_project_text_cancellable(root, file_paths, query, limit, &never_cancel)
        .unwrap_or_default()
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
        // Arbitrary valid ccTLDs, gTLDs, FQDNs (trailing root dot), and punycode TLDs open directly.
        assert!(IANA_CCTLDS.windows(2).all(|w| w[0] < w[1]));
        assert!(NON_TLD_FILE_EXTENSIONS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(
            resolve_web_search_input("www.example.ch"),
            WebSearchTarget::DirectUrl {
                url: "https://www.example.ch/".into(),
                display_host: "www.example.ch".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("example.com."),
            WebSearchTarget::DirectUrl {
                url: "https://example.com./".into(),
                display_host: "example.com.".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("example.com./docs"),
            WebSearchTarget::DirectUrl {
                url: "https://example.com./docs".into(),
                display_host: "example.com.".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("example.ch/docs?page=2"),
            WebSearchTarget::DirectUrl {
                url: "https://example.ch/docs?page=2".into(),
                display_host: "example.ch".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("docs.rs"),
            WebSearchTarget::DirectUrl {
                url: "https://docs.rs/".into(),
                display_host: "docs.rs".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("example.xn--p1ai"),
            WebSearchTarget::DirectUrl {
                url: "https://example.xn--p1ai/".into(),
                display_host: "example.xn--p1ai".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("192.168.1.10:8080/health"),
            WebSearchTarget::DirectUrl {
                url: "http://192.168.1.10:8080/health".into(),
                display_host: "192.168.1.10:8080".into(),
            }
        );
        // Keywords, code/config filenames, malformed dots, versions, emails, and paths go to Google.
        for kw in [
            "Cargo.toml",
            "package.json",
            "index.html",
            "styles.css",
            "main.go",
            "app.ts",
            "index.js",
            "example.com..",
            "com.",
            "rust",
            "v1.2.3",
            "0.11.0",
            "foo_bar.rs",
            "alice@example.ch",
            "src/main.rs",
            ".env",
            "std::vec::Vec",
        ] {
            assert!(
                matches!(
                    resolve_web_search_input(kw),
                    WebSearchTarget::SearchQuery { .. }
                ),
                "expected SearchQuery for {kw}"
            );
        }
        assert_eq!(
            resolve_web_search_input("rust gpui uniform_list"),
            WebSearchTarget::SearchQuery {
                query: "rust gpui uniform_list".into(),
                url: "https://www.google.com/search?q=rust+gpui+uniform_list".into(),
            }
        );
        assert_eq!(
            resolve_web_search_input("a+b & c"),
            WebSearchTarget::SearchQuery {
                query: "a+b & c".into(),
                url: "https://www.google.com/search?q=a%2Bb+%26+c".into(),
            }
        );
        assert_eq!(
            extract_web_search_query("https://www.google.com/search?q=gpui+editor"),
            Some("gpui editor".into())
        );
        assert_eq!(
            extract_web_search_query(
                "https://www.google.com/search?q=gpui+editor&sca_esv=123&sei=abc"
            ),
            Some("gpui editor".into())
        );
        assert_eq!(
            extract_web_search_query("https://google.co.jp/search?hl=en&q=rust+wry"),
            Some("rust wry".into())
        );
        // Non-Google or local/dev hosts and non-HTTPS/custom-port URLs must never be misclassified.
        assert_eq!(
            extract_web_search_query("http://google.local/search?q=project-index"),
            None
        );
        assert_eq!(
            extract_web_search_query("https://google.local/search?q=project-index"),
            None
        );
        assert_eq!(
            extract_web_search_query("https://google.com:8443/search?q=project-index"),
            None
        );
        assert_eq!(
            extract_web_search_query("http://www.google.com/search?q=project-index"),
            None
        );
        assert_eq!(
            extract_web_search_query("https://github.com/tokove/ove?q=gpui"),
            None
        );
        // Disambiguator surfaces pagination and arbitrary filter parameters (like `as_epq`)
        // without mentioning the search engine name.
        assert_eq!(
            format_web_search_disambiguator(
                "https://www.google.com/search?q=rust&sca_esv=123&sei=abc"
            ),
            None
        );
        assert_eq!(
            format_web_search_disambiguator("https://www.google.com/search?q=rust&start=10")
                .as_deref(),
            Some("page 2")
        );
        assert_eq!(
            format_web_search_disambiguator(
                "https://www.google.com/search?q=rust&as_epq=ownership"
            )
            .as_deref(),
            Some("as_epq=ownership")
        );
    }

    #[test]
    fn formats_url_host_and_path_for_same_site_disambiguation() {
        assert_eq!(
            format_url_host_and_path("https://github.com/tokove/ove"),
            "github.com/tokove/ove"
        );
        assert_eq!(
            format_url_host_and_path("https://github.com/microsoft/vscode/"),
            "github.com/microsoft/vscode"
        );
        assert_eq!(
            format_url_host_and_path("https://github.com/"),
            "github.com"
        );
        assert_eq!(
            format_url_host_and_path("http://localhost:3000/"),
            "localhost:3000"
        );
        assert_eq!(
            format_url_host_and_path("http://localhost:3000/spa/view-b"),
            "localhost:3000/spa/view-b"
        );
        assert_eq!(
            format_url_host_and_path("https://news.ycombinator.com/item?id=123#top"),
            "news.ycombinator.com/item?id=123#top"
        );
        assert_eq!(
            format_url_host_and_exact_path("https://docs.local/api"),
            "docs.local/api"
        );
        assert_eq!(
            format_url_host_and_exact_path("https://docs.local/api/"),
            "docs.local/api/"
        );
        assert_eq!(
            format_url_host_and_exact_path("https://docs.local/api/?v=2"),
            "docs.local/api/?v=2"
        );
        assert_eq!(
            format_url_host_and_exact_path("https://docs.local/"),
            "docs.local"
        );
    }

    #[test]
    fn preindexed_file_search_retains_top_50_across_40k_paths_and_handles_unicode() {
        let mut paths = Vec::with_capacity(40_005);
        for i in 0..40_000 {
            paths.push(format!(
                "packages/mod_{:03}/src/component_{:05}.rs",
                i / 200,
                i
            ));
        }
        paths.push("crates/ove-app/src/workbench.rs".into());
        paths.push("docs/中文说明.md".into());
        paths.sort();

        let index = FileSearchIndex::build(&paths);
        let hits = index.search(&paths, "workbench.rs", 50);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].path, "crates/ove-app/src/workbench.rs");

        // Broad query matching tens of thousands of files strictly retains only the best 50.
        let broad = index.search(&paths, "comp", 50);
        assert_eq!(broad.len(), 50);
        for pair in broad.windows(2) {
            assert!(
                pair[0].score > pair[1].score
                    || (pair[0].score == pair[1].score && pair[0].path.len() <= pair[1].path.len())
            );
        }

        // Unicode / CJK query matches preprocessed Unicode paths accurately.
        let cjk = index.search(&paths, "中文", 50);
        assert_eq!(cjk.len(), 1);
        assert_eq!(cjk[0].path, "docs/中文说明.md");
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
        assert_eq!(
            parse_file_line_query("workbench.rs:42"),
            ("workbench.rs", Some(42))
        );
        assert_eq!(
            parse_file_line_query("src/main.rs:0"),
            ("src/main.rs:0", None)
        );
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

        let text_hits =
            search_project_text(&dir, &["a.rs".into(), "bin.dat".into()], "focusguard", 20);
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].path, "a.rs");
        assert_eq!(text_hits[0].line_number, 2);
        assert!(text_hits[0].line_text.contains("FocusGuard"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellable_text_search_aborts_immediately_and_supports_ascii_and_unicode() {
        let dir =
            std::env::temp_dir().join(format!("ove_text_search_cancel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("notes.txt"),
            "alpha\naaaaaB needle\nCafé Latte\n中文搜索测试\n",
        )
        .unwrap();

        let files = vec!["notes.txt".to_string()];

        // Pre-cancelled token immediately stops and returns None.
        let cancelled = AtomicBool::new(true);
        assert!(search_project_text_cancellable(&dir, &files, "alpha", 20, &cancelled).is_none());

        // Active token finds overlapping ASCII case-insensitive prefix (`aaab` inside `aaaaaB`).
        let active = AtomicBool::new(false);
        let ascii_hits =
            search_project_text_cancellable(&dir, &files, "AAAB", 20, &active).unwrap();
        assert_eq!(ascii_hits.len(), 1);
        assert_eq!(ascii_hits[0].line_number, 2);

        // Unicode case-insensitive and CJK queries work accurately too.
        let uni_hits = search_project_text_cancellable(&dir, &files, "café", 20, &active).unwrap();
        assert_eq!(uni_hits.len(), 1);
        assert_eq!(uni_hits[0].line_number, 3);

        let cjk_hits = search_project_text_cancellable(&dir, &files, "搜索", 20, &active).unwrap();
        assert_eq!(cjk_hits.len(), 1);
        assert_eq!(cjk_hits[0].line_number, 4);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
