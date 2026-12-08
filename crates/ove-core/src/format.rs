#[cfg(windows)]
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const FORMAT_TIMEOUT: Duration = Duration::from_secs(3);

/// Outcome of attempting to format a source buffer with an available external formatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatOutcome {
    /// Formatter produced updated LF-normalized source text.
    Formatted {
        text: String,
        formatter: &'static str,
    },
    /// Formatter succeeded and confirmed the buffer is already formatted.
    Unchanged { formatter: &'static str },
    /// No formatter is configured or installed for this language.
    Unavailable,
    /// A formatter was invoked but failed (e.g. syntax error) or timed out.
    Failed {
        formatter: &'static str,
        reason: String,
    },
}

#[derive(Debug, Clone)]
struct FormatterSpec {
    name: &'static str,
    bin: &'static str,
    args: Vec<String>,
    prefer_node_modules: bool,
}

/// Returns `true` if `language` has at least one known formatter candidate that we may probe.
pub fn language_has_formatter_candidates(language: &str) -> bool {
    matches!(
        language,
        "rust"
            | "typescript"
            | "tsx"
            | "javascript"
            | "json"
            | "css"
            | "html"
            | "markdown"
            | "yaml"
            | "python"
            | "go"
            | "toml"
            | "c"
            | "cpp"
            | "java"
            | "csharp"
            | "zig"
            | "lua"
            | "bash"
    )
}

/// Formats `content` using the best available formatter for `language` (workspace-local
/// `node_modules/.bin` or system `PATH`), returning [`FormatOutcome::Unavailable`] when no
/// formatter is installed. Never modifies disk directly.
pub fn format_code(
    workspace_root: &Path,
    file_path: &Path,
    language: &str,
    content: &str,
) -> FormatOutcome {
    let specs = candidate_formatters(workspace_root, file_path, language);
    if specs.is_empty() {
        return FormatOutcome::Unavailable;
    }

    for spec in specs {
        let Some(resolved_bin) = resolve_tool_path(spec.bin, workspace_root, spec.prefer_node_modules)
        else {
            continue;
        };
        let cwd = file_path
            .parent()
            .filter(|p| p.is_dir())
            .unwrap_or(workspace_root);
        return run_formatter_process(spec.name, &resolved_bin, &spec.args, cwd, content);
    }

    FormatOutcome::Unavailable
}

fn candidate_formatters(
    workspace_root: &Path,
    file_path: &Path,
    language: &str,
) -> Vec<FormatterSpec> {
    let file_str = file_path.to_string_lossy().to_string();
    let has_biome_config = workspace_root.join("biome.json").is_file()
        || workspace_root.join("biome.jsonc").is_file();

    match language {
        "rust" => {
            let mut args = vec!["--emit".to_string(), "stdout".to_string()];
            if let Some(edition) = detect_rust_edition(file_path, workspace_root) {
                args.push("--edition".to_string());
                args.push(edition);
            }
            vec![FormatterSpec {
                name: "rustfmt",
                bin: "rustfmt",
                args,
                prefer_node_modules: false,
            }]
        }
        "typescript" | "tsx" | "javascript" | "json" | "css" => {
            let biome = FormatterSpec {
                name: "biome",
                bin: "biome",
                args: vec![
                    "format".to_string(),
                    "--stdin-file-path".to_string(),
                    file_str.clone(),
                ],
                prefer_node_modules: true,
            };
            let prettier = FormatterSpec {
                name: "prettier",
                bin: "prettier",
                args: vec!["--stdin-filepath".to_string(), file_str.clone()],
                prefer_node_modules: true,
            };
            let dprint = FormatterSpec {
                name: "dprint",
                bin: "dprint",
                args: vec!["fmt".to_string(), "--stdin".to_string(), file_str],
                prefer_node_modules: true,
            };
            if has_biome_config {
                vec![biome, prettier, dprint]
            } else {
                vec![prettier, biome, dprint]
            }
        }
        "html" | "markdown" | "yaml" => vec![
            FormatterSpec {
                name: "prettier",
                bin: "prettier",
                args: vec!["--stdin-filepath".to_string(), file_str.clone()],
                prefer_node_modules: true,
            },
            FormatterSpec {
                name: "dprint",
                bin: "dprint",
                args: vec!["fmt".to_string(), "--stdin".to_string(), file_str],
                prefer_node_modules: true,
            },
        ],
        "python" => vec![
            FormatterSpec {
                name: "ruff",
                bin: "ruff",
                args: vec![
                    "format".to_string(),
                    "--stdin-filename".to_string(),
                    file_str.clone(),
                    "-".to_string(),
                ],
                prefer_node_modules: false,
            },
            FormatterSpec {
                name: "black",
                bin: "black",
                args: vec![
                    "--quiet".to_string(),
                    "--stdin-filename".to_string(),
                    file_str,
                    "-".to_string(),
                ],
                prefer_node_modules: false,
            },
        ],
        "go" => vec![FormatterSpec {
            name: "gofmt",
            bin: "gofmt",
            args: Vec::new(),
            prefer_node_modules: false,
        }],
        "toml" => vec![
            FormatterSpec {
                name: "taplo",
                bin: "taplo",
                args: vec!["fmt".to_string(), "-".to_string()],
                prefer_node_modules: false,
            },
            FormatterSpec {
                name: "dprint",
                bin: "dprint",
                args: vec!["fmt".to_string(), "--stdin".to_string(), file_str],
                prefer_node_modules: true,
            },
        ],
        "c" | "cpp" | "java" | "csharp" => vec![FormatterSpec {
            name: "clang-format",
            bin: "clang-format",
            args: vec![format!("--assume-filename={file_str}")],
            prefer_node_modules: false,
        }],
        "zig" => vec![FormatterSpec {
            name: "zig fmt",
            bin: "zig",
            args: vec!["fmt".to_string(), "--stdin".to_string()],
            prefer_node_modules: false,
        }],
        "lua" => vec![FormatterSpec {
            name: "stylua",
            bin: "stylua",
            args: vec!["--stdin-filepath".to_string(), file_str, "-".to_string()],
            prefer_node_modules: false,
        }],
        "bash" => vec![FormatterSpec {
            name: "shfmt",
            bin: "shfmt",
            args: vec!["-".to_string()],
            prefer_node_modules: false,
        }],
        _ => Vec::new(),
    }
}

