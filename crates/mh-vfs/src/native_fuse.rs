//! Thin FUSE 2 runtime ABI bindings. No driver import library is linked.
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{CStr, CString, c_char, c_int, c_void},
    io,
    path::{Path, PathBuf},
    ptr,
    sync::{Arc, Mutex, OnceLock, PoisonError, mpsc},
    time::{Duration, Instant, SystemTime},
};

use crate::{EntryKind, RelPath, VfsError, VirtualWorkspace, manifest::Timestamp};

type Opaque = *mut c_void;
type FillDir = unsafe extern "C" fn(Opaque, *const c_char, *const Stat, i64) -> c_int;
#[cfg(windows)]
type Mode = u32;
#[cfg(target_os = "macos")]
type Mode = libc::mode_t;
#[cfg(target_os = "macos")]
type Stat = libc::stat;
#[cfg(target_os = "macos")]
type NativeTime = libc::time_t;
#[cfg(all(windows, target_pointer_width = "64"))]
type NativeTime = i64;
#[cfg(all(windows, target_pointer_width = "32"))]
type NativeTime = i32;
#[cfg(target_os = "macos")]
type Timespec = libc::timespec;

#[cfg(windows)]
#[repr(C)]
struct Timespec {
    tv_sec: NativeTime,
    tv_nsec: NativeTime,
}

#[repr(C)]
struct Utime {
    accessed: NativeTime,
    modified: NativeTime,
}

// WinFsp's FUSE2 stat ABI uses fixed-width fields and is independent of CRT stat.
#[cfg(windows)]
#[repr(C)]
struct Stat {
    device: u32,
    inode: u64,
    mode: u32,
    nlink: u16,
    uid: u32,
    gid: u32,
    rdev: u32,
    size: i64,
    atime: Timespec,
    mtime: Timespec,
    ctime: Timespec,
    block_size: i32,
    blocks: i64,
    birth: Timespec,
}

#[cfg(windows)]
#[repr(C)]
struct Environment {
    os: u32,
    allocate: unsafe extern "C" fn(usize) -> Opaque,
    free: unsafe extern "C" fn(Opaque),
    daemonize: extern "C" fn(c_int) -> c_int,
    signals: extern "C" fn(Opaque) -> c_int,
    conversion: [Option<extern "C" fn()>; 2],
    reserved: [Option<extern "C" fn()>; 2],
}

#[cfg(windows)]
extern "C" fn foreground(_: c_int) -> c_int {
    0
}
#[cfg(windows)]
extern "C" fn no_signals(_: Opaque) -> c_int {
    0
}
#[cfg(windows)]
static ENV: Environment = Environment {
    os: b'W' as u32,
    allocate: libc::malloc,
    free: libc::free,
    daemonize: foreground,
    signals: no_signals,
    conversion: [None; 2],
    reserved: [None; 2],
};

#[repr(C)]
struct Args {
    argc: c_int,
    argv: *mut *mut c_char,
    allocated: c_int,
}

#[repr(C)]
struct Context {
    fuse: Opaque,
    uid: u32,
    gid: u32,
    pid: i32,
    private_data: Opaque,
}

#[repr(C)]
struct Operations([*const c_void; 38]);

// WinFsp prepends the CRT environment to its otherwise compatible FUSE2 calls.
macro_rules! abi_type {
    ($name:ident, ($($arg:ty),*), $result:ty) => {
        #[cfg(target_os = "macos")]
        type $name = unsafe extern "C" fn($($arg),*) -> $result;
        #[cfg(windows)]
        type $name = unsafe extern "C" fn(*const Environment, $($arg),*) -> $result;
    };
}
macro_rules! binary_name {
    ($symbol:literal) => {{
        #[cfg(target_os = "macos")]
        {
            concat!("fuse_", $symbol, "\0").as_bytes()
        }
        #[cfg(windows)]
        {
            concat!("fsp_fuse_", $symbol, "\0").as_bytes()
        }
    }};
}
macro_rules! invoke {
    ($function:expr $(, $arg:expr)*) => {{
        #[cfg(target_os = "macos")]
        { ($function)($($arg),*) }
        #[cfg(windows)]
        { ($function)(&ENV, $($arg),*) }
    }};
}

abi_type!(Mount, (*const c_char, *mut Args), Opaque);
abi_type!(
    New,
    (Opaque, *mut Args, *const Operations, usize, Opaque),
    Opaque
);
abi_type!(Loop, (Opaque), c_int);
abi_type!(Exit, (Opaque), ());
abi_type!(Unmount, (*const c_char, Opaque), ());
abi_type!(Destroy, (Opaque), ());
abi_type!(GetContext, (), *const Context);
abi_type!(OptFree, (*mut Args), ());

