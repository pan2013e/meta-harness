//! Signal isolation for subprocesses launched by the container server.
use std::{
    io,
    mem::size_of_val,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    sync::OnceLock,
};

use linux_raw_sys::landlock::{LANDLOCK_SCOPE_SIGNAL, landlock_ruleset_attr};
use tokio::process::Command;

static WORKER_RULESET: OnceLock<OwnedFd> = OnceLock::new();

fn ruleset() -> io::Result<OwnedFd> {
    let attr = landlock_ruleset_attr {
        handled_access_fs: 0,
        handled_access_net: 0,
        scoped: LANDLOCK_SCOPE_SIGNAL.into(),
    };
    // SAFETY: the kernel reads this sized UAPI structure and returns a new CLOEXEC descriptor.
    let result = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr,
            size_of_val(&attr),
            0_u32,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful create_ruleset transfers ownership of this new fd to us.
    Ok(unsafe { OwnedFd::from_raw_fd(result as RawFd) })
}

fn enter(fd: RawFd) -> io::Result<()> {
    // SAFETY: only the calling thread is restricted. Both syscalls are safe after fork.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } < 0
        || unsafe { libc::syscall(libc::SYS_landlock_restrict_self, fd, 0_u32) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Enable enforcement before the remote listener starts accepting work.
pub fn enable_for_workers() -> io::Result<()> {
    // The service holds authentication material. Keep its memory and core dumps private.
    // SAFETY: prctl applies this flag to the current process and takes no pointers.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let rule = ruleset()?;
    // Verify enforcement on a short-lived thread, outside the server's own thread pool.
    let fd = rule.as_raw_fd();
    std::thread::spawn(move || enter(fd))
        .join()
        .map_err(|_| io::Error::other("Signal scope check failed"))??;
    let _ = WORKER_RULESET.set(rule);
    Ok(())
}

pub(crate) fn guard_command(command: &mut Command) {
    if let Some(rule) = WORKER_RULESET.get() {
        let fd = rule.as_raw_fd();
        // SAFETY: the static ruleset lives through fork. The closure issues only raw syscalls.
        unsafe {
            command.pre_exec(move || enter(fd));
        }
    }
}

pub(crate) fn workers_scoped() -> bool {
    WORKER_RULESET.get().is_some()
}

/// Enter a new signal domain in a trusted, single-threaded subprocess before launching workers.
pub fn guard_current_process() -> io::Result<()> {
    enter(ruleset()?.as_raw_fd())
}
