//! Thin FUSE 2 runtime ABI bindings. No driver import library is linked.
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io,
    path::Path,
    ptr,
    sync::{Arc, Mutex, OnceLock, PoisonError, mpsc},
};

use crate::{EntryKind, RelPath, VfsError, VirtualWorkspace};

type Opaque = *mut c_void;
type FillDir = unsafe extern "C" fn(Opaque, *const c_char, *const Stat, i64) -> c_int;
#[cfg(windows)]
type Mode = u32;
#[cfg(target_os = "macos")]
type Mode = libc::mode_t;
#[cfg(target_os = "macos")]
type Stat = libc::stat;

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
    atime: [i64; 2],
    mtime: [i64; 2],
    ctime: [i64; 2],
    block_size: i32,
    blocks: i64,
    birth: [i64; 2],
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
}

pub(crate) struct NativeMount {
    context: Arc<Mutex<usize>>,
    #[cfg(target_os = "macos")]
    path: std::path::PathBuf,
    runner: Option<std::thread::JoinHandle<i32>>,
}

impl NativeMount {
    pub(crate) fn start(
        library: &Path,
        path: &Path,
        workspace: Arc<VirtualWorkspace>,
        runtime: tokio::runtime::Handle,
    ) -> Result<Self, VfsError> {
        let api = load(library)?;
        let mount = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|error| VfsError::InvalidPath(error.to_string()))?;
        let context = Arc::new(Mutex::new(0));
        let thread_context = Arc::clone(&context);
        let (ready, starting) = mpsc::sync_channel(1);
        let runner = std::thread::Builder::new()
            .name("meta-harness-fuse".into())
            .spawn(move || {
                let callback = Box::new(CallbackContext { runtime, workspace });
                let operations = operations();
                let mut args_array = [c"meta-harness".as_ptr().cast_mut(), ptr::null_mut()];
                let mut args = Args {
                    argc: 1,
                    argv: args_array.as_mut_ptr(),
                    allocated: 0,
                };
                // SAFETY: Mount path, argv, callbacks, and private data remain live
                // until after the native event loop and explicit teardown finish.
                unsafe {
                    let channel = invoke!(api.mount, mount.as_ptr(), &mut args);
                    if channel.is_null() {
                        invoke!(api.free_args, &mut args);
                        let _ = ready.send(false);
                        return -1;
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
                        let _ = ready.send(false);
                        return -1;
                    }
                    *thread_context
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = fuse as usize;
                    let code = if ready.send(true).is_ok() {
                        invoke!(api.run, fuse)
                    } else {
                        -1
                    };
                    *thread_context
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = 0;
                    invoke!(api.unmount, mount.as_ptr(), channel);
                    invoke!(api.destroy, fuse);
                    code
                }
            })?;
        match starting.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(true) => {}
            Ok(false) => {
                let _ = runner.join();
                return Err(VfsError::Unavailable(
                    "The native FUSE driver refused the mount.".into(),
                ));
            }
            Err(_) => {
                return Err(VfsError::Unavailable(
                    "The native FUSE driver did not finish mounting.".into(),
                ));
            }
        }
        Ok(Self {
            context,
            #[cfg(target_os = "macos")]
            path: path.to_owned(),
            runner: Some(runner),
        })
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
        {
            use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
            let mut command = tokio::process::Command::new("/sbin/umount");
            prepare_isolated_command(&mut command);
            let child = command
                .arg(&self.path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let _tree = ProcessTreeGuard::attach(&child);
            let _ = child.wait_with_output().await?;
        }
        if let Some(runner) = self.runner.take() {
            tokio::task::spawn_blocking(move || {
                runner
                    .join()
                    .map_err(|_| io::Error::other("FUSE loop panicked."))
            })
            .await
            .map_err(io::Error::other)??;
        }
        Ok(())
    }
}

impl Drop for NativeMount {
    fn drop(&mut self) {
        self.request_exit();
    }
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
    slots[14] = open as *const c_void;
    slots[15] = read as *const c_void;
    slots[16] = write as *const c_void;
    slots[26] = readdir as *const c_void;
    slots[32] = create as *const c_void;
    slots[33] = ftruncate as *const c_void;
    slots[34] = fgetattr as *const c_void;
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
        let api = API.get().ok_or(io::ErrorKind::NotConnected)?;
        // SAFETY: The driver's thread-local context is valid during this callback.
        let caller =
            unsafe { invoke!(api.get_context).as_ref() }.ok_or(io::ErrorKind::NotConnected)?;
        #[cfg(windows)]
        {
            value.mode = mode;
            value.size = size;
            value.nlink = links;
            value.uid = caller.uid;
            value.gid = caller.gid;
            value.block_size = 4096;
            value.blocks = size.saturating_add(511) / 512;
        }
        #[cfg(target_os = "macos")]
        {
            value.st_mode = mode as libc::mode_t;
            value.st_size = size;
            value.st_nlink = links;
            value.st_uid = caller.uid;
            value.st_gid = caller.gid;
            value.st_blksize = 4096;
            value.st_blocks = size.saturating_add(511) / 512;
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
        Ok(0)
    })
}

extern "C" fn rmdir(path: *const c_char) -> c_int {
    call(path, |ctx, path| {
        ctx.runtime.block_on(ctx.workspace.remove(&path, true))?;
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