/// Detects the Rust edition from the nearest enclosing `Cargo.toml` (falling back to the
/// workspace root's `[workspace.package]` edition when `edition.workspace = true`).
pub(crate) fn detect_rust_edition(file_path: &Path, workspace_root: &Path) -> Option<String> {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file()
            && let Ok(text) = std::fs::read_to_string(&manifest)
        {
            if let Some(ed) = parse_cargo_edition(&text) {
                return Some(ed);
            }
            if text.contains("edition.workspace")
                && let Ok(ws_text) = std::fs::read_to_string(workspace_root.join("Cargo.toml"))
                && let Some(ed) = parse_cargo_edition(&ws_text)
            {
                return Some(ed);
            }
        }
        if dir == workspace_root {
            break;
        }
        cur = dir.parent();
    }
    if let Ok(ws_text) = std::fs::read_to_string(workspace_root.join("Cargo.toml")) {
        return parse_cargo_edition(&ws_text);
    }
    None
}

fn parse_cargo_edition(toml_text: &str) -> Option<String> {
    for line in toml_text.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let Some((lhs, rhs)) = trimmed.split_once('=') else {
            continue;
        };
        if lhs.trim() != "edition" {
            continue;
        }
        let val = rhs.trim().trim_matches('"').trim_matches('\'');
        if matches!(val, "2015" | "2018" | "2021" | "2024") {
            return Some(val.to_string());
        }
    }
    None
}

fn resolve_tool_path(
    bin: &str,
    workspace_root: &Path,
    prefer_node_modules: bool,
) -> Option<PathBuf> {
    if prefer_node_modules {
        let local_bin = workspace_root.join("node_modules").join(".bin");
        if let Some(found) = find_executable_in_dir(&local_bin, bin) {
            return Some(found);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = find_executable_in_dir(&dir, bin) {
                return Some(found);
            }
        }
    }

    // Fallback for GUI-launched sessions where `~/.cargo/bin` wasn't inherited into PATH.
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let cargo_bin = PathBuf::from(home).join(".cargo").join("bin");
        if let Some(found) = find_executable_in_dir(&cargo_bin, bin) {
            return Some(found);
        }
    }

    None
}

