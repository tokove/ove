use std::collections::HashMap;
use std::path::PathBuf;

use alacritty_terminal::tty::{Options, Pty, Shell};

pub fn default_shell() -> Shell {
    let program = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/bash".to_string());
    Shell::new(program, Vec::new())
}

pub fn default_shell_label() -> &'static str {
    "shell"
}

pub fn build_tty_options(cwd: PathBuf) -> Options {
    let mut env = HashMap::new();
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    env.insert("COLORTERM".to_string(), "truecolor".to_string());
    env.insert("OVE_TERMINAL".to_string(), "1".to_string());

    Options {
        shell: Some(default_shell()),
        working_directory: Some(cwd),
        drain_on_exit: false,
        env,
    }
}

/// On Unix, dropping `alacritty_terminal::tty::Pty` sends `SIGHUP` to the child process group.
pub struct ProcessCleanupGuard;

impl ProcessCleanupGuard {
    pub fn attach(_pty: &Pty) -> Option<Self> {
        Some(Self)
    }
}