struct Api {
    _library: libloading::Library,
    mount: Mount,
    new: New,
    run: Loop,
    exit: Exit,
    unmount: Unmount,
    destroy: Destroy,
    get_context: GetContext,
    free_args: OptFree,
}

static API: OnceLock<Api> = OnceLock::new();

pub(crate) fn available(path: &Path) -> bool {
    load(path).is_ok()
}

fn load(path: &Path) -> Result<&'static Api, VfsError> {
    if let Some(api) = API.get() {
        return Ok(api);
    }
    let unavailable = |error: libloading::Error| VfsError::Unavailable(error.to_string());
    // SAFETY: The caller selects an absolute path inside a trusted runtime installation.
    let library = unsafe { libloading::Library::new(path) }.map_err(unavailable)?;
    // SAFETY: These names and signatures match the platform's FUSE2 ABI. The
    // Library is retained alongside all copied function pointers for process lifetime.
    let api = unsafe {
        Api {
            mount: *library.get(binary_name!("mount")).map_err(unavailable)?,
            new: *library.get(binary_name!("new")).map_err(unavailable)?,
            run: *library.get(binary_name!("loop")).map_err(unavailable)?,
            exit: *library.get(binary_name!("exit")).map_err(unavailable)?,
            unmount: *library.get(binary_name!("unmount")).map_err(unavailable)?,
            destroy: *library.get(binary_name!("destroy")).map_err(unavailable)?,
            get_context: *library
                .get(binary_name!("get_context"))
                .map_err(unavailable)?,
            free_args: *library
                .get(binary_name!("opt_free_args"))
                .map_err(unavailable)?,
            _library: library,
        }
    };
    let _ = API.set(api);
    API.get()
        .ok_or_else(|| VfsError::Unavailable("FUSE API initialization failed.".into()))
}

struct CallbackContext {
    runtime: tokio::runtime::Handle,
    workspace: Arc<VirtualWorkspace>,
    inodes: Mutex<NativeInodes>,
}

struct NativeInodes {
    paths: BTreeMap<RelPath, u64>,
    assigned: BTreeSet<u64>,
}

impl Default for NativeInodes {
    fn default() -> Self {
        Self {
            paths: BTreeMap::from([(RelPath::root(), 1)]),
            assigned: BTreeSet::from([1]),
        }
    }
}

impl NativeInodes {
    fn get(&mut self, path: &RelPath) -> u64 {
        *self.paths.entry(path.clone()).or_insert_with(|| {
            // FNV-1a gives each path the same initial inode regardless of
            // lookup order. Keep the sign bit clear and reserve 0 and 1.
            let hash = path
                .as_str()
                .bytes()
                .fold(0xcbf29ce484222325_u64, |state, byte| {
                    (state ^ u64::from(byte)).wrapping_mul(0x100000001b3)
                });
            let mut inode = (hash & i64::MAX as u64).max(2);
            while !self.assigned.insert(inode) {
                inode = ((inode + 1) & i64::MAX as u64).max(2);
            }
            inode
        })
    }

    fn remove(&mut self, path: &RelPath) {
        self.paths.retain(|known, inode| {
            if known.is_at_or_under(path) {
                self.assigned.remove(inode);
                false
            } else {
                true
            }
        });
    }

    fn rename(&mut self, from: &RelPath, to: &RelPath) -> Result<(), VfsError> {
        if from == to {
            return Ok(());
        }
        self.remove(to);
        let moved = self
            .paths
            .iter()
            .filter_map(|(path, inode)| {
                path.relative_to(from)
                    .map(|suffix| (suffix.to_owned(), *inode))
            })
            .collect::<Vec<_>>();
        self.paths.retain(|path, _| !path.is_at_or_under(from));
        for (suffix, inode) in moved {
            let target = if suffix.is_empty() {
                to.clone()
            } else {
                to.join(&suffix)?
            };
            self.paths.insert(target, inode);
        }
        Ok(())
    }
}

pub(crate) struct NativeMount {
    context: Arc<Mutex<usize>>,
    #[cfg(target_os = "macos")]
    path: PathBuf,
    runner: Option<std::thread::JoinHandle<io::Result<c_int>>>,
}

#[cfg(windows)]
static WINDOWS_MOUNTS: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();

#[cfg(windows)]
fn windows_mounts() -> &'static Mutex<BTreeSet<PathBuf>> {
    WINDOWS_MOUNTS.get_or_init(Mutex::default)
}

#[cfg(windows)]
pub(crate) fn mount_in_progress_under(path: &Path) -> bool {
    let canonical = path
        .parent()
        .and_then(|parent| dunce::canonicalize(parent).ok())
        .and_then(|parent| Some(parent.join(path.file_name()?)));
    let path = canonical.as_deref().unwrap_or(path);
    windows_mounts()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|mount| mount.starts_with(path))
}