fn find_executable_in_dir(dir: &Path, bin: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }

    #[cfg(windows)]
    {
        for ext in [".exe", ".cmd", ".bat"] {
            let candidate = dir.join(format!("{bin}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return Some(candidate);
        }
        None
    }
}

fn configure_command(bin_path: &Path, args: &[String], cwd: &Path) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let is_batch = bin_path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        let mut c = if is_batch {
            let mut batch_cmd = Command::new("cmd");
            batch_cmd.arg("/C").arg(bin_path);
            batch_cmd
        } else {
            Command::new(bin_path)
        };
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let mut c = Command::new(bin_path);
            // Put the formatter and any grandchildren in their own process group so timeout
            // cleanup can terminate grandchildren that inherited stdout/stderr pipes.
            c.process_group(0);
            c
        }
        #[cfg(not(unix))]
        {
            Command::new(bin_path)
        }
    };

    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn terminate_process_tree(child: &mut Child, child_pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/PID", &child_pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = child.kill();
        let _ = child.try_wait();
    }

    #[cfg(unix)]
    {
        unsafe extern "C" {
            #[link_name = "kill"]
            fn posix_kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let _ = child.kill();
        // Signal the isolated process group (`-pgid`, guaranteed <= -2) so grandchildren
        // that inherited stdout/stderr pipes are terminated even if the wrapper exited.
        if let Ok(pid) = i32::try_from(child_pid)
            && pid > 1
        {
            unsafe {
                posix_kill(-pid, SIGKILL);
            }
        }
        let _ = child.try_wait();
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = child_pid;
        let _ = child.kill();
        let _ = child.try_wait();
    }
}

fn run_formatter_process(
    formatter_name: &'static str,
    bin_path: &Path,
    args: &[String],
    cwd: &Path,
    content: &str,
) -> FormatOutcome {
    run_formatter_process_with_timeout(formatter_name, bin_path, args, cwd, content, FORMAT_TIMEOUT)
}

