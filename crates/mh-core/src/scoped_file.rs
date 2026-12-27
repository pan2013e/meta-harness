//! Open an already-authorized, canonical file name without following a later link substitution.
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Component, Path},
};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected a canonical regular file path",
    )
}

pub(crate) fn valid_name(name: &OsStr) -> bool {
    #[cfg(windows)]
    {
        let name = name.to_string_lossy();
        !name.contains(':') && !name.ends_with(['.', ' '])
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        true
    }
}

fn parent(path: &Path, create: bool) -> io::Result<(Dir, &OsStr)> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let root = path.ancestors().last().ok_or_else(invalid)?;
    let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let mut parts = path
        .strip_prefix(root)
        .map_err(|_| invalid())?
        .components()
        .peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        if !valid_name(name) {
            return Err(invalid());
        }
        if parts.peek().is_none() {
            return Ok((dir, name));
        }
        dir = match dir.open_dir_nofollow(name) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                match dir.create_dir(name) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                dir.open_dir_nofollow(name)?
            }
            other => other?,
        };
    }
    Err(invalid())
}

fn open(path: &Path, write: bool, deny_delete: bool) -> io::Result<File> {
    let (dir, name) = parent(path, write)?;
    let mut options = OpenOptions::new();
    options
        .read(!write)
        .write(write)
        .create(write)
        .follow(FollowSymlinks::No);
    if deny_delete {
        pin_file_name(&mut options);
    }
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = dir.open_with(name, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

pub fn open_read(path: &Path) -> io::Result<File> {
    open(path, false, false)
}

pub fn open_read_pinned(path: &Path) -> io::Result<File> {
    open(path, false, true)
}

pub fn open_write(path: &Path) -> io::Result<File> {
    open(path, true, false)
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    dir.create_dir(name)
}

pub fn create_dir_all(path: &Path) -> io::Result<()> {
    parent(&path.join("unused"), true).map(|_| ())
}

pub fn open_directory(path: &Path) -> io::Result<File> {
    let (dir, name) = parent(path, false)?;
    Ok(dir.open_dir_nofollow(name)?.into_std_file())
}

#[cfg(unix)]
pub fn sync_directory(directory: &File) -> io::Result<()> {
    use cap_std::fs::OpenOptionsExt;
    // The capability handle itself can be O_PATH. Open the same directory
    // relative to that handle to obtain a descriptor suitable for fsync.
    let dir = Dir::from_std_file(directory.try_clone()?);
    let mut options = OpenOptions::new();
    options
        .read(true)
        .follow(FollowSymlinks::No)
        .custom_flags(libc::O_DIRECTORY);
    dir.open_with(".", &options)?.sync_all()
}

#[cfg(target_os = "linux")]
pub fn make_directory_owner_writable(path: &Path) -> io::Result<()> {
    use cap_std::fs::PermissionsExt;
    let (parent, name) = parent(path, false)?;
    let dir = parent.open_dir_nofollow(name)?;
    let mode = dir.dir_metadata()?.permissions().mode();
    if mode & 0o700 != 0o700 {
        dir.set_permissions(".", cap_std::fs::Permissions::from_mode(mode | 0o700))?;
    }
    Ok(())
}

pub fn create_private_directory(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    let mut builder = cap_std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    dir.create_dir_with(name, &builder)
}

pub fn create_private_file(path: &Path) -> io::Result<File> {
    open_private_file(path, true)
}

pub fn open_private_lock_file(path: &Path) -> io::Result<File> {
    open_private_file(path, false)
}

fn open_private_file(path: &Path, new: bool) -> io::Result<File> {
    let (dir, name) = parent(path, false)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).follow(FollowSymlinks::No);
    pin_file_name(&mut options);
    options.create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    // On Darwin, racing openat calls that use O_CREAT alone can return ENOENT.
    // Create exclusively, then open the winner's file without a creation flag.
    let file = match dir.open_with(name, &options) {
        Err(error) if !new && error.kind() == io::ErrorKind::AlreadyExists => {
            dir.open_with(name, options.create_new(false))?
        }
        result => result?,
    }
    .into_std();
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

fn pin_file_name(options: &mut OpenOptions) {
    // SQLite reopens the checked name. Keep that name bound to the open
    // handle on Windows, where SQLite's VFS can follow a leaf reparse point.
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    #[cfg(not(windows))]
    let _ = options;
}

pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    use cap_fs_ext::MetadataExt;
    let meta = cap_std::fs::Metadata::from_file(file)?;
    Ok((meta.dev(), meta.ino()))
}

pub fn create_new(path: &Path) -> io::Result<File> {
    create_new_with_parent(path, true)
}

pub fn create_new_in_existing_directory(path: &Path) -> io::Result<File> {
    create_new_with_parent(path, false)
}

fn create_new_with_parent(path: &Path, create_parents: bool) -> io::Result<File> {
    let (dir, name) = parent(path, create_parents)?;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    Ok(dir.open_with(name, &options)?.into_std())
}

#[cfg(unix)]
pub fn symlink(target: &Path, path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, true)?;
    dir.symlink(target, name)
}