#[cfg(windows)]
struct WindowsMountReservation(PathBuf);

#[cfg(windows)]
impl WindowsMountReservation {
    fn acquire(path: &Path) -> Result<Self, VfsError> {
        let mut mounts = windows_mounts()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !mounts.insert(path.to_owned()) {
            return Err(VfsError::Unavailable(
                "WinFsp still owns this checkout. Try again after it finishes.".into(),
            ));
        }
        Ok(Self(path.to_owned()))
    }
}

#[cfg(windows)]
impl Drop for WindowsMountReservation {
    fn drop(&mut self) {
        windows_mounts()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[cfg(windows)]
struct WindowsMountpoint {
    path: PathBuf,
    backup: Option<tempfile::TempDir>,
    removed: bool,
}

#[cfg(windows)]
impl WindowsMountpoint {
    fn take(path: PathBuf, git_worktree: bool) -> io::Result<Self> {
        let mut mount = Self {
            path,
            backup: None,
            removed: false,
        };
        if git_worktree {
            let pointer = mount.path.join(".git");
            // The caller copied this regular Git pointer into the virtual view.
            drop(mh_core::scoped_file::open_read(&pointer)?);
            let parent = mount.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let backup = tempfile::Builder::new()
                .prefix(".mh-vfs-checkout-")
                .tempdir_in(parent)?;
            std::fs::rename(&pointer, backup.path().join("git-pointer"))?;
            mount.backup = Some(backup);
        }
        // WinFsp only accepts an unused directory name. A nonempty placeholder
        // means someone wrote files into the backing checkout; retain those.
        mh_core::scoped_file::remove_empty_dir(&mount.path)?;
        mount.removed = true;
        Ok(mount)
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.removed {
            match mh_core::scoped_file::create_dir(&self.path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let file_type = self.path.symlink_metadata()?.file_type();
                    if !file_type.is_dir()
                        || file_type.is_symlink()
                        || dunce::canonicalize(&self.path)? != self.path
                        || std::fs::read_dir(&self.path)?.next().transpose()?.is_some()
                    {
                        return Err(error);
                    }
                }
                result => result?,
            }
            self.removed = false;
        }
        if let Some(backup) = &self.backup {
            let source = backup.path().join("git-pointer");
            let pointer = self.path.join(".git");
            // Publish without replacing anything that appeared at the backing path.
            let mut input = mh_core::scoped_file::open_read(&source)?;
            let mut output = mh_core::scoped_file::create_new(&pointer)?;
            let restored = io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
            drop(output);
            if let Err(error) = restored {
                let _ = mh_core::scoped_file::remove_file(&pointer);
                return Err(error);
            }
            self.backup.take();
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WindowsMountpoint {
    fn drop(&mut self) {
        if self.restore().is_err()
            && let Some(backup) = self.backup.take()
        {
            let _ = backup.keep();
        }
    }
}

impl NativeMount {
    pub(crate) fn start(
        library: &Path,
        path: &Path,
        workspace: Arc<VirtualWorkspace>,
        runtime: tokio::runtime::Handle,
        git_worktree: bool,
    ) -> Result<Self, VfsError> {
        #[cfg(target_os = "macos")]
        let _ = git_worktree;
        let api = load(library)?;
        let mount = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|error| VfsError::InvalidPath(error.to_string()))?;
        let context = Arc::new(Mutex::new(0));
        let thread_context = Arc::clone(&context);
        // A late mount may finish preflight after the caller has timed out.
        // Only a caller still waiting for it can let it enter the driver loop.
        let (ready, starting) = startup_gate();
        let deadline = Instant::now() + Duration::from_secs(10);
        #[cfg(windows)]
        let mount_path = path.to_owned();
        #[cfg(windows)]
        let reservation = WindowsMountReservation::acquire(&mount_path)?;
        let runner = std::thread::Builder::new()
            .name("meta-harness-fuse".into())
            .spawn(move || {
                // Release last, after the backing checkout's pointer is restored.
                #[cfg(windows)]
                let _reservation = reservation;
                let callback = Box::new(CallbackContext {
                    runtime,
                    workspace,
                    inodes: Mutex::default(),
                });
                let operations = operations();
                #[cfg(windows)]
                let mut args_array = [
                    c"meta-harness".as_ptr().cast_mut(),
                    c"-o".as_ptr().cast_mut(),
                    // WinFsp resolves -1 to the process token's user and group.
                    c"uid=-1,gid=-1".as_ptr().cast_mut(),
                    ptr::null_mut(),
                ];
                #[cfg(target_os = "macos")]
                let mut args_array = [
                    c"meta-harness".as_ptr().cast_mut(),
                    c"-o".as_ptr().cast_mut(),
                    c"use_ino".as_ptr().cast_mut(),
                    ptr::null_mut(),
                ];
                let mut args = Args {
                    argc: (args_array.len() - 1) as c_int,
                    argv: args_array.as_mut_ptr(),
                    allocated: 0,
                };
                #[cfg(windows)]
                let mut backing = WindowsMountpoint::take(mount_path, git_worktree)?;
                // SAFETY: Mount path, argv, callbacks, and private data remain live
                // until after the native event loop and explicit teardown finish.
                unsafe {
                    let channel = invoke!(api.mount, mount.as_ptr(), &mut args);
                    if channel.is_null() {
                        invoke!(api.free_args, &mut args);
                        return Err(io::Error::other(
                            "The native FUSE driver refused the mount.",
                        ));
                    }
                    let private = (&raw const *callback).cast_mut().cast();
                    let fuse = invoke!(
                        api.new,
                        channel,
                        &mut args,
                        &operations,
                        size_of::<Operations>(),
                        private
                    );
                    invoke!(api.free_args, &mut args);
                    if fuse.is_null() {
                        invoke!(api.unmount, mount.as_ptr(), channel);
                        return Err(io::Error::other(
                            "The native FUSE driver refused the filesystem.",
                        ));
                    }
                    *thread_context
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = fuse as usize;
                    let code = if ready.send(()).is_ok() {
                        invoke!(api.run, fuse)
                    } else {
                        -1
                    };
                    *thread_context
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = 0;
                    invoke!(api.unmount, mount.as_ptr(), channel);
                    invoke!(api.destroy, fuse);
                    #[cfg(windows)]
                    backing.restore()?;
                    Ok(code)
                }
            })?;
        let mut mounted = Self {
            context,
            #[cfg(target_os = "macos")]
            path: path.to_owned(),
            runner: Some(runner),
        };
        match starting.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let reason = "The native FUSE driver exited while mounting.";
                #[cfg(windows)]
                return Err(mounted.fail_windows_startup(reason));
                #[cfg(target_os = "macos")]
                let error = mounted
                    .runner
                    .take()
                    .and_then(|runner| join_driver(runner).err())
                    .map_or_else(|| reason.into(), |error| error.to_string());
                #[cfg(target_os = "macos")]
                return Err(VfsError::Unavailable(error));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                drop(starting);
                let reason = "The native FUSE driver did not finish mounting.";
                #[cfg(windows)]
                return Err(mounted.fail_windows_startup(reason));
                #[cfg(target_os = "macos")]
                return Err(VfsError::Unavailable(reason.into()));
            }
        }
        #[cfg(windows)]
        {
            // WinFsp publishes the directory when fsp_fuse_loop starts, after
            // the FUSE2 mount/new preflight has finished.
            loop {
                if mounted
                    .runner
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
                {
                    return Err(mounted
                        .fail_windows_startup("WinFsp exited before publishing the checkout."));
                }
                if path
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_dir() || metadata.is_symlink())
                    && *mounted
                        .context
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        != 0
                {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(mounted
                        .fail_windows_startup("WinFsp did not publish the checkout in time."));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(mounted)
    }

    #[cfg(windows)]
    fn fail_windows_startup(&mut self, reason: &str) -> VfsError {
        self.request_exit();
        if self
            .runner
            .as_ref()
            .is_some_and(|runner| finished_within(runner, Duration::from_secs(2)))
            && let Some(runner) = self.runner.take()
        {
            let detail = join_driver(runner)
                .err()
                .map_or_else(|| reason.to_owned(), |error| format!("{reason} {error}"));
            return VfsError::Unavailable(detail);
        }
        // Drop will join on a background thread. The runner still holds the
        // checkout reservation until its own rollback has finished.
        VfsError::Unavailable(format!(
            "{reason} WinFsp is still restoring the checkout. Try again after it finishes."
        ))
    }

    fn request_exit(&self) {
        if let Some(api) = API.get() {
            let fuse = self.context.lock().unwrap_or_else(PoisonError::into_inner);
            if *fuse != 0 {
                // SAFETY: The driver thread clears this pointer before destroying
                // the mount, and takes the same lock during that transition.
                unsafe { invoke!(api.exit, *fuse as Opaque) };
            }
        }
    }

    pub(crate) async fn unmount(mut self) -> io::Result<()> {
        self.request_exit();
        #[cfg(target_os = "macos")]
        if self.runner.is_some() {
            let path = self.path.clone();
            // Leave the runner in self if waking it fails so Drop can retry.
            tokio::task::spawn_blocking(move || wake_macos_driver(&path))
                .await
                .map_err(io::Error::other)??;
        }
        if let Some(runner) = self.runner.take() {
            tokio::task::spawn_blocking(move || join_driver(runner))
                .await
                .map_err(io::Error::other)??;
        }
        Ok(())
    }
}

fn startup_gate() -> (mpsc::SyncSender<()>, mpsc::Receiver<()>) {
    mpsc::sync_channel(0)
}

#[cfg(windows)]
fn finished_within(runner: &std::thread::JoinHandle<io::Result<c_int>>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !runner.is_finished() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
    true
}

impl Drop for NativeMount {
    fn drop(&mut self) {
        self.request_exit();
        if let Some(runner) = self.runner.take() {
            #[cfg(target_os = "macos")]
            let path = self.path.clone();
            // The Mac event loop can be blocked in a receive call. Unmounting
            // wakes it; a detached join avoids blocking an async executor thread.
            let _ = std::thread::Builder::new()
                .name("meta-harness-fuse-unmount".into())
                .spawn(move || {
                    #[cfg(target_os = "macos")]
                    let _ = wake_macos_driver(&path);
                    let _ = join_driver(runner);
                });
        }
    }
}

fn join_driver(runner: std::thread::JoinHandle<io::Result<c_int>>) -> io::Result<c_int> {
    runner
        .join()
        .map_err(|_| io::Error::other("FUSE loop panicked."))?
}

#[cfg(target_os = "macos")]
fn wake_macos_driver(path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: path is the NUL-terminated mountpoint owned by this driver.
    // Force unmount wakes a FUSE-T receive call even if clients hold files open.
    if unsafe { libc::unmount(path.as_ptr(), libc::MNT_FORCE) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOENT)) {
        return Ok(());
    }
    Err(error)
}

fn operations() -> Operations {
    let mut slots = [ptr::null(); 38];
    slots[0] = getattr as *const c_void;
    slots[if cfg!(windows) { 2 } else { 1 }] = readlink as *const c_void;
    slots[4] = mkdir as *const c_void;
    slots[5] = unlink as *const c_void;
    slots[6] = rmdir as *const c_void;
    slots[7] = symlink as *const c_void;
    slots[8] = rename as *const c_void;
    slots[10] = chmod as *const c_void;
    slots[12] = truncate as *const c_void;
    slots[13] = utime as *const c_void;
    slots[14] = open as *const c_void;
    slots[15] = read as *const c_void;
    slots[16] = write as *const c_void;
    slots[26] = readdir as *const c_void;
    slots[32] = create as *const c_void;
    slots[33] = ftruncate as *const c_void;
    slots[34] = fgetattr as *const c_void;
    slots[36] = utimens as *const c_void;
    Operations(slots)
}

fn call(
    raw: *const c_char,
    operation: impl FnOnce(&CallbackContext, RelPath) -> Result<c_int, VfsError>,
) -> c_int {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if raw.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let api = API.get().ok_or(io::ErrorKind::NotConnected)?;
        // SAFETY: Native FUSE callbacks get a thread-local context, and the mount
        // thread retains the Box pointed to by private_data until after unmount.
        let context = unsafe { invoke!(api.get_context).as_ref() }
            .and_then(|context| unsafe { context.private_data.cast::<CallbackContext>().as_ref() })
            .ok_or(io::ErrorKind::NotConnected)?;
        // SAFETY: The FUSE callback receives a NUL-terminated path for this call.
        let path = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .map_err(io::Error::other)?;
        let path = RelPath::try_from(
            path.strip_prefix('/')
                .ok_or(io::ErrorKind::InvalidInput)?
                .to_owned(),
        )?;
        operation(context, path)
    }));
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(VfsError::Io(error))) => -match error.kind() {
            io::ErrorKind::NotFound => libc::ENOENT,
            io::ErrorKind::PermissionDenied => libc::EACCES,
            io::ErrorKind::AlreadyExists => libc::EEXIST,
            io::ErrorKind::InvalidInput => libc::EINVAL,
            io::ErrorKind::NotADirectory => libc::ENOTDIR,
            io::ErrorKind::IsADirectory => libc::EISDIR,
            io::ErrorKind::DirectoryNotEmpty => libc::ENOTEMPTY,
            _ => libc::EIO,
        },
        _ => -libc::EIO,
    }
}