fn run_formatter_process_with_timeout(
    formatter_name: &'static str,
    bin_path: &Path,
    args: &[String],
    cwd: &Path,
    content: &str,
    timeout: Duration,
) -> FormatOutcome {
    let mut cmd = configure_command(bin_path, args, cwd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return FormatOutcome::Unavailable;
        }
        Err(err) => {
            return FormatOutcome::Failed {
                formatter: formatter_name,
                reason: err.to_string(),
            };
        }
    };
    let child_pid = child.id();

    // Pipe stdin, stdout, and stderr concurrently so large buffers never deadlock.
    // Reader threads report over bounded channels so we NEVER block indefinitely in `.join()`
    // if a grandchild process inherited stdout/stderr pipes after the parent exited or died.
    let input_bytes = content.as_bytes().to_vec();
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input_bytes);
        });
    }
    let (stdout_tx, stdout_rx) = mpsc::sync_channel::<Vec<u8>>(1);
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
            let _ = stdout_tx.send(buf);
        });
    } else {
        let _ = stdout_tx.send(Vec::new());
    }
    let (stderr_tx, stderr_rx) = mpsc::sync_channel::<Vec<u8>>(1);
    if let Some(mut stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stderr, &mut buf);
            let _ = stderr_tx.send(buf);
        });
    } else {
        let _ = stderr_tx.send(Vec::new());
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    terminate_process_tree(&mut child, child_pid);
                    return FormatOutcome::Failed {
                        formatter: formatter_name,
                        reason: "Formatter timed out".to_string(),
                    };
                }
                let sleep_for = (deadline - now).min(Duration::from_millis(8));
                std::thread::sleep(sleep_for);
            }
            Err(err) => break Err(err.to_string()),
        }
    };

    let recv_until_deadline = |rx: mpsc::Receiver<Vec<u8>>| -> Result<Vec<u8>, ()> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(bytes) => Ok(bytes),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Vec::new()),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(()),
        }
    };

    let Ok(stdout_bytes) = recv_until_deadline(stdout_rx) else {
        terminate_process_tree(&mut child, child_pid);
        return FormatOutcome::Failed {
            formatter: formatter_name,
            reason: "Formatter timed out".to_string(),
        };
    };
    let Ok(stderr_bytes) = recv_until_deadline(stderr_rx) else {
        terminate_process_tree(&mut child, child_pid);
        return FormatOutcome::Failed {
            formatter: formatter_name,
            reason: "Formatter timed out".to_string(),
        };
    };

    let status = match status {
        Ok(s) => s,
        Err(reason) => {
            return FormatOutcome::Failed {
                formatter: formatter_name,
                reason,
            };
        }
    };

    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        let first_line = stderr_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("formatter exited with error");
        return FormatOutcome::Failed {
            formatter: formatter_name,
            reason: first_line.to_string(),
        };
    }

    let Ok(raw_out) = String::from_utf8(stdout_bytes) else {
        return FormatOutcome::Failed {
            formatter: formatter_name,
            reason: "Formatter returned non-UTF-8 output".to_string(),
        };
    };

    // Normalize line endings to LF for the editor buffer; target EOL is re-applied on save.
    let formatted_lf = raw_out.replace("\r\n", "\n");
    let input_lf = content.replace("\r\n", "\n");
    if formatted_lf == input_lf {
        FormatOutcome::Unchanged {
            formatter: formatter_name,
        }
    } else {
        FormatOutcome::Formatted {
            text: formatted_lf,
            formatter: formatter_name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rust_edition_from_crate_and_workspace_manifests() {
        let dir = std::env::temp_dir().join(format!("ove_fmt_edition_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let crate_dir = dir.join("crates").join("demo").join("src");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\n[workspace.package]\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates").join("demo").join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition.workspace = true\n",
        )
        .unwrap();

        let file = crate_dir.join("lib.rs");
        assert_eq!(detect_rust_edition(&file, &dir).as_deref(), Some("2024"));

        // Crate-specific edition overrides workspace edition.
        std::fs::write(
            dir.join("crates").join("demo").join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\n",
        )
        .unwrap();
        assert_eq!(detect_rust_edition(&file, &dir).as_deref(), Some("2021"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn returns_unavailable_for_plain_text_and_formats_rust_when_rustfmt_present() {
        let dir = std::env::temp_dir().join(format!("ove_fmt_run_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2024\"\n",
        )
        .unwrap();

        let txt_path = dir.join("notes.txt");
        assert_eq!(
            format_code(&dir, &txt_path, "text", "hello   world\n"),
            FormatOutcome::Unavailable
        );
        assert!(!language_has_formatter_candidates("text"));
        assert!(language_has_formatter_candidates("rust"));

        let rs_path = dir.join("main.rs");
        match format_code(&dir, &rs_path, "rust", "fn main(){let x=1;println!(\"{x}\");}\n") {
            FormatOutcome::Formatted { text, formatter } => {
                assert_eq!(formatter, "rustfmt");
                assert!(text.contains("fn main() {\n"));
                // Formatting already-formatted output returns Unchanged.
                assert_eq!(
                    format_code(&dir, &rs_path, "rust", &text),
                    FormatOutcome::Unchanged {
                        formatter: "rustfmt"
                    }
                );
            }
            FormatOutcome::Unavailable => {
                // Acceptable in minimal CI environments without rustfmt installed.
            }
            other => panic!("unexpected format outcome: {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn formatter_timeout_enforces_hard_deadline_even_when_grandchild_holds_pipes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "ove_fmt_timeout_pipe_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Wrapper exits 0 immediately while a background grandchild still holds stdout/stderr open for 5s.
        let wrapper = dir.join("leaky-wrapper.sh");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\necho 'fn main() {}'\nsleep 5 &\nexit 0\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&wrapper).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&wrapper, perms).unwrap();

        let started = Instant::now();
        let outcome = run_formatter_process_with_timeout(
            "leaky-wrapper",
            &wrapper,
            &[],
            &dir,
            "fn main(){}\n",
            Duration::from_millis(250),
        );
        let elapsed = started.elapsed();

        assert_eq!(
            outcome,
            FormatOutcome::Failed {
                formatter: "leaky-wrapper",
                reason: "Formatter timed out".to_string(),
            }
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "expected hard timeout near 250ms, took {elapsed:?}"
        );

        // Directly hanging formatter also terminates strictly at the deadline.
        let hanger = dir.join("hang-wrapper.sh");
        std::fs::write(&hanger, "#!/bin/sh\nsleep 5\n").unwrap();
        let mut perms = std::fs::metadata(&hanger).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hanger, perms).unwrap();

        let started2 = Instant::now();
        let outcome2 = run_formatter_process_with_timeout(
            "hang-wrapper",
            &hanger,
            &[],
            &dir,
            "fn main(){}\n",
            Duration::from_millis(250),
        );
        let elapsed2 = started2.elapsed();
        assert_eq!(
            outcome2,
            FormatOutcome::Failed {
                formatter: "hang-wrapper",
                reason: "Formatter timed out".to_string(),
            }
        );
        assert!(
            elapsed2 < Duration::from_secs(2),
            "expected hard timeout near 250ms for hanging child, took {elapsed2:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
