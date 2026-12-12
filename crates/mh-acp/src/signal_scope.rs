//! Signal isolation for subprocesses launched by the container server.
use std::{
    ffi::CString,
    fs, io,
    mem::size_of_val,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt},
    },
    path::{Path, PathBuf},
    sync::OnceLock,
};

use linux_raw_sys::landlock::{
    LANDLOCK_ACCESS_FS_EXECUTE, LANDLOCK_ACCESS_FS_MAKE_BLOCK, LANDLOCK_ACCESS_FS_MAKE_CHAR,
    LANDLOCK_ACCESS_FS_MAKE_DIR, LANDLOCK_ACCESS_FS_MAKE_FIFO, LANDLOCK_ACCESS_FS_MAKE_REG,
    LANDLOCK_ACCESS_FS_MAKE_SOCK, LANDLOCK_ACCESS_FS_MAKE_SYM, LANDLOCK_ACCESS_FS_READ_DIR,
    LANDLOCK_ACCESS_FS_READ_FILE, LANDLOCK_ACCESS_FS_REFER, LANDLOCK_ACCESS_FS_REMOVE_DIR,
    LANDLOCK_ACCESS_FS_REMOVE_FILE, LANDLOCK_ACCESS_FS_TRUNCATE, LANDLOCK_ACCESS_FS_WRITE_FILE,
    LANDLOCK_CREATE_RULESET_VERSION, LANDLOCK_SCOPE_SIGNAL, landlock_path_beneath_attr,
    landlock_rule_type::LANDLOCK_RULE_PATH_BENEATH, landlock_ruleset_attr,
};
use tokio::process::Command;

use crate::FsIsolationPolicy;

static WORKER_RULESET: OnceLock<OwnedFd> = OnceLock::new();

