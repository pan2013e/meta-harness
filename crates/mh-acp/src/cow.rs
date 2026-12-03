use std::{
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};

use mh_core::scoped_file;

#[derive(Debug)]
pub enum CowCloneResult {
    Cloned,
    Unsupported,
    Failed(io::Error),
}

impl From<io::Result<()>> for CowCloneResult {
    fn from(result: io::Result<()>) -> Self {
        match result {
            Ok(()) => Self::Cloned,
            Err(error) if unsupported(&error) => Self::Unsupported,
            Err(error) => Self::Failed(error),
        }
    }
}

fn unsupported(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices
    ) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if matches!(error.raw_os_error(), Some(libc::ENOTTY | libc::EINVAL)) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(1 | 17 | 50 | 87)) {
        return true;
    }
    false
}

fn clone_entry(source: &Path, dest: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(source)?;
    if info.is_symlink() {
        #[cfg(unix)]
        return scoped_file::symlink(&fs::read_link(source)?, dest);
    }
    let file = scoped_file::open_read(source)?;
    native_clone(&file, dest)?;
    fs::set_permissions(dest, file.metadata()?.permissions())
}

pub(crate) fn available_on(root: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(root)
            .and_then(|dir| block_clone_supported(&dir))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        cfg!(any(target_os = "linux", target_os = "macos"))
    }
}

/// Clone exactly the tracked paths selected by Git into a fresh checkout.
pub(crate) fn try_cow_clone_paths(src: &Path, dst: &Path, paths: &[PathBuf]) -> CowCloneResult {
    let result = paths.iter().try_for_each(|path| {
        if path.components().any(|part| match part {
            Component::Normal(name) => {
                name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".meta-harness")
            }
            _ => true,
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe tracked clone path",
            ));
        }
        clone_entry(&src.join(path), &dst.join(path))
    });
    result.into()
}

/// Clone a seed tree into an empty staging directory. Follow no directory links.
pub fn try_cow_clone_tree(src_root: &Path, dst_root: &Path, skip_rel: &[&str]) -> CowCloneResult {
    try_cow_clone_tree_within(src_root, dst_root, skip_rel, src_root)
}

pub(crate) fn try_cow_clone_tree_within(
    src_root: &Path,
    dst_root: &Path,
    skip_rel: &[&str],
    allowed_root: &Path,
) -> CowCloneResult {
    fn clone_directory(
        src: &Path,
        dst: &Path,
        rel: &Path,
        skips: &[&str],
        allowed: &Path,
    ) -> io::Result<()> {
        let dir = src.join(rel);
        if !dir.starts_with(allowed) || dunce::canonicalize(&dir)? != dir {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = rel.join(&name);
            if name.eq_ignore_ascii_case(".git")
                || name.eq_ignore_ascii_case(".meta-harness")
                || skips.iter().any(|skip| path == Path::new(skip))
            {
                continue;
            }
            let ty = entry.file_type()?;
            if ty.is_dir() {
                scoped_file::create_dir_all(&dst.join(&path))?;
                clone_directory(src, dst, &path, skips, allowed)?;
            } else if ty.is_symlink() {
                #[cfg(unix)]
                if let Ok(target) = dunce::canonicalize(entry.path())
                    && target.starts_with(allowed)
                {
                    let link = fs::read_link(entry.path())?;
                    if !link.is_absolute() {
                        scoped_file::symlink(&link, &dst.join(&path))?;
                    }
                }
            } else if ty.is_file() {
                clone_entry(&entry.path(), &dst.join(&path))?;
            }
        }
        Ok(())
    }
    let result = (|| {
        let source = dunce::canonicalize(src_root)?;
        let dest = dunce::canonicalize(dst_root)?;
        let allowed = dunce::canonicalize(allowed_root)?;
        if !source.starts_with(&allowed)
            || dest.starts_with(&source)
            || src_root.symlink_metadata()?.is_symlink()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "overlapping or linked seed directories",
            ));
        }
        clone_directory(&source, &dest, Path::new(""), skip_rel, &allowed)
    })();
    result.into()
}