#[cfg(unix)]
pub fn symlink_to_absolute_path(target: &Path, path: &Path) -> io::Result<()> {
    if !target.is_absolute() {
        return Err(invalid());
    }
    let (dir, name) = parent(path, true)?;
    dir.symlink_contents(target, name)
}

#[cfg(windows)]
pub fn symlink(target: &Path, path: &Path, directory: bool) -> io::Result<()> {
    let (dir, name) = parent(path, true)?;
    if directory {
        dir.symlink_dir(target, name)
    } else {
        dir.symlink_file(target, name)
    }
}

pub fn read_link(path: &Path) -> io::Result<std::path::PathBuf> {
    let (dir, name) = parent(path, false)?;
    dir.read_link_contents(name)
}

pub fn remove_empty_dir(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    dir.remove_dir(name)
}

pub fn remove_marked_directory(path: &Path, marker: &OsStr) -> io::Result<()> {
    if Path::new(marker).file_name() != Some(marker) || !valid_name(marker) {
        return Err(invalid());
    }
    let dir = Dir::from_std_file(open_directory(path)?);
    if !dir.symlink_metadata(marker)?.is_file() {
        return Err(invalid());
    }
    // Leave the marker in place until the payload has been removed so the
    // caller can retry if removal of a child fails.
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        if name == marker {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            dir.remove_dir_all(&name)?;
        } else {
            dir.remove_file(&name)?;
        }
    }
    dir.remove_file(marker)?;
    if let Err(error) = dir.remove_open_dir() {
        // Only the empty directory remains. Keep a marker so it stays visible
        // and can be discarded again after the parent becomes writable.
        let retry_marker = path.join(marker);
        match create_new(&retry_marker) {
            Ok(_) => {}
            Err(restore_error)
                if matches!(
                    restore_error.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
                ) => {}
            Err(restore_error) => {
                return Err(io::Error::other(format!(
                    "{error}. Could not restore the retry marker: {restore_error}"
                )));
            }
        }
        return Err(error);
    }
    Ok(())
}

pub fn read_dir_entries(
    path: &Path,
    limit: usize,
) -> io::Result<Vec<(std::ffi::OsString, cap_std::fs::Metadata)>> {
    let (dir, name) = parent(path, false)?;
    dir.open_dir_nofollow(name)?
        .entries()?
        .take(limit)
        .filter_map(|entry| {
            let result = entry.and_then(|entry| Ok((entry.file_name(), entry.metadata()?)));
            match result {
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                result => Some(result),
            }
        })
        .collect()
}

pub fn symlink_metadata(path: &Path) -> io::Result<cap_std::fs::Metadata> {
    let (dir, name) = parent(path, false)?;
    dir.symlink_metadata(name)
}

pub fn read_dir_names(path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let (dir, name) = parent(path, false)?;
    dir.open_dir_nofollow(name)?
        .entries()?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let (source, old_name) = parent(from, false)?;
    let (destination, new_name) = parent(to, false)?;
    source.rename(old_name, &destination, new_name)
}

/// Rename an existing entry without overwriting another file or directory.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (source, old_name) = parent(from, false)?;
    let (destination, new_name) = parent(to, false)?;
    let info = source.symlink_metadata(old_name)?;
    if info.is_symlink() || !(info.is_file() || info.is_dir()) {
        return Err(invalid());
    }
    rename_entry_new(&source, old_name, &destination, new_name)
}

/// Move a file or symbolic link to a free name in an existing folder, without
/// ever overwriting what is there.
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    move_new_using(from, to, rename_entry_new)
}

fn move_new_using(
    from: &Path,
    to: &Path,
    rename: fn(&Dir, &OsStr, &Dir, &OsStr) -> io::Result<()>,
) -> io::Result<()> {
    let (source, old_name) = parent(from, false)?;
    let (destination, new_name) = parent(to, false)?;
    // A create-and-copy fallback is unsafe. If the copy fails, another
    // writer may already have replaced the destination with a different file.
    rename(&source, old_name, &destination, new_name).map_err(|error| {
        if exclusive_rename_unsupported(&error) {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "This filesystem cannot safely move files without replacing an existing file.",
            )
        } else {
            error
        }
    })
}

