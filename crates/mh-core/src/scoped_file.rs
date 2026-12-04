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

fn open(path: &Path, write: bool) -> io::Result<File> {
    let (dir, name) = parent(path, write)?;
    let mut options = OpenOptions::new();
    options
        .read(!write)
        .write(write)
        .create(write)
        .follow(FollowSymlinks::No);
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
    open(path, false)
}

pub fn open_write(path: &Path) -> io::Result<File> {
    open(path, true)
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    let (dir, name) = parent(path, false)?;
    dir.create_dir(name)
}

pub fn create_dir_all(path: &Path) -> io::Result<()> {
    parent(&path.join("unused"), true).map(|_| ())
}

pub fn create_new(path: &Path) -> io::Result<File> {
    let (dir, name) = parent(path, true)?;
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
    let mut file = open(path, true)?;
    file.set_len(0)?;
    file.write_all(content)
}

pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let (dir, name) = parent(path, true)?;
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
    let result = file.write_all(content).and_then(|()| file.sync_all());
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
