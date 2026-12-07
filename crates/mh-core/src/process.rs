use std::sync::OnceLock;
use tokio::process::Command;

static CHILD_POLICY: OnceLock<fn(&mut Command)> = OnceLock::new();

pub fn set_child_process_policy(policy: fn(&mut Command)) {
    let _ = CHILD_POLICY.set(policy);
}

/// Configures OS-specific process-group isolation on a `Command` prior to spawning.
pub fn prepare_isolated_command(cmd: &mut Command) {
    if let Some(policy) = CHILD_POLICY.get() {
        policy(cmd);
    }
    prepare_process_tree(cmd);
}

pub fn prepare_process_tree(cmd: &mut Command) {
    cmd.envs(crate::outbound_proxy::environment());
    #[cfg(unix)]
    {
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            // SAFETY: prctl(PR_SET_PDEATHSIG, SIGTERM) is async-signal-safe in pre_exec
            // and guarantees child termination if the parent Rust process dies.
            unsafe {
                cmd.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }
        }
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
}

/// Cross-platform child process tree lifetime guard.
/// - Windows: binds child process into a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// - macOS & Linux: tracks the dedicated process group ID and sends `SIGTERM` -> `SIGKILL` to `killpg`.
pub struct ProcessTreeGuard {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(unix)]
    pgid: Option<i32>,
}

// SAFETY: On Windows, the owned Win32 Job Object handle is synchronized by external owner
// ownership and only closed on Drop or terminated via TerminateJobObject. `&ProcessTreeGuard`
// exposes no shared access to `self.job` (all operations require `&mut self` or `Drop`).
#[cfg(windows)]
unsafe impl Send for ProcessTreeGuard {}
#[cfg(windows)]
unsafe impl Sync for ProcessTreeGuard {}

impl ProcessTreeGuard {
    pub fn attach(child: &tokio::process::Child) -> Self {
        #[cfg(windows)]
        {
            Self::attach_windows(child.raw_handle())
        }

        #[cfg(unix)]
        {
            Self::attach_process_group(child.id())
        }
    }

    #[cfg(windows)]
    pub fn attach_windows(handle: Option<std::os::windows::io::RawHandle>) -> Self {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        let mut job: HANDLE = std::ptr::null_mut();
        // SAFETY: Standard Win32 Job Object creation and handle assignment for the spawned child.
        unsafe {
            let created = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !created.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    created,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok != 0
                    && let Some(raw_proc) = handle
                {
                    let proc_handle: HANDLE = raw_proc.cast();
                    if AssignProcessToJobObject(created, proc_handle) != 0 {
                        job = created;
                    }
                }
                if job.is_null() {
                    CloseHandle(created);
                }
            }
        }
        Self { job }
    }

    #[cfg(unix)]
    pub fn attach_process_group(pid: Option<u32>) -> Self {
        Self {
            pgid: pid
                .and_then(|id| i32::try_from(id).ok())
                .filter(|&id| id > 0),
        }
    }

    /// Disarm after reaping a command whose invocation cannot leave descendants.
    #[cfg(unix)]
    pub fn disarm(&mut self) {
        self.pgid = None;
    }

    pub fn kill_tree(&mut self) {
        self.terminate_tree(false);
    }

    /// Completes the process-group termination sequence on a blocking thread.
    pub fn kill_tree_blocking(&mut self) {
        self.terminate_tree(true);
    }

    fn terminate_tree(&mut self, #[cfg_attr(windows, allow(unused_variables))] wait: bool) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if !self.job.is_null() {
                // SAFETY: `self.job` is a valid owned Job Object handle.
                unsafe {
                    TerminateJobObject(self.job, 1);
                }
            }
        }
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid.take() {
                if !signal_group_for_shutdown(pgid) {
                    return;
                }
                let escalate = move || {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    // SAFETY: Escalate to SIGKILL if any grandchild ignored SIGTERM.
                    unsafe {
                        libc::killpg(pgid, libc::SIGKILL);
                    }
                };
                if wait {
                    escalate();
                } else {
                    std::thread::spawn(escalate);
                }
            }
        }
    }
}

#[cfg(unix)]
fn signal_group_for_shutdown(pgid: libc::pid_t) -> bool {
    // SAFETY: The caller supplies a positive PGID that was created via process_group(0).
    let result = unsafe { libc::killpg(pgid, libc::SIGTERM) };
    result != -1 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.kill_tree();
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            if !self.job.is_null() {
                // SAFETY: Closing our unique Job Object handle triggers KILL_ON_JOB_CLOSE too.
                unsafe {
                    CloseHandle(self.job);
                }
                self.job = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    #[test]
    fn missing_process_group_skips_escalation() {
        assert!(!signal_group_for_shutdown(libc::pid_t::MAX));
    }
}