fn ruleset() -> io::Result<OwnedFd> {
    let signal = create(landlock_ruleset_attr {
        handled_access_fs: LANDLOCK_ACCESS_FS_REFER.into(),
        handled_access_net: 0,
        scoped: LANDLOCK_SCOPE_SIGNAL.into(),
    })?;
    // Older Landlock kernels implicitly deny REFER in every layer of a
    // filesystem domain, even a layer created to scope signals only. Leave
    // cross-directory rename and link decisions to the worker's independently
    // applied filesystem ruleset. This layer grants no file reads or writes.
    let root = open_rule_anchor(Path::new("/"))?;
    add_path_rule(&signal, &root, LANDLOCK_ACCESS_FS_REFER)?;
    Ok(signal)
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

pub(crate) fn filesystem_ruleset(
    policy: &FsIsolationPolicy,
    checkout: &Path,
) -> io::Result<OwnedFd> {
    let ruleset = create(landlock_ruleset_attr {
        handled_access_fs: HANDLED.into(),
        handled_access_net: 0,
        scoped: 0,
    })?;
    let data = mh_core::normalize_for_create(&policy.data_dir)?;
    let scratch = mh_core::normalize_for_create(&data.join("tmp"))?;
    let workspace = mh_core::normalize_path(&policy.workspace_root)?;
    let configured_profile = policy
        .allowed_profile_dir
        .as_deref()
        .map(mh_core::normalize_for_create)
        .transpose()?;
    let profile = configured_profile
        .as_ref()
        .filter(|path| !path.starts_with(&scratch));
    let harness_home = harness_directory(&data, "harness-homes", policy.harness_home.as_deref())?;
    let harness_scratch =
        harness_directory(&data, "harness-scratch", policy.harness_scratch.as_deref())?;
    let common = policy
        .git_common_dir
        .as_deref()
        .map(mh_core::normalize_for_create)
        .transpose()?;
    let worktree_git = policy
        .worktree_git_dir
        .as_deref()
        .map(mh_core::normalize_for_create)
        .transpose()?;
    let checkout_git = policy
        .writable_worktree
        .as_ref()
        .map(|cwd| cwd.join(".git"))
        .map(|dir| mh_core::normalize_for_create(&dir))
        .transpose()?;
    let mut private = vec![data.clone(), scratch, data.join("worker-caches")];
    let github_private = super::fs_isolation::github_private_directories()
        .chain(policy.github.iter().map(|grant| grant.config.clone()))
        .map(|path| mh_core::normalize_for_create(&path))
        .collect::<io::Result<Vec<_>>>()?;
    private.extend(github_private.iter().cloned());
    private.extend(
        dirs::home_dir()
            .into_iter()
            .flat_map(|home| {
                [
                    ".gitconfig",
                    ".git-credentials",
                    ".config/git",
                    ".cargo",
                    ".npm",
                    ".npmrc",
                ]
                .map(move |name| home.join(name))
            })
            .map(|path| mh_core::normalize_for_create(&path))
            .collect::<io::Result<Vec<_>>>()?,
    );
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
    protected.extend(common.iter().cloned());
    protected.extend(worktree_git.iter().cloned());
    protected.extend(checkout_git.iter().cloned());
    let boundaries = policy
        .workspace_boundaries
        .iter()
        .map(|boundary| mh_core::normalize_for_create(boundary))
        .collect::<io::Result<Vec<_>>>()?;
    protected.extend(boundaries.iter().cloned());
    for temp in [Path::new("/tmp"), Path::new("/var/tmp")] {
        let temp = mh_core::normalize_for_create(temp)?;
        if let Some(path) = protected
            .iter()
            .chain(configured_profile.iter())
            .find(|path| path.starts_with(&temp) || temp.starts_with(path))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Protected path {} overlaps shared temporary directory {}",
                    path.display(),
                    temp.display()
                ),
            ));
        }
        grant_if_present(&ruleset, &temp, READ | WRITE, &[])?;
    }
    if let Some(profile_parent) = profile.and_then(|path| path.parent())
        && profile_parent.parent().is_some()
    {
        protected.push(profile_parent.to_path_buf());
    }
    for path in [
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/proc", "/dev", "/run", "/opt",
    ] {
        grant_if_present(&ruleset, Path::new(path), READ, &protected)?;
    }
    // SAFETY: geteuid takes no arguments and returns this process's effective UID.
    let uid = unsafe { libc::geteuid() };
    for path in [
        PathBuf::from("/dev/shm"),
        PathBuf::from(format!("/run/user/{uid}")),
    ] {
        grant_if_present(&ruleset, &path, READ | WRITE, &protected)?;
    }
    let device_io = LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_WRITE_FILE;
    for path in ["/dev/null", "/dev/tty"] {
        grant_if_present(&ruleset, Path::new(path), device_io, &protected)?;
    }
    grant_pty_io(&ruleset, &protected, device_io)?;
    grant_if_present(&ruleset, &workspace, READ, &private)?;
    if let Some(ssh) = &policy.ssh_config_dir {
        grant_if_present(
            &ruleset,
            ssh,
            LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR,
            std::slice::from_ref(&data),
        )?;
    }
    if let Some(profile) = profile {
        // A selected adapter profile can live in the server's data directory.
        let exclude = private
            .iter()
            .filter(|path| path.starts_with(profile) || path.as_path() != data)
            .cloned()
            .chain(common.iter().cloned())
            .chain(worktree_git.iter().cloned())
            .chain(checkout_git.iter().cloned())
            .chain(boundaries.iter().cloned())
            .chain(std::iter::once(workspace.clone()))
            .collect::<Vec<_>>();
        grant_if_present(&ruleset, profile, READ | WRITE, &exclude)?;
    }
    for (directory, rights) in [
        (harness_home.as_deref(), READ | WRITE),
        (harness_scratch.as_deref(), READ),
    ] {
        if let Some(directory) = directory {
            let exclude = private
                .iter()
                .filter(|path| path.as_path() != data)
                .chain(common.iter())
                .chain(worktree_git.iter())
                .chain(checkout_git.iter())
                .chain(boundaries.iter())
                .cloned()
                .collect::<Vec<_>>();
            grant_if_present(&ruleset, directory, rights, &exclude)?;
        }
    }
    if let Some(cache) = &policy.shared_tool_cache {
        let root = mh_core::normalize_path(&cache.root)?;
        if root != cache.root || root.parent() != Some(data.join("worker-caches/shared").as_path())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Invalid shared dependency cache directory.",
            ));
        }
        // Grant individual cache directories so an opt-in workspace cannot
        // expose its other cache contents to workers using the global scope.
        let rights = if policy.read_only_workspace {
            READ
        } else {
            READ | WRITE
        };
        let directories = mh_core::dependency_cache::DEPENDENCY_CACHES
            .iter()
            .filter(|entry| entry.share_for_checkout(cache.unverified, checkout))
            .map(|entry| (entry.directory, rights))
            .chain(std::iter::once(("cargo", rights)))
            .chain(
                mh_core::dependency_cache::UNVERIFIED_JVM_CACHE_DIRS
                    .iter()
                    .copied()
                    .filter(|_| cache.unverified)
                    .map(|name| (name, rights)),
            )
            .chain(
                mh_core::dependency_cache::COMPILED_CACHE_DIRS
                    .iter()
                    .copied()
                    .filter(|_| cache.compiled && !policy.read_only_workspace)
                    .map(|name| (name, rights)),
            );
        for (name, rights) in directories {
            let directory = root.join(name);
            match mh_core::normalize_path(&directory) {
                Ok(resolved) if resolved == directory => {
                    grant_tree(&ruleset, &directory, rights, &[])?
                }
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "A dependency cache directory changed.",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    if !policy.read_only_workspace {
        if let Some(cache) = &policy.tool_cache {
            let root = mh_core::normalize_path(cache)?;
            if root != *cache || !root.starts_with(data.join("worker-caches")) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Invalid worker development cache directory.",
                ));
            }
            grant_if_present(&ruleset, &root, READ | WRITE, &[])?;
        }
        if let Some(github) = &policy.github {
            grant_if_present(
                &ruleset,
                &github.config,
                LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR,
                &private
                    .iter()
                    .filter(|path| !github_private.contains(path))
                    .cloned()
                    .collect::<Vec<_>>(),
            )?;
        }
        if let Some(checkout) = &policy.writable_worktree {
            let mut excluded = private.clone();
            excluded.extend(common.iter().cloned());
            excluded.extend(worktree_git.iter().cloned());
            if policy.worktree_git_dir.is_none()
                && let Some(git) = &checkout_git
                && git.exists()
            {
                excluded.push(git.clone());
                if git.is_dir() {
                    excluded.push(git.join("objects"));
                }
            }
            let sibling_worktrees = checkout.join(".meta-harness/worktrees");
            if sibling_worktrees.is_dir() {
                excluded.push(mh_core::normalize_path(&sibling_worktrees)?);
            }
            grant_if_present(&ruleset, checkout, READ | WRITE, &excluded)?;
        }
        if let Some(git) = &policy.worker_git {
            let root = mh_core::normalize_path(git.git_dir())?;
            if root != git.git_dir() || !root.starts_with(data.join("worker-git")) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Invalid private worker Git directory.",
                ));
            }
            grant_if_present(&ruleset, &root, READ | WRITE, &[])?;
            // The scoped Git shim re-enters this binary, including in uninstalled builds.
            let runner = fs::File::open("/proc/self/exe")?;
            add_path_rule(
                &ruleset,
                &runner,
                LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_EXECUTE,
            )?;
        }
    }
    if let Some(common) = &common {
        grant_if_present(&ruleset, common, READ, &private)?;
    }
    if let Some(git_dir) = &worktree_git {
        grant_if_present(&ruleset, git_dir, READ, &private)?;
    }
    Ok(ruleset)
}