/// Some filesystems, such as exFAT and network mounts, only offer a replacing rename.
fn exclusive_rename_unsupported(error: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
    ) {
        return true;
    }
    error.kind() == io::ErrorKind::Unsupported
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_entry_new(source: &Dir, old: &OsStr, destination: &Dir, new: &OsStr) -> io::Result<()> {
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
    };
    let old = CString::new(old.as_bytes())?;
    let new = CString::new(new.as_bytes())?;
    // SAFETY: Both descriptors pin directory handles, and both names are live,
    // NUL-terminated single components. The operation must fail if new exists.
    let result = unsafe {
        #[cfg(target_os = "linux")]
        {
            libc::syscall(
                libc::SYS_renameat2,
                source.as_raw_fd(),
                old.as_ptr(),
                destination.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            ) as i32
        }
        #[cfg(target_os = "macos")]
        {
            libc::renameatx_np(
                source.as_raw_fd(),
                old.as_ptr(),
                destination.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_EXCL,
            )
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn rename_entry_new(source: &Dir, old: &OsStr, destination: &Dir, new: &OsStr) -> io::Result<()> {
    use cap_std::fs::OpenOptionsExt;
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows_sys::{
        Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile},
        Win32::{
            Foundation::{HANDLE, RtlNtStatusToDosError},
            Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS},
            System::IO::IO_STATUS_BLOCK,
        },
    };

    #[repr(C)]
    struct RenameInfo {
        flags: u32,
        root: HANDLE,
        name_bytes: u32,
        name: [u16; 256],
    }
    let file = source.open_with(
        old,
        OpenOptions::new()
            .read(true)
            .access_mode(DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .follow(FollowSymlinks::No),
    )?;
    let name: Vec<_> = new.encode_wide().collect();
    let mut info = RenameInfo {
        flags: 0,
        root: destination.as_raw_handle() as HANDLE,
        name_bytes: u32::try_from(name.len() * 2).map_err(|_| invalid())?,
        name: [0; 256],
    };
    info.name
        .get_mut(..name.len())
        .ok_or_else(invalid)?
        .copy_from_slice(&name);
    // SAFETY: The FILE_RENAME_INFORMATION buffer owns the UTF-16 name and
    // both handles stay live. The source handle is synchronous.
    let mut result = std::mem::MaybeUninit::<IO_STATUS_BLOCK>::uninit();
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle() as HANDLE,
            result.as_mut_ptr(),
            (&info as *const RenameInfo).cast(),
            std::mem::offset_of!(RenameInfo, name) as u32 + info.name_bytes,
            FileRenameInformation,
        )
    };
    if status < 0 {
        // SAFETY: This converts a status value returned by the OS.
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ))
    } else {
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn rename_entry_new(_: &Dir, _: &OsStr, _: &Dir, _: &OsStr) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
    let (source, old_name) = parent(from, false)?;
    let (destination, new_name) = parent(to, false)?;
    source.hard_link(old_name, &destination, new_name)
}

#[cfg(windows)]
pub fn remove_readonly_file(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    let metadata = dir.symlink_metadata(name)?;
    let mut permissions = metadata.permissions();
    if metadata.is_file() && permissions.readonly() {
        permissions.set_readonly(false);
        dir.set_symlink_permissions(name, permissions)?;
    }
    dir.remove_file(name)
}

#[cfg(target_os = "macos")]
pub fn clone_file(source: &File, path: &Path) -> io::Result<()> {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, io::AsRawFd},
    };
    let (dir, name) = parent(path, true)?;
    let name = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    // SAFETY: Both descriptors are held by live files. The destination is a
    // single NUL-terminated name within the opened directory.
    if unsafe { libc::fclonefileat(source.as_raw_fd(), dir.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = open_write(path)?;
    file.set_len(0)?;
    file.write_all(content)
}

pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    replace_in_parent(path, content, false)
}

/// Atomically replace an existing regular file and keep its permissions.
pub fn replace_regular(path: &Path, content: &[u8]) -> io::Result<()> {
    replace_in_parent(path, content, true)
}

