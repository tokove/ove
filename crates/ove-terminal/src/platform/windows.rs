use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr;

use alacritty_terminal::tty::{Options, Pty, Shell};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

/// Selects the best available interactive Windows shell (`pwsh.exe`, then `powershell.exe`,
/// falling back to `cmd.exe`).
pub fn default_shell() -> Shell {
    if program_exists_in_path("pwsh.exe") {
        Shell::new("pwsh.exe".to_string(), super::powershell_launch_args())
    } else if program_exists_in_path("powershell.exe") {
        Shell::new(
            "powershell.exe".to_string(),
            super::powershell_launch_args(),
        )
    } else {
        Shell::new("cmd.exe".to_string(), Vec::new())
    }
}

pub fn default_shell_label() -> &'static str {
    if program_exists_in_path("pwsh.exe") {
        "pwsh"
    } else if program_exists_in_path("powershell.exe") {
        "powershell"
    } else {
        "cmd"
    }
}

pub fn build_tty_options(cwd: PathBuf) -> Options {
    let cwd = super::normalize_shell_cwd(cwd);
    let mut env = HashMap::new();
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    env.insert("COLORTERM".to_string(), "truecolor".to_string());
    env.insert("OVE_TERMINAL".to_string(), "1".to_string());

    Options {
        shell: Some(default_shell()),
        working_directory: Some(cwd),
        drain_on_exit: false,
        env,
        escape_args: true,
    }
}

/// Owns a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Dropping this guard terminates the shell and every descendant process spawned inside
/// the terminal pane so closing a pane or exiting `ove` leaves zero orphaned processes.
pub struct ProcessCleanupGuard {
    job: HANDLE,
}

unsafe impl Send for ProcessCleanupGuard {}
unsafe impl Sync for ProcessCleanupGuard {}

impl ProcessCleanupGuard {
    pub fn attach(pty: &Pty) -> Option<Self> {
        let child_handle = pty.child_watcher().raw_handle();
        if child_handle.is_null() || child_handle == INVALID_HANDLE_VALUE {
            return None;
        }

        // SAFETY: Standard Win32 Job Object lifecycle on valid process handle.
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return None;
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }

            // Assigning can fail if the parent process is already inside a restricted job
            // without nested-job support (pre-Win8); on Win10/11 nested jobs succeed.
            if AssignProcessToJobObject(job, child_handle) == 0 {
                CloseHandle(job);
                return None;
            }

            Some(Self { job })
        }
    }
}

impl Drop for ProcessCleanupGuard {
    fn drop(&mut self) {
        if !self.job.is_null() && self.job != INVALID_HANDLE_VALUE {
            // SAFETY: Owned Win32 job handle; closing terminates all assigned processes.
            unsafe {
                CloseHandle(self.job);
            }
            self.job = ptr::null_mut();
        }
    }
}

fn program_exists_in_path(exe: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(exe).is_file())
}