extern "C" fn getattr(path: *const c_char, stat: *mut Stat) -> c_int {
    call(path, |ctx, path| {
        if stat.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let meta = ctx.workspace.lookup(&path)?;
        // SAFETY: The driver supplies writable storage for one platform stat.
        // All integer fields accept zero as a valid initial value.
        let mut value: Stat = unsafe { std::mem::zeroed() };
        let kind = match meta.kind {
            EntryKind::File => 0o100000,
            EntryKind::Directory => 0o040000,
            EntryKind::Symlink => 0o120000,
        };
        let size = i64::try_from(meta.size).map_err(io::Error::other)?;
        let links = if meta.kind == EntryKind::Directory {
            2
        } else {
            1
        };
        let mode = kind | meta.mode;
        let inode = ctx
            .inodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&path);
        let atime = native_time(meta.times.accessed)?;
        let mtime = native_time(meta.times.modified)?;
        let ctime = native_time(meta.times.changed)?;
        let api = API.get().ok_or(io::ErrorKind::NotConnected)?;
        // SAFETY: The driver's thread-local context is valid during this callback.
        let caller =
            unsafe { invoke!(api.get_context).as_ref() }.ok_or(io::ErrorKind::NotConnected)?;
        #[cfg(windows)]
        {
            value.mode = mode;
            value.inode = inode;
            value.size = size;
            value.nlink = links;
            value.uid = caller.uid;
            value.gid = caller.gid;
            value.block_size = 4096;
            value.blocks = size.saturating_add(511) / 512;
            value.atime = atime;
            value.mtime = mtime;
            value.ctime = ctime;
        }
        #[cfg(target_os = "macos")]
        {
            value.st_mode = mode as libc::mode_t;
            value.st_ino = inode;
            value.st_size = size;
            value.st_nlink = links;
            value.st_uid = caller.uid;
            value.st_gid = caller.gid;
            value.st_blksize = 4096;
            value.st_blocks = size.saturating_add(511) / 512;
            value.st_atime = atime.tv_sec;
            value.st_atime_nsec = atime.tv_nsec;
            value.st_mtime = mtime.tv_sec;
            value.st_mtime_nsec = mtime.tv_nsec;
            value.st_ctime = ctime.tv_sec;
            value.st_ctime_nsec = ctime.tv_nsec;
        }
        // SAFETY: The destination is the same FUSE stat output checked above.
        unsafe { stat.write(value) };
        Ok(0)
    })
}