fn replace_in_parent(path: &Path, content: &[u8], existing_only: bool) -> io::Result<()> {
    use std::io::Write;
    let (dir, name) = parent(path, !existing_only)?;
    let permissions = if existing_only {
        let metadata = dir.symlink_metadata(name)?;
        if !metadata.is_file() {
            return Err(invalid());
        }
        let permissions = metadata.permissions();
        #[cfg(windows)]
        if permissions.readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The file is read-only.",
            ));
        }
        #[cfg(unix)]
        let permissions = {
            use cap_std::fs::PermissionsExt;
            cap_std::fs::Permissions::from_mode(permissions.mode() & 0o777)
        };
        Some(permissions)
    } else {
        None
    };
    let temp = format!(".mh-config-{}", uuid::Uuid::new_v4().simple());
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = dir.open_with(&temp, &options)?;
    let result = file.write_all(content).and_then(|()| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()
    });
    drop(file);
    let result = result.and_then(|()| dir.rename(&temp, &dir, name));
    if result.is_err() {
        let _ = dir.remove_file(&temp);
    }
    result
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    dir.remove_file(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_an_existing_private_lock_preserves_its_identity_and_contents() {
        use std::io::{Read, Write};

        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        let path = dir.join("startup.lock");
        let mut first = open_private_lock_file(&path).unwrap();
        first.write_all(b"existing lock file").unwrap();
        assert_eq!(
            create_private_file(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut second = open_private_lock_file(&path).unwrap();
        assert_eq!(
            file_identity(&first).unwrap(),
            file_identity(&second).unwrap()
        );
        let mut contents = Vec::new();
        second.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"existing lock file");
        drop(first);
        drop(second);
        remove_file(&path).unwrap();
        remove_empty_dir(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn private_file_handles_block_replacement_until_closed() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        let source = dir.join("private.sqlite");
        let target = dir.join("moved.sqlite");
        let held = create_private_file(&source).unwrap();
        assert!(rename(&source, &target).is_err());
        drop(held);
        rename(&source, &target).unwrap();
        let held = open_read_pinned(&target).unwrap();
        assert!(rename(&target, &source).is_err());
        drop(held);
        remove_file(&target).unwrap();
        remove_empty_dir(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn parent_rejects_trailing_dot_and_space_in_each_component() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        for name in [
            "outer./file.txt",
            "outer /file.txt",
            "file.txt.",
            "file.txt ",
        ] {
            assert_eq!(
                write(&dir.join(name), b"denied").unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{name}"
            );
        }
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn rename_new_preserves_existing_destinations() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let from = base.join("source");
        let taken = base.join("taken");
        let next = base.join("renamed");
        std::fs::write(&from, "source").unwrap();
        std::fs::write(&taken, "existing").unwrap();
        assert_eq!(
            super::rename_new(&from, &taken).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "existing");
        super::rename_new(&from, &next).unwrap();
        assert_eq!(std::fs::read_to_string(&next).unwrap(), "source");
        std::fs::create_dir(&from).unwrap();
        super::rename_new(&from, &base.join("moved-folder")).unwrap();
        assert!(base.join("moved-folder").is_dir());
    }

    #[test]
    fn unsupported_exclusive_rename_never_starts_a_copy() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let (from, to) = (base.join("source"), base.join("destination"));
        std::fs::write(&from, "reviewed").unwrap();
        let attempt = || {
            super::move_new_using(&from, &to, |_, _, _, _| {
                Err(std::io::ErrorKind::Unsupported.into())
            })
        };
        assert_eq!(
            attempt().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
        assert!(!to.exists());
        std::fs::write(&to, "late save").unwrap();
        assert!(attempt().is_err());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "late save");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "reviewed");
    }

    #[test]
    fn moving_to_a_new_name_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let (from, taken, next) = (base.join("from"), base.join("taken"), base.join("next"));
        std::fs::write(&taken, "existing").unwrap();
        std::fs::write(&from, "source").unwrap();
        assert_eq!(
            super::move_new(&from, &taken).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "existing");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "source");
        super::move_new(&from, &next).unwrap();
        assert_eq!(std::fs::read_to_string(&next).unwrap(), "source");
        assert!(!from.exists());
        std::fs::remove_file(&next).unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../missing", &from).unwrap();
            assert_eq!(
                super::move_new(&from, &taken).unwrap_err().kind(),
                std::io::ErrorKind::AlreadyExists
            );
            super::move_new(&from, &next).unwrap();
            assert_eq!(
                std::fs::read_link(&next).unwrap(),
                std::path::Path::new("../missing")
            );
            std::fs::remove_file(&next).unwrap();
        }
    }

    #[test]
    fn authorized_regular_files_can_be_created_and_replaced() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        let file = dir.join("nested").join("file.txt");
        write(&file, b"first").unwrap();
        write(&file, b"new").unwrap();
        assert_eq!(
            std::io::read_to_string(open_read(&file).unwrap()).unwrap(),
            "new"
        );
        assert!(open_read(&dir).is_err());
        #[cfg(unix)]
        {
            let link = dir.join("alias");
            std::os::unix::fs::symlink(dir.join("nested"), &link).unwrap();
            assert!(open_read(&link.join("file.txt")).is_err());
            assert!(write(&link.join("file.txt"), b"other").is_err());
            assert_eq!(std::fs::read(&file).unwrap(), b"new");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
