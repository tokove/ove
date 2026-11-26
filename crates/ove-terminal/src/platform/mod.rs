#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{ProcessCleanupGuard, build_tty_options, default_shell_label};

#[cfg(not(target_os = "windows"))]
mod unix;
#[cfg(not(target_os = "windows"))]
pub use unix::{ProcessCleanupGuard, build_tty_options, default_shell_label};