fn convert_mode(mode: Mode) -> u32 {
    #[cfg(windows)]
    {
        mode
    }
    #[cfg(target_os = "macos")]
    {
        u32::from(mode)
    }
}

fn native_time(time: Timestamp) -> Result<Timespec, VfsError> {
    #[cfg(all(windows, target_pointer_width = "32"))]
    let seconds = i32::try_from(time.seconds).map_err(|_| io::ErrorKind::InvalidInput)?;
    #[cfg(not(all(windows, target_pointer_width = "32")))]
    let seconds = time.seconds;
    Ok(Timespec {
        tv_sec: seconds,
        tv_nsec: time.nanos as _,
    })
}

fn requested_time(time: &Timespec, now: SystemTime) -> Result<Option<SystemTime>, VfsError> {
    #[cfg(target_os = "macos")]
    match time.tv_nsec {
        libc::UTIME_NOW => return Ok(Some(now)),
        libc::UTIME_OMIT => return Ok(None),
        _ => {}
    }
    #[cfg(windows)]
    let _ = now;
    let nanos = u32::try_from(time.tv_nsec).map_err(|_| io::ErrorKind::InvalidInput)?;
    if nanos >= 1_000_000_000 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(all(windows, target_pointer_width = "32"))]
    let seconds = i64::from(time.tv_sec);
    #[cfg(not(all(windows, target_pointer_width = "32")))]
    let seconds = time.tv_sec;
    Ok(Some(Timestamp { seconds, nanos }.as_system_time()))
}

