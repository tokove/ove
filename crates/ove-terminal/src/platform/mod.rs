use std::path::PathBuf;

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`) so shells
/// such as PowerShell start in standard filesystem paths and relative-path cmdlets work.
pub fn normalize_shell_cwd(cwd: PathBuf) -> PathBuf {
    let raw = cwd.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    cwd
}

/// Startup command passed to Windows PowerShell / pwsh (`-NoLogo -NoExit -Command ...`)
/// so ConPTY's input/output console code pages switch to UTF-8 (65001) before the first
/// prompt renders, preventing CJK wide-character width desync between ConPTY and the grid.
pub const POWERSHELL_UTF8_INIT: &str = "try { $u = New-Object System.Text.UTF8Encoding $false; $OutputEncoding = $u; [Console]::InputEncoding = $u; [Console]::OutputEncoding = $u } catch {}";

/// Builds the argument vector used when launching PowerShell on Windows.
pub fn powershell_launch_args() -> Vec<String> {
    vec![
        "-NoLogo".to_string(),
        "-NoExit".to_string(),
        "-Command".to_string(),
        POWERSHELL_UTF8_INIT.to_string(),
    ]
}

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{ProcessCleanupGuard, build_tty_options, default_shell_label};

#[cfg(not(target_os = "windows"))]
mod unix;
#[cfg(not(target_os = "windows"))]
pub use unix::{ProcessCleanupGuard, build_tty_options, default_shell_label};

#[cfg(test)]
mod tests {
    use super::{POWERSHELL_UTF8_INIT, normalize_shell_cwd, powershell_launch_args};
    use std::path::PathBuf;

    #[test]
    fn normalizes_windows_verbatim_cwd_paths() {
        assert_eq!(
            normalize_shell_cwd(PathBuf::from(r"\\?\C:\work\sample")),
            PathBuf::from(r"C:\work\sample")
        );
        assert_eq!(
            normalize_shell_cwd(PathBuf::from(r"\\?\UNC\files\proj")),
            PathBuf::from(r"\\files\proj")
        );
    }

    #[test]
    fn powershell_launch_args_initialize_utf8_without_quotes() {
        let args = powershell_launch_args();
        assert_eq!(args[0], "-NoLogo");
        assert_eq!(args[1], "-NoExit");
        assert_eq!(args[2], "-Command");
        assert_eq!(args[3], POWERSHELL_UTF8_INIT);
        assert!(!args[3].contains('"'));
        assert!(args[3].contains("OutputEncoding"));
        assert!(args[3].contains("InputEncoding"));
    }
}