fn harness_directory(
    data: &Path,
    category: &str,
    path: Option<&Path>,
) -> io::Result<Option<PathBuf>> {
    let Some(path) = path else { return Ok(None) };
    let root = data.join(category);
    let canonical = mh_core::normalize_path(path)?;
    if canonical != path || canonical.parent() != Some(root.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid harness directory.",
        ));
    }
    Ok(Some(canonical))
}

fn grant_pty_io(ruleset: &OwnedFd, protected: &[PathBuf], rights: u32) -> io::Result<()> {
    let pts = Path::new("/dev/pts");
    // Slave devices are created after the worker is confined. Grant only I/O on
    // the devpts mount, never write access to its containing device filesystem.
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: statfs writes to the supplied valid buffer for the NUL-terminated path.
    if unsafe { libc::statfs(c"/dev/pts".as_ptr(), info.as_mut_ptr()) } == 0 {
        // SAFETY: statfs initialized the structure on success.
        if unsafe { info.assume_init() }.f_type == libc::DEVPTS_SUPER_MAGIC {
            grant_if_present(ruleset, pts, rights, protected)?;
        }
    } else {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    // Some containers expose a separate legacy master device at /dev/ptmx.
    let master = Path::new("/dev/ptmx");
    match fs::metadata(master) {
        Ok(meta)
            if meta.file_type().is_char_device()
                && libc::major(meta.rdev()) == 5
                && libc::minor(meta.rdev()) == 2 =>
        {
            grant_if_present(ruleset, master, rights, protected)
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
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
    let anchor = match open_rule_anchor(path) {
        Ok(anchor) => anchor,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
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
    add_path_rule(ruleset, &anchor, rights)
}

fn open_rule_anchor(path: &Path) -> io::Result<fs::File> {
    let name = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: Name is a live NUL-terminated path. O_PATH opens an anchor rather than file data.
    let raw = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: open returned a new descriptor owned by this function.
    Ok(unsafe { fs::File::from_raw_fd(raw) })
}

fn add_path_rule(ruleset: &OwnedFd, anchor: &fs::File, rights: u32) -> io::Result<()> {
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

/// Returns the Landlock ABI implemented by the running kernel.
pub fn kernel_abi() -> io::Result<u32> {
    // SAFETY: LANDLOCK_CREATE_RULESET_VERSION requires a null pointer and size zero.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0_usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    u32::try_from(abi).map_err(|_| io::Error::last_os_error())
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

/// Whether this server launches workers in the container’s kernel-enforced scopes.
pub fn workers_scoped() -> bool {
    WORKER_RULESET.get().is_some()
}

/// Enter a new signal domain in a trusted, single-threaded subprocess before launching workers.
pub fn guard_current_process() -> io::Result<()> {
    enter(ruleset()?.as_raw_fd())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CStr, fs::OpenOptions, io::Write};

    #[test]
    fn nested_signal_scope_does_not_need_to_read_the_root_directory() {
        if !kernel_abi().is_ok_and(|abi| abi >= 6) {
            return;
        }
        let outer = create(landlock_ruleset_attr {
            handled_access_fs: LANDLOCK_ACCESS_FS_READ_DIR.into(),
            handled_access_net: 0,
            scoped: 0,
        })
        .unwrap();
        std::thread::spawn(move || {
            enter(outer.as_raw_fd()).unwrap();
            let lookup_denial = || fs::File::open("/").unwrap_err().kind();
            assert_eq!(lookup_denial(), io::ErrorKind::PermissionDenied);
            guard_current_process().unwrap();
            assert_eq!(lookup_denial(), io::ErrorKind::PermissionDenied);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn confined_worker_can_open_its_pty_without_writing_protected_paths() {
        // SAFETY: the version query does not read an attribute structure.
        let abi = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<libc::c_void>(),
                0,
                1,
            )
        };
        if abi < 3 && std::env::var_os("MH_REQUIRE_LANDLOCK").is_none() {
            return;
        }
        assert!(abi >= 3, "Landlock ABI 3 or newer is required");
        let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
        let workspace = fixture.path().join("checkout");
        let data = fixture.path().join("app-data");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&data).unwrap();
        let protected = data.join("private.txt");
        let read_only = workspace.join("read-only.txt");
        fs::write(&protected, "secret").unwrap();
        fs::write(&read_only, "original").unwrap();
        let policy = FsIsolationPolicy {
            read_only_workspace: true,
            workspace_root: workspace,
            workspace_boundaries: vec![],
            writable_worktree: None,
            git_common_dir: None,
            harness_home: None,
            harness_scratch: None,
            allowed_profile_dir: None,
            ssh_config_dir: None,
            data_dir: data,
            worktree_git_dir: None,
            worker_git: None,
            github: None,
            tool_cache: None,
            shared_tool_cache: None,
        };
        let rule = filesystem_ruleset(&policy, &policy.workspace_root).unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    enter(rule.as_raw_fd()).unwrap();
                    let master = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open("/dev/ptmx")
                        .unwrap();
                    let master_fd = master.as_raw_fd();
                    let mut name = [0; 128];
                    // SAFETY: master_fd refers to our newly allocated PTY and name is a
                    // writable buffer whose size is passed to ptsname_r.
                    unsafe {
                        assert_eq!(libc::grantpt(master_fd), 0);
                        assert_eq!(libc::unlockpt(master_fd), 0);
                        assert_eq!(libc::ptsname_r(master_fd, name.as_mut_ptr(), name.len()), 0);
                    }
                    // SAFETY: ptsname_r supplied the NUL-terminated path on success.
                    let slave = unsafe { CStr::from_ptr(name.as_ptr()) };
                    let slave = Path::new(std::ffi::OsStr::from_bytes(slave.to_bytes()));
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut tty = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .custom_flags(libc::O_NOCTTY)
                        .open(slave)
                        .unwrap();
                    tty.write_all(b"pty ready").unwrap();
                    for path in [&protected, &read_only] {
                        assert_eq!(
                            OpenOptions::new()
                                .write(true)
                                .open(path)
                                .unwrap_err()
                                .kind(),
                            io::ErrorKind::PermissionDenied,
                        );
                    }
                })
                .join()
                .unwrap()
        });
        assert_eq!(fs::read_to_string(protected).unwrap(), "secret");
        assert_eq!(fs::read_to_string(read_only).unwrap(), "original");
    }
}