extern "C" fn utime(path: *const c_char, times: *const Utime) -> c_int {
    call(path, |ctx, path| {
        let now = SystemTime::now();
        // SAFETY: A non-null FUSE utimbuf points to one initialized structure.
        let (accessed, modified) = match unsafe { times.as_ref() } {
            Some(times) => {
                let to_time = |tv_sec| requested_time(&Timespec { tv_sec, tv_nsec: 0 }, now);
                (to_time(times.accessed)?, to_time(times.modified)?)
            }
            None => (Some(now), Some(now)),
        };
        ctx.runtime
            .block_on(ctx.workspace.set_times(&path, accessed, modified))?;
        Ok(0)
    })
}

extern "C" fn utimens(path: *const c_char, times: *const [Timespec; 2]) -> c_int {
    call(path, |ctx, path| {
        let now = SystemTime::now();
        // SAFETY: A non-null FUSE timespec array contains the access and modification times.
        let (accessed, modified) = match unsafe { times.as_ref() } {
            Some([accessed, modified]) => (
                requested_time(accessed, now)?,
                requested_time(modified, now)?,
            ),
            None => (Some(now), Some(now)),
        };
        ctx.runtime
            .block_on(ctx.workspace.set_times(&path, accessed, modified))?;
        Ok(0)
    })
}

extern "C" fn fgetattr(path: *const c_char, stat: *mut Stat, _: Opaque) -> c_int {
    getattr(path, stat)
}