#[cfg(target_os = "linux")]
fn native_clone(source: &File, dest: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let target = scoped_file::create_new(dest)?;
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // SAFETY: FICLONE takes an open destination fd and a source fd as an
    // integer argument. Both descriptors are owned throughout the ioctl.
    if unsafe { libc::ioctl(target.as_raw_fd(), FICLONE, source.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn native_clone(source: &File, dest: &Path) -> io::Result<()> {
    scoped_file::clone_file(source, dest)
}

#[cfg(windows)]
fn block_clone_supported(file: &File) -> io::Result<bool> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::{
        Storage::FileSystem::GetVolumeInformationByHandleW,
        System::SystemServices::FILE_SUPPORTS_BLOCK_REFCOUNTING,
    };
    let mut flags = 0;
    // SAFETY: The file handle is live and flags points to a DWORD. Optional
    // output buffers are omitted with null pointers and zero lengths.
    let queried = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut flags,
            ptr::null_mut(),
            0,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0)
}

#[cfg(windows)]
fn native_clone(source: &File, dest: &Path) -> io::Result<()> {
    use std::{
        io::{Seek, SeekFrom},
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumePathNameW},
        System::{
            IO::DeviceIoControl,
            Ioctl::{DUPLICATE_EXTENTS_DATA, FSCTL_DUPLICATE_EXTENTS_TO_FILE},
        },
    };
    if !block_clone_supported(source)? {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut target = scoped_file::create_new(dest)?;
    let path = dest
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut volume = vec![0; 32_768];
    // SAFETY: Path is a terminated wide string. The output buffer has the
    // specified capacity in UTF-16 code units.
    if unsafe { GetVolumePathNameW(path.as_ptr(), volume.as_mut_ptr(), 32_768) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    // SAFETY: The successful volume lookup wrote a terminated wide string.
    // Each output pointer addresses a separate initialized DWORD.
    if unsafe {
        GetDiskFreeSpaceW(
            volume.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free,
            &mut total,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let cluster = u64::from(sectors) * u64::from(bytes);
    if cluster == 0 || cluster > (1 << 30) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let len = source.metadata()?.len();
    let aligned = len / cluster * cluster;
    target.set_len(len)?;
    let limit = (1 << 30) / cluster * cluster;
    let mut offset = 0;
    while offset < aligned {
        let count = (aligned - offset).min(limit);
        let start = i64::try_from(offset).map_err(io::Error::other)?;
        let extents = DUPLICATE_EXTENTS_DATA {
            FileHandle: source.as_raw_handle(),
            SourceFileOffset: start,
            TargetFileOffset: start,
            ByteCount: i64::try_from(count).map_err(io::Error::other)?,
        };
        let mut returned = 0;
        // SAFETY: Both files are live, the initialized input structure has the
        // specified byte size and there is no output buffer or overlapped I/O.
        if unsafe {
            DeviceIoControl(
                target.as_raw_handle(),
                FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                (&raw const extents).cast(),
                size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        offset += count;
    }
    if aligned != len {
        let mut reader = source;
        reader.seek(SeekFrom::Start(aligned))?;
        target.seek(SeekFrom::Start(aligned))?;
        io::copy(&mut reader, &mut target)?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn native_clone(_source: &File, _dest: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clone_uses_shared_extents_when_supported_and_preserves_source_writes() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("src");
        let target = root.path().join("dst");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let fixture = vec![42; 128 * 1024];
        fs::write(source.join("file"), &fixture).unwrap();
        match try_cow_clone_tree(&source, &target, &[]) {
            CowCloneResult::Cloned => {
                assert_eq!(fs::read(target.join("file")).unwrap(), fixture);
                fs::write(target.join("file"), "changed").unwrap();
                assert_eq!(fs::read(source.join("file")).unwrap(), fixture);
            }
            CowCloneResult::Unsupported => {
                assert_eq!(fs::read(source.join("file")).unwrap(), fixture)
            }
            CowCloneResult::Failed(error) => {
                panic!("native clone returned an unexpected error: {error}")
            }
        }
    }

    #[test]
    fn seed_paths_are_portable_and_protect_metadata() {
        for invalid in [
            "../escape",
            "nested/../escape",
            ".git",
            "nested/.GIT/config",
            "nested/.meta-harness/cache",
            "/opt",
            "C:/other",
            "C:other",
            "\\\\server\\share",
        ] {
            assert!(
                mh_core::normalize_cow_seed_dirs(&[invalid.into()]).is_err(),
                "{invalid}"
            );
        }
        assert_eq!(
            mh_core::normalize_cow_seed_dirs(&["web\\node_modules".into()]).unwrap(),
            ["web/node_modules"]
        );
    }

    #[tokio::test]
    async fn checkout_index_is_clean_with_native_clone_or_git_fallback() {
        use crate::worktree::{
            CowWorktreeOptions, clean_worktree_head, create_integration_with_cow,
            ensure_member_with_cow, init_git_repo,
        };
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        fs::write(root.join("tracked.txt"), "tracked data").unwrap();
        init_git_repo(&root).await.unwrap();
        let flags = CowWorktreeOptions {
            enabled: true,
            seed_dirs: &[],
        };
        let integration = create_integration_with_cow(&root, "cow-test", flags)
            .await
            .unwrap();
        let member = ensure_member_with_cow(&root, "cow-test", &integration.branch, "coder", flags)
            .await
            .unwrap();
        assert_eq!(
            clean_worktree_head(&integration.path).await.unwrap(),
            integration.base_commit_sha
        );
        assert_eq!(
            clean_worktree_head(&member.path).await.unwrap(),
            integration.base_commit_sha
        );
        scoped_file::write(&member.path.join("tracked.txt"), b"executor edit").unwrap();
        assert_eq!(
            fs::read_to_string(integration.path.join("tracked.txt")).unwrap(),
            "tracked data"
        );
        assert_eq!(
            fs::read_to_string(root.join("tracked.txt")).unwrap(),
            "tracked data"
        );
    }
}
