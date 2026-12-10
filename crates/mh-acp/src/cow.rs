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
    let generic = matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices
    );
    #[cfg(target_os = "linux")]
    {
        generic || matches!(error.raw_os_error(), Some(libc::ENOTTY | libc::EINVAL))
    }
    #[cfg(windows)]
    {
        generic || matches!(error.raw_os_error(), Some(1 | 17 | 50 | 87))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        generic
    }
}

fn clone_entry(source: &Path, dest: &Path, preserve_modified: bool) -> io::Result<()> {
    let info = fs::symlink_metadata(source)?;
    if info.is_symlink() {
        #[cfg(unix)]
        return scoped_file::symlink(&fs::read_link(source)?, dest);
    }
    let file = scoped_file::open_read(source)?;
    native_clone(&file, dest, preserve_modified)?;
    fs::set_permissions(dest, file.metadata()?.permissions())
}

fn is_worktree_metadata(path: &Path) -> bool {
    path.components().any(|part| match part {
        Component::Normal(name) => {
            name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".meta-harness")
        }
        _ => false,
    })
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
        if is_worktree_metadata(path)
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe tracked clone path",
            ));
        }
        clone_entry(&src.join(path), &dst.join(path), false)
    });
    result.into()
}

/// Clone a seed tree into an empty staging directory. Follow no directory links.
pub fn try_cow_clone_tree(src_root: &Path, dst_root: &Path, skip_rel: &[&str]) -> CowCloneResult {
    fn clone_directory(src: &Path, dst: &Path, rel: &Path, skips: &[&str]) -> io::Result<()> {
        let dir = src.join(rel);
        if dunce::canonicalize(&dir)? != dir {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = rel.join(&name);
            if is_worktree_metadata(&path) || skips.iter().any(|skip| path == Path::new(skip)) {
                continue;
            }
            let ty = entry.file_type()?;
            if ty.is_dir() {
                scoped_file::create_dir_all(&dst.join(&path))?;
                clone_directory(src, dst, &path, skips)?;
            } else if ty.is_symlink() {
                #[cfg(unix)]
                if let Ok(target) = dunce::canonicalize(entry.path())
                    && let Ok(relative_target) = target.strip_prefix(src)
                    && !is_worktree_metadata(relative_target)
                {
                    let link = fs::read_link(entry.path())?;
                    let mut relative = rel.to_path_buf();
                    let contained = link.components().all(|part| match part {
                        Component::Normal(name) => {
                            relative.push(name);
                            true
                        }
                        Component::CurDir => true,
                        Component::ParentDir => relative.pop(),
                        _ => false,
                    });
                    if contained && !is_worktree_metadata(&link) {
                        scoped_file::symlink(&link, &dst.join(&path))?;
                    }
                }
            } else if ty.is_file() {
                clone_entry(&entry.path(), &dst.join(&path), true)?;
            }
        }
        Ok(())
    }
    let result = (|| {
        let source = dunce::canonicalize(src_root)?;
        let dest = dunce::canonicalize(dst_root)?;
        if dest.starts_with(&source)
            || dst_root.symlink_metadata()?.is_symlink()
            || src_root.symlink_metadata()?.is_symlink()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "overlapping or linked seed directories",
            ));
        }
        clone_directory(&source, &dest, Path::new(""), skip_rel)
    })();
    result.into()
}