extern "C" fn readlink(path: *const c_char, out: *mut c_char, size: usize) -> c_int {
    call(path, |ctx, path| {
        if out.is_null() || size == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let target = ctx.runtime.block_on(ctx.workspace.readlink(&path))?;
        let count = target.len().min(size - 1);
        // SAFETY: The FUSE readlink output buffer has size writable bytes,
        // including the terminator. The source does not alias that buffer.
        unsafe {
            ptr::copy_nonoverlapping(target.as_ptr(), out.cast(), count);
            *out.add(count) = 0;
        }
        Ok(0)
    })
}

extern "C" fn mkdir(path: *const c_char, mode: Mode) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime.block_on(ctx.workspace.create(
            &path,
            EntryKind::Directory,
            convert_mode(mode),
            &[],
        ))?;
        Ok(0)
    })
}

extern "C" fn create(path: *const c_char, mode: Mode, _: Opaque) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime.block_on(ctx.workspace.create(
            &path,
            EntryKind::File,
            convert_mode(mode),
            &[],
        ))?;
        Ok(0)
    })
}

extern "C" fn open(path: *const c_char, _: Opaque) -> c_int {
    call(path, |ctx, path| {
        if ctx.workspace.lookup(&path)?.kind != EntryKind::File {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        Ok(0)
    })
}

extern "C" fn unlink(path: *const c_char) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime.block_on(ctx.workspace.remove(&path, false))?;
        ctx.inodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&path);
        Ok(0)
    })
}

extern "C" fn rmdir(path: *const c_char) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime.block_on(ctx.workspace.remove(&path, true))?;
        ctx.inodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&path);
        Ok(0)
    })
}

extern "C" fn symlink(target: *const c_char, path: *const c_char) -> c_int {
    call(path, |ctx, path| {
        if target.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: FUSE supplies the link contents as a terminated string
        // valid for the duration of this callback.
        let contents = unsafe { CStr::from_ptr(target) }.to_bytes();
        ctx.runtime.block_on(
            ctx.workspace
                .create(&path, EntryKind::Symlink, 0o777, contents),
        )?;
        Ok(0)
    })
}

extern "C" fn rename(old: *const c_char, new: *const c_char) -> c_int {
    call(old, |ctx, old| {
        if new.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: The second path has the same FUSE lifetime as the first.
        let new = unsafe { CStr::from_ptr(new) }
            .to_str()
            .map_err(io::Error::other)?;
        let new = RelPath::try_from(
            new.strip_prefix('/')
                .ok_or(io::ErrorKind::InvalidInput)?
                .to_owned(),
        )?;
        ctx.runtime
            .block_on(ctx.workspace.rename(&old, &new, true))?;
        ctx.inodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rename(&old, &new)?;
        Ok(0)
    })
}

extern "C" fn chmod(path: *const c_char, mode: Mode) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime
            .block_on(ctx.workspace.setattr(&path, Some(convert_mode(mode)), None))?;
        Ok(0)
    })
}

extern "C" fn truncate(path: *const c_char, size: i64) -> c_int {
    call(path, |ctx, path| {
        let size = u64::try_from(size).map_err(|_| io::ErrorKind::InvalidInput)?;
        ctx.runtime
            .block_on(ctx.workspace.setattr(&path, None, Some(size)))?;
        Ok(0)
    })
}

extern "C" fn ftruncate(path: *const c_char, size: i64, _: Opaque) -> c_int {
    truncate(path, size)
}

