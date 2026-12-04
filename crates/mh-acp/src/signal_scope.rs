//! Signal isolation for subprocesses launched by the container server.
use std::{
    ffi::CString,
    fs, io,
    mem::size_of_val,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use linux_raw_sys::landlock::{
    LANDLOCK_ACCESS_FS_EXECUTE, LANDLOCK_ACCESS_FS_MAKE_BLOCK, LANDLOCK_ACCESS_FS_MAKE_CHAR,
    LANDLOCK_ACCESS_FS_MAKE_DIR, LANDLOCK_ACCESS_FS_MAKE_FIFO, LANDLOCK_ACCESS_FS_MAKE_REG,
    LANDLOCK_ACCESS_FS_MAKE_SOCK, LANDLOCK_ACCESS_FS_MAKE_SYM, LANDLOCK_ACCESS_FS_READ_DIR,
    LANDLOCK_ACCESS_FS_READ_FILE, LANDLOCK_ACCESS_FS_REFER, LANDLOCK_ACCESS_FS_REMOVE_DIR,
    LANDLOCK_ACCESS_FS_REMOVE_FILE, LANDLOCK_ACCESS_FS_TRUNCATE, LANDLOCK_ACCESS_FS_WRITE_FILE,
    LANDLOCK_SCOPE_SIGNAL, landlock_path_beneath_attr,
    landlock_rule_type::LANDLOCK_RULE_PATH_BENEATH, landlock_ruleset_attr,
};
use tokio::process::Command;

use crate::FsIsolationPolicy;

static WORKER_RULESET: OnceLock<OwnedFd> = OnceLock::new();

fn ruleset() -> io::Result<OwnedFd> {
    create(landlock_ruleset_attr {
        handled_access_fs: 0,
        handled_access_net: 0,
        scoped: LANDLOCK_SCOPE_SIGNAL.into(),
    })
}

fn create(attr: landlock_ruleset_attr) -> io::Result<OwnedFd> {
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

pub(crate) fn enter(fd: RawFd) -> io::Result<()> {
    // SAFETY: only the calling thread is restricted. Both syscalls are safe after fork.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } < 0
        || unsafe { libc::syscall(libc::SYS_landlock_restrict_self, fd, 0_u32) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

const READ: u32 =
    LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR | LANDLOCK_ACCESS_FS_EXECUTE;
const WRITE: u32 = LANDLOCK_ACCESS_FS_WRITE_FILE
    | LANDLOCK_ACCESS_FS_REMOVE_DIR
    | LANDLOCK_ACCESS_FS_REMOVE_FILE
    | LANDLOCK_ACCESS_FS_MAKE_DIR
    | LANDLOCK_ACCESS_FS_MAKE_REG
    | LANDLOCK_ACCESS_FS_MAKE_SOCK
    | LANDLOCK_ACCESS_FS_MAKE_FIFO
    | LANDLOCK_ACCESS_FS_MAKE_SYM
    | LANDLOCK_ACCESS_FS_REFER
    | LANDLOCK_ACCESS_FS_TRUNCATE;
const HANDLED: u32 = READ | WRITE | LANDLOCK_ACCESS_FS_MAKE_BLOCK | LANDLOCK_ACCESS_FS_MAKE_CHAR;

pub(crate) fn filesystem_ruleset(policy: &FsIsolationPolicy) -> io::Result<OwnedFd> {
    let ruleset = create(landlock_ruleset_attr {
        handled_access_fs: HANDLED.into(),
        handled_access_net: 0,
        scoped: 0,
    })?;
    let data = mh_core::normalize_for_create(&policy.data_dir)?;
    let workspace = mh_core::normalize_path(&policy.workspace_root)?;
    let profile = policy
        .allowed_profile_dir
        .as_deref()
        .and_then(|path| mh_core::normalize_path(path).ok());
    let mut private = vec![data.clone()];
    if let Some(ssh) = dirs::home_dir()
        .and_then(|home| mh_core::normalize_path(&home.join(".ssh")).ok())
        .filter(|ssh| ssh.is_dir())
    {
        private.push(ssh);
    }
    if let Some(ssh) = &policy.ssh_config_dir {
        private.push(mh_core::normalize_for_create(ssh)?);
    }
    let mut protected = private.clone();
    protected.push(workspace.clone());
    for boundary in &policy.workspace_boundaries {
        protected.push(mh_core::normalize_for_create(boundary)?);
    }
    let temporary_roots = [Path::new("/tmp"), Path::new("/var/tmp")];
    if let Some(profile_parent) = profile.as_deref().and_then(Path::parent)
        && profile_parent.parent().is_some()
        && !temporary_roots
            .iter()
            .any(|temp| mh_core::normalize_path(temp).is_ok_and(|temp| temp == profile_parent))
    {
        protected.push(profile_parent.to_path_buf());
    }
    for path in [
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/proc", "/dev", "/run", "/opt",
    ] {
        grant_if_present(&ruleset, Path::new(path), READ, &protected)?;
    }
    for path in temporary_roots {
        grant_if_present(&ruleset, path, READ | WRITE, &protected)?;
    }
    grant_if_present(&ruleset, Path::new("/dev/null"), READ | WRITE, &protected)?;
    grant_if_present(&ruleset, &workspace, READ, &private)?;
    if let Some(ssh) = &policy.ssh_config_dir {
        grant_if_present(
            &ruleset,
            ssh,
            LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR,
            std::slice::from_ref(&data),
        )?;
    }
    if let Some(profile) = &profile {
        // A profile under the data directory is the one explicitly allowed exception.
        let exclude = private
            .iter()
            .filter(|path| path.starts_with(profile))
            .cloned()
            .collect::<Vec<_>>();
        grant_if_present(&ruleset, profile, READ | WRITE, &exclude)?;
    }
    if !policy.read_only_workspace {
        let candidates = [
            policy.writable_worktree.clone(),
            policy.worktree_git_dir.clone(),
            policy.branch_refs_dir.clone(),
            policy
                .git_common_dir
                .as_ref()
                .map(|dir| dir.join("objects")),
        ];
        for candidate in candidates.into_iter().flatten() {
            grant_if_present(&ruleset, &candidate, READ | WRITE, &private)?;
        }
        if let Some(reflog) = &policy.branch_log_file {
            grant_if_present(
                &ruleset,
                reflog,
                READ | LANDLOCK_ACCESS_FS_WRITE_FILE,
                &private,
            )?;
        }
    }
    if let Some(common) = &policy.git_common_dir {
        grant_if_present(&ruleset, common, READ, &private)?;
    }
    Ok(ruleset)
}

fn grant_if_present(
    ruleset: &OwnedFd,
    path: &Path,
    rights: u32,
    protected: &[PathBuf],
) -> io::Result<()> {
    let canonical = match mh_core::normalize_path(path) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    grant_tree(ruleset, &canonical, rights, protected)
}

fn grant_tree(
    ruleset: &OwnedFd,
    path: &Path,
    rights: u32,
    protected: &[PathBuf],
) -> io::Result<()> {
    if protected.iter().any(|excluded| path.starts_with(excluded)) {
        return Ok(());
    }
    if protected.iter().any(|excluded| excluded.starts_with(path)) {
        // Landlock grants are additive. Grant only unaffected siblings when an
        // otherwise allowed directory contains a private subtree.
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if !entry.file_type()?.is_symlink() {
                grant_tree(ruleset, &entry.path(), rights, protected)?;
            }
        }
        return Ok(());
    }
    let name = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: Name is a live NUL-terminated path. O_PATH opens an anchor rather than file data.
    let raw = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if raw < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        return Err(error);
    }
    // SAFETY: open returned a new descriptor owned by this function.
    let anchor = unsafe { fs::File::from_raw_fd(raw) };
    let ty = anchor.metadata()?.file_type();
    if ty.is_symlink() {
        return Ok(());
    }
    let rights = if ty.is_dir() {
        rights
    } else {
        rights
            & (LANDLOCK_ACCESS_FS_EXECUTE
                | LANDLOCK_ACCESS_FS_READ_FILE
                | LANDLOCK_ACCESS_FS_WRITE_FILE
                | LANDLOCK_ACCESS_FS_TRUNCATE)
    };
    let attr = landlock_path_beneath_attr {
        allowed_access: rights.into(),
        parent_fd: anchor.as_raw_fd(),
    };
    // SAFETY: The kernel reads the initialized path rule while both descriptors are live.
    if unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset.as_raw_fd(),
            LANDLOCK_RULE_PATH_BENEATH as u32,
            &attr,
            0_u32,
        )
    } < 0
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
    mh_core::process::set_child_process_policy(guard_command);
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
