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
    use super::normalize_shell_cwd;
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
}