extern "C" fn read(
    path: *const c_char,
    out: *mut c_char,
    size: usize,
    off: i64,
    _: Opaque,
) -> c_int {
    call(path, |ctx, path| {
        if size == 0 {
            return Ok(0);
        }
        if out.is_null() || size > c_int::MAX as usize {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let offset = u64::try_from(off).map_err(|_| io::ErrorKind::InvalidInput)?;
        let data = ctx
            .runtime
            .block_on(ctx.workspace.read(&path, offset, size))?;
        // SAFETY: FUSE promises size writable bytes and read returns at most size.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), out.cast(), data.len()) };
        Ok(data.len() as c_int)
    })
}

extern "C" fn write(
    path: *const c_char,
    data: *const c_char,
    size: usize,
    off: i64,
    _: Opaque,
) -> c_int {
    call(path, |ctx, path| {
        if size == 0 {
            return Ok(0);
        }
        if data.is_null() || size > c_int::MAX as usize {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let offset = u64::try_from(off).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: The callback owns a readable buffer of size bytes for the
        // duration of this synchronous FUSE request.
        let data = unsafe { std::slice::from_raw_parts(data.cast(), size) };
        let written = ctx
            .runtime
            .block_on(ctx.workspace.write(&path, offset, data))?;
        Ok(written as c_int)
    })
}

extern "C" fn readdir(
    path: *const c_char,
    out: Opaque,
    filler: FillDir,
    off: i64,
    _: Opaque,
) -> c_int {
    call(path, |ctx, path| {
        let entries = ctx.workspace.readdir(&path)?;
        let names = [".", ".."]
            .into_iter()
            .chain(entries.iter().map(RelPath::name));
        let offset = usize::try_from(off).map_err(|_| io::ErrorKind::InvalidInput)?;
        for (index, name) in names.enumerate().skip(offset) {
            let name = CString::new(name).map_err(io::Error::other)?;
            // SAFETY: out and filler are a matched pair supplied by the driver.
            // Name is terminated and remains alive through this callback.
            let full = unsafe { filler(out, name.as_ptr(), ptr::null(), (index + 1) as i64) };
            if full != 0 {
                break;
            }
        }
        Ok(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_driver_cannot_enter_the_loop_after_startup_timed_out() {
        let (ready, starting) = startup_gate();
        assert_eq!(ready.try_send(()), Err(mpsc::TrySendError::Full(())));
        assert_eq!(
            starting.recv_timeout(Duration::ZERO),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        drop(starting);
        assert!(ready.send(()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn timed_out_driver_keeps_the_checkout_reserved_until_rollback_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let parent = dunce::canonicalize(temp.path()).unwrap();
        let checkout = parent.join("checkout");
        let reservation = WindowsMountReservation::acquire(&checkout).unwrap();
        let (release, waiting) = mpsc::channel();
        let runner = std::thread::spawn(move || {
            let _reservation = reservation;
            waiting.recv().unwrap();
            Ok(0)
        });
        assert!(!finished_within(&runner, Duration::ZERO));
        assert!(mount_in_progress_under(&checkout));
        assert!(mount_in_progress_under(&parent));
        assert!(WindowsMountReservation::acquire(&checkout).is_err());
        release.send(()).unwrap();
        assert_eq!(join_driver(runner).unwrap(), 0);
        assert!(!mount_in_progress_under(&checkout));
    }

    #[cfg(windows)]
    #[test]
    fn unused_mountpoint_returns_after_failed_preflight_or_driver_teardown() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("mountpoint");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join(".git"), b"managed pointer").unwrap();
        {
            let _start = WindowsMountpoint::take(path.clone(), true).unwrap();
            assert!(!path.exists());
        }
        assert_eq!(
            std::fs::read(path.join(".git")).unwrap(),
            b"managed pointer"
        );

        let mut started = WindowsMountpoint::take(path.clone(), true).unwrap();
        assert!(!path.exists());
        std::fs::create_dir(&path).unwrap();
        started.restore().unwrap();
        assert_eq!(
            std::fs::read(path.join(".git")).unwrap(),
            b"managed pointer"
        );
    }

    #[test]
    fn native_inode_reuses_the_moved_tree_identity_and_retires_the_replaced_one() {
        let from = RelPath::try_from("source".to_owned()).unwrap();
        let file = from.join("file").unwrap();
        let to = RelPath::try_from("target".to_owned()).unwrap();
        let mut inodes = NativeInodes::default();
        let source = inodes.get(&from);
        let original_file = inodes.get(&file);
        let destination = inodes.get(&to);
        assert_ne!(source, 0);
        assert_ne!(source, destination);
        inodes.rename(&from, &to).unwrap();
        assert_eq!(inodes.get(&to), source);
        assert_eq!(inodes.get(&to.join("file").unwrap()), original_file);
        assert_ne!(inodes.get(&from), source);
        inodes.remove(&to);
        assert_ne!(inodes.get(&to), source);
    }

    #[test]
    fn native_inode_numbers_are_deterministic_across_lookup_orders() {
        let first = RelPath::try_from("usr/file".to_owned()).unwrap();
        let second = RelPath::try_from("bin/file".to_owned()).unwrap();
        let mut a = NativeInodes::default();
        let mut b = NativeInodes::default();
        let first_inode = a.get(&first);
        let second_inode = a.get(&second);
        assert_eq!(b.get(&second), second_inode);
        assert_eq!(b.get(&first), first_inode);
        assert_ne!(first_inode, second_inode);
        assert!(first_inode > 1 && second_inode > 1);
    }

    #[test]
    fn native_time_callbacks_follow_the_fuse_two_slot_layout() {
        let ops = operations();
        assert_eq!(ops.0[13], utime as *const c_void);
        assert_eq!(ops.0[36], utimens as *const c_void);
        let stamp = Timestamp {
            seconds: -2,
            nanos: 123_456_700,
        };
        assert_eq!(
            requested_time(&native_time(stamp).unwrap(), SystemTime::now()).unwrap(),
            Some(stamp.as_system_time())
        );
    }
}