#[cfg(any(target_os = "linux", windows))]
fn clone_into_new_file(dest: &Path, clone: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
    let target = scoped_file::create_new(dest)?;
    let result = clone(&target);
    drop(target);
    if result.is_err() {
        match scoped_file::remove_file(dest) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    result
}

#[cfg(target_os = "linux")]
fn native_clone(source: &File, dest: &Path, preserve_modified: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    const FICLONE: libc::Ioctl = libc::FICLONE;
    // Build tools compare timestamps within a seed tree to decide what is fresh.
    let modified = preserve_modified
        .then(|| source.metadata()?.modified())
        .transpose()?;
    clone_into_new_file(dest, |target| {
        // SAFETY: Both descriptors are live. FICLONE reads the source descriptor
        // from ioctl's unsigned-long variadic argument.
        if unsafe {
            libc::ioctl(
                target.as_raw_fd(),
                FICLONE,
                source.as_raw_fd() as libc::c_ulong,
            )
        } == 0
        {
            modified.map_or(Ok(()), |time| target.set_modified(time))
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

#[cfg(target_os = "macos")]
fn native_clone(source: &File, dest: &Path, preserve_modified: bool) -> io::Result<()> {
    let modified = preserve_modified
        .then(|| source.metadata()?.modified())
        .transpose()?;
    scoped_file::clone_file(source, dest)?;
    modified.map_or(Ok(()), |time| {
        scoped_file::open_read(dest)?.set_modified(time)
    })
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
fn cluster_size(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumePathNameW};
    let path = path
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
    Ok(u64::from(sectors) * u64::from(bytes))
}

#[cfg(windows)]
fn mark_sparse(file: &File) -> io::Result<()> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let mut returned = 0;
    // SAFETY: The live file handle supports synchronous I/O. The optional
    // input is omitted to enable sparse allocation.
    if unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn native_clone(source: &File, dest: &Path, preserve_modified: bool) -> io::Result<()> {
    use std::{
        os::windows::{fs::MetadataExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE,
        System::{
            IO::DeviceIoControl,
            Ioctl::{DUPLICATE_EXTENTS_DATA, FSCTL_DUPLICATE_EXTENTS_TO_FILE},
        },
    };
    if !block_clone_supported(source)? {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let metadata = source.metadata()?;
    let modified = preserve_modified.then(|| metadata.modified()).transpose()?;
    let len = metadata.len();
    clone_into_new_file(dest, |target| {
        let cluster = cluster_size(dest)?;
        if cluster == 0 || cluster > (1 << 30) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let aligned = len
            .checked_next_multiple_of(cluster)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let limit = (1 << 30) / cluster * cluster;
        if metadata.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
            mark_sparse(target)?;
        }
        target.set_len(len)?;
        let mut returned = 0;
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
        modified.map_or(Ok(()), |time| target.set_modified(time))
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn native_clone(_source: &File, _dest: &Path, _preserve_modified: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_ioctl_unlinks_only_a_new_destination() {
        let root = tempfile::tempdir().unwrap();
        let target = dunce::canonicalize(root.path()).unwrap().join("target");
        let source = File::open("/dev/null").unwrap();
        assert!(native_clone(&source, &target, false).is_err());
        assert!(!target.exists());
        fs::write(&target, "existing").unwrap();
        let error = native_clone(&source, &target, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).unwrap(), b"existing");
    }

    #[cfg(unix)]
    #[test]
    fn a_seed_only_copies_links_that_stay_inside_it_and_outside_metadata() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("seed");
        let dest = root.path().join("dest");
        for path in [
            "seed/nested",
            "seed/visible",
            "seed/.git",
            "seed/.meta-harness",
            "external",
            "dest",
        ] {
            fs::create_dir_all(root.path().join(path)).unwrap();
        }
        for (target, link) in [
            ("../visible", "nested/good"),
            ("../../external", "nested/external"),
            ("../../seed/visible", "nested/leaves-and-reenters"),
            (".git", "git-link"),
            (".meta-harness", "meta-link"),
        ] {
            std::os::unix::fs::symlink(target, source.join(link)).unwrap();
        }
        assert!(matches!(
            try_cow_clone_tree(&source, &dest, &[]),
            CowCloneResult::Cloned
        ));
        assert_eq!(
            fs::read_link(dest.join("nested/good")).unwrap(),
            Path::new("../visible")
        );
        for path in [
            "nested/external",
            "nested/leaves-and-reenters",
            "git-link",
            "meta-link",
            ".git",
            ".meta-harness",
        ] {
            assert!(fs::symlink_metadata(dest.join(path)).is_err(), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn sparse_clone_keeps_holes_and_exact_partial_cluster_length() {
        use std::{
            io::{Seek, SeekFrom, Write},
            os::windows::fs::MetadataExt,
        };
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE;
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let source_path = root.join("source");
        let mut source = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&source_path)
            .unwrap();
        if !block_clone_supported(&source).unwrap() {
            return;
        }
        mark_sparse(&source).unwrap();
        let cluster = cluster_size(&source_path).unwrap();
        source.write_all(b"start").unwrap();
        source.seek(SeekFrom::Start(cluster * 3)).unwrap();
        source.write_all(b"end").unwrap();
        let target = root.join("new_parent").join("target");
        native_clone(&source, &target, false).unwrap();
        let info = fs::metadata(&target).unwrap();
        assert_ne!(info.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE, 0);
        assert_eq!(info.len(), cluster * 3 + 3);
        assert_eq!(fs::read(&target).unwrap(), fs::read(source_path).unwrap());
    }

    #[test]
    fn clone_uses_shared_extents_when_supported_and_preserves_source_writes() {
        let root = tempfile::tempdir().unwrap();
        let directory = dunce::canonicalize(root.path()).unwrap();
        let source = directory.join("src");
        let target = directory.join("dst");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let fixture = vec![42; 128 * 1024 + 17];
        let input = source.join("file");
        fs::write(&input, &fixture).unwrap();
        let timestamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        scoped_file::open_write(&input)
            .unwrap()
            .set_modified(timestamp)
            .unwrap();
        match try_cow_clone_tree(&source, &target, &[]) {
            CowCloneResult::Cloned => {
                assert_eq!(
                    fs::metadata(target.join("file"))
                        .unwrap()
                        .modified()
                        .unwrap(),
                    timestamp
                );
                assert_eq!(fs::read(target.join("file")).unwrap(), fixture);
                fs::write(target.join("file"), "changed").unwrap();
                assert_eq!(fs::read(source.join("file")).unwrap(), fixture);
            }
            CowCloneResult::Unsupported => {
                assert_eq!(fs::read(source.join("file")).unwrap(), fixture);
                assert!(!target.join("file").exists());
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
