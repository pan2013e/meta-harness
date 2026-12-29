use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex, OnceLock, PoisonError},
};

use mh_vfs::{EntryKind, LocalGitSource, MountedWorkspace, RelPath, VirtualWorkspace};
use tokio::sync::Mutex;

use crate::{
    AcpError,
    worktree::{git_change, git_value},
};
pub use mh_vfs::probe_vfs_driver;

pub fn blob_cache_in_use(root: &Path) -> Result<bool, AcpError> {
    mh_vfs::BlobCache::is_pinned(root).map_err(vfs_error)
}

pub fn clear_blob_cache(root: &Path) -> Result<bool, AcpError> {
    mh_vfs::BlobCache::clear_unpinned(root).map_err(vfs_error)
}

#[derive(Debug, Clone)]
pub struct VfsWorktreeOptions {
    pub data_dir: PathBuf,
    pub self_exe: PathBuf,
    pub monitor_url: String,
    pub secret: String,
    pub seed_dirs: Vec<String>,
}

struct Registration {
    monitor: Option<MonitorAuth>,
    workspace: Arc<VirtualWorkspace>,
    mount: Mutex<Option<MountedWorkspace>>,
}

struct MonitorAuth {
    id: String,
    token: String,
    hook: String,
}

type Mounts = HashMap<PathBuf, Arc<Registration>>;
static MOUNTS: OnceLock<SyncMutex<Mounts>> = OnceLock::new();
type CheckoutLocks = HashMap<PathBuf, std::sync::Weak<Mutex<()>>>;
static CHECKOUT_LOCKS: OnceLock<SyncMutex<CheckoutLocks>> = OnceLock::new();

pub(crate) async fn lock_checkout(
    path: &Path,
) -> Result<tokio::sync::OwnedMutexGuard<()>, AcpError> {
    let parent = path
        .parent()
        .ok_or_else(|| AcpError::Git("Missing checkout parent.".into()))?;
    let parent = parent.to_owned();
    let name = path
        .file_name()
        .ok_or_else(|| AcpError::Git("Missing checkout name.".into()))?
        .to_owned();
    let key = tokio::task::spawn_blocking(move || {
        mh_core::normalize_for_create(&parent).map(|parent| parent.join(name))
    })
    .await
    .map_err(io::Error::other)??;
    let lock = {
        let mut locks = CHECKOUT_LOCKS
            .get_or_init(SyncMutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() != 0);
        let entry = locks.entry(key).or_default();
        if let Some(lock) = entry.upgrade() {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            *entry = Arc::downgrade(&lock);
            lock
        }
    };
    Ok(lock.lock_owned().await)
}

pub(crate) async fn mount_for_recovery(
    repo: &Path,
    verified: &crate::worktree::VerifiedCheckout,
    data_dir: &Path,
) -> Result<(), AcpError> {
    let path = verified.checkout();
    let _lock = lock_checkout(path).await?;
    if workspace(path).is_some() {
        return Ok(());
    }
    ensure_native_mount_idle(path)?;
    let marker =
        marker(path).ok_or_else(|| AcpError::Git("Missing virtual recovery marker.".into()))?;
    let upper = marker
        .parent()
        .ok_or_else(|| AcpError::Git("Missing virtual recovery backing.".into()))?;
    let source = Arc::new(LocalGitSource::new(repo).map_err(vfs_error)?);
    let view = Arc::new(
        VirtualWorkspace::open(source, verified.head(), data_dir, upper)
            .await
            .map_err(vfs_error)?,
    );
    let pointer = path.join(".git");
    let contents = tokio::task::spawn_blocking(move || -> io::Result<Vec<u8>> {
        use std::io::Read;
        let mut contents = Vec::new();
        mh_core::scoped_file::open_read(&pointer)?
            .take(16_385)
            .read_to_end(&mut contents)?;
        if contents.len() > 16_384 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(contents)
    })
    .await
    .map_err(io::Error::other)??;
    let git = RelPath::try_from(".git".to_owned()).map_err(vfs_error)?;
    view.replace_file(&git, &contents)
        .await
        .map_err(vfs_error)?;
    let mounted = MountedWorkspace::mount_git_worktree(Arc::clone(&view), path)
        .await
        .map_err(vfs_error)?;
    map().lock().unwrap_or_else(PoisonError::into_inner).insert(
        path.to_owned(),
        Arc::new(Registration {
            monitor: None,
            workspace: view,
            mount: Mutex::new(Some(mounted)),
        }),
    );
    Ok(())
}

fn map() -> &'static SyncMutex<Mounts> {
    MOUNTS.get_or_init(SyncMutex::default)
}

pub(crate) fn registration_key(path: &Path) -> Option<PathBuf> {
    // Canonicalize the parent so WinFsp's mount-point reparse entry is kept as
    // the checkout name, just as it was before starting the driver.
    Some(
        dunce::canonicalize(path.parent()?)
            .ok()?
            .join(path.file_name()?),
    )
}

fn registration(path: &Path) -> Option<Arc<Registration>> {
    let path = registration_key(path)?;
    map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&path)
        .cloned()
}

pub fn monitor_hook(path: &Path) -> Option<(String, String)> {
    let mount = registration(path)?;
    let monitor = mount.monitor.as_ref()?;
    Some((monitor.hook.clone(), monitor.token.clone()))
}

pub fn workspace(path: &Path) -> Option<Arc<VirtualWorkspace>> {
    registration(path).map(|mount| Arc::clone(&mount.workspace))
}

pub(crate) fn registered_relative(
    root: &Path,
    target: &Path,
) -> io::Result<Option<(Arc<VirtualWorkspace>, RelPath)>> {
    let Some(workspace) = workspace(root) else {
        return Ok(None);
    };
    let relative = target
        .strip_prefix(root)
        .ok()
        .or_else(|| registration_key(root).and_then(|root| target.strip_prefix(root).ok()))
        .or_else(|| {
            dunce::canonicalize(root)
                .ok()
                .and_then(|root| target.strip_prefix(root).ok())
        });
    let Some(relative) = relative else {
        return Ok(None);
    };
    let mut pieces = Vec::new();
    for part in relative.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if pieces.pop().is_none() {
                    return Ok(None);
                }
            }
            std::path::Component::Normal(name) => {
                let name = name.to_str().ok_or(io::ErrorKind::InvalidInput)?;
                #[cfg(windows)]
                if name.ends_with(['.', ' ']) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                pieces.push(name);
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    let path = RelPath::try_from(pieces.join("/")).map_err(workspace_io)?;
    Ok(Some((workspace, path)))
}

/// Resolve the lexical path inside a mount before checking a narrower scope,
/// such as the directory covered by a preview grant.
pub fn normalized_path_in_registered_checkout(
    root: &Path,
    target: &Path,
) -> io::Result<Option<PathBuf>> {
    Ok(registered_relative(root, target)?.map(|(_, relative)| root.join(relative.as_path())))
}

/// Open an already-authorized file directly in a registered mount's backing
/// workspace. The VFS lookup never follows a substituted symlink.
pub async fn open_file_in_registered_checkout(
    root: &Path,
    target: &Path,
) -> io::Result<Option<std::fs::File>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    if let Some((workspace, path)) = registered_relative(root, target)? {
        workspace
            .open_regular_file(&path)
            .await
            .map(Some)
            .map_err(workspace_io)
    } else {
        Ok(None)
    }
}

/// Resolve a directory through the mount's own lookup, which cannot traverse links.
pub fn directory_in_registered_checkout(root: &Path, target: &Path) -> io::Result<Option<PathBuf>> {
    let Some((workspace, path)) = registered_relative(root, target)? else {
        return Ok(None);
    };
    match workspace.lookup(&path) {
        Ok(entry) if entry.kind == EntryKind::Directory => Ok(Some(root.join(path.as_path()))),
        Ok(_) => Ok(None),
        Err(mh_vfs::VfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(workspace_io(error)),
    }
}

pub(crate) async fn write_file_in_registered_checkout(
    workspace: &VirtualWorkspace,
    path: &RelPath,
    bytes: &[u8],
) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut ancestor = path.parent();
    while let Some(parent) = ancestor {
        match workspace.lookup(&parent) {
            Ok(entry) if entry.kind == EntryKind::Directory => break,
            Err(mh_vfs::VfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                ancestor = parent.parent();
                missing.push(parent);
            }
            Err(error) => return Err(workspace_io(error)),
            Ok(_) => return Err(io::ErrorKind::NotADirectory.into()),
        }
    }
    for parent in missing.iter().rev() {
        match workspace
            .create(parent, EntryKind::Directory, 0o755, &[])
            .await
        {
            Ok(_) => {}
            Err(mh_vfs::VfsError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(workspace_io(error)),
        }
    }
    workspace
        .replace_file(path, bytes)
        .await
        .map_err(workspace_io)
}

/// Move within a checkout without replacing an intervening save. Call only from
/// a Tokio blocking worker. FUSE-T may not expose exclusive rename to macOS,
/// so have the overlay check the destination and rename under one mutation lock.
pub(crate) fn move_new_blocking(root: &Path, from: &str, to: &str) -> io::Result<()> {
    let Some(workspace) = workspace(root) else {
        return mh_core::scoped_file::move_new(&root.join(from), &root.join(to));
    };
    let from = RelPath::try_from(from.to_owned()).map_err(workspace_io)?;
    let to = RelPath::try_from(to.to_owned()).map_err(workspace_io)?;
    tokio::runtime::Handle::current()
        .block_on(workspace.rename(&from, &to, false))
        .map_err(workspace_io)
}

pub(crate) fn workspace_io(error: mh_vfs::VfsError) -> io::Error {
    match error {
        mh_vfs::VfsError::Io(error) => error,
        mh_vfs::VfsError::InvalidPath(_) => io::Error::new(io::ErrorKind::InvalidInput, error),
        error => io::Error::other(error),
    }
}

pub(crate) fn marker(path: &Path) -> Option<PathBuf> {
    Some(
        path.parent()?
            .join(".vfs-upper")
            .join(path.file_name()?)
            .join("mounted-worktree"),
    )
}

pub fn has_virtual_backing(path: &Path) -> bool {
    marker(path).is_some_and(|marker| marker.is_file())
}

pub(crate) fn has_dirty_backing(path: &Path) -> Result<bool, AcpError> {
    let upper = marker(path)
        .and_then(|marker| marker.parent().map(Path::to_owned))
        .ok_or_else(|| AcpError::Git("Missing virtual backing directory.".into()))?;
    if dunce::canonicalize(&upper)? != upper {
        return Err(AcpError::Git(
            "The virtual backing directory changed on disk.".into(),
        ));
    }
    let state = mh_vfs::upper::SparseUpperDir::open(&upper).map_err(vfs_error)?;
    Ok(!state.dirty_paths().is_empty())
}

pub(crate) fn any_mounted_under(path: &Path) -> bool {
    let Ok(path) = dunce::canonicalize(path) else {
        return false;
    };
    map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .any(|entry| entry.starts_with(&path))
}

pub(crate) async fn advance_current(path: &Path, revision: &str) -> Result<(), AcpError> {
    if let Some(workspace) = workspace(path) {
        advance_workspace(path, &workspace, revision, &workspace.dirty_paths()).await?;
    }
    Ok(())
}

pub(crate) async fn advance_workspace(
    path: &Path,
    workspace: &VirtualWorkspace,
    revision: &str,
    committed: &[RelPath],
) -> Result<(), AcpError> {
    #[cfg(windows)]
    let filemode = crate::ssh_worktrees::lookup(path).is_some()
        || git_value(
            path,
            &[
                "config",
                "--type=bool",
                "--default=true",
                "--get",
                "core.filemode",
            ],
        )
        .await?
            != "false";
    #[cfg(not(windows))]
    let filemode = {
        let _ = path;
        true
    };
    workspace
        .advance_with_filemode(revision, committed, filemode)
        .await
        .map_err(vfs_error)
}

pub(crate) fn forget_backing(path: &Path) -> Result<(), AcpError> {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Some(marker) = marker(&dunce::canonicalize(parent)?.join(name))
    {
        match mh_core::scoped_file::remove_file(&marker) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(crate) async fn discard_new_backing(path: &Path) -> Result<(), AcpError> {
    let parent = path
        .parent()
        .ok_or_else(|| AcpError::Git("Missing virtual checkout parent.".into()))?;
    let canonical_parent = dunce::canonicalize(parent)?;
    let root = canonical_parent.join(".vfs-upper");
    let name = path
        .file_name()
        .ok_or_else(|| AcpError::Git("Missing virtual checkout name.".into()))?;
    let upper = root.join(name);
    match tokio::fs::symlink_metadata(&upper).await {
        Ok(info)
            if info.is_dir() && !info.is_symlink() && dunce::canonicalize(&upper)? == upper =>
        {
            tokio::fs::remove_dir_all(&upper).await?;
        }
        Ok(_) => {
            return Err(AcpError::Git(
                "The virtual backing directory changed on disk.".into(),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    match tokio::fs::remove_dir(&root).await {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

pub fn monitor_query(mount_id: &str, token: &str, since: &str) -> Option<Vec<u8>> {
    let mount = map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .find(|entry| {
            entry
                .monitor
                .as_ref()
                .is_some_and(|monitor| monitor.id == mount_id)
        })
        .cloned()?;
    let monitor = mount.monitor.as_ref()?;
    if token.len() != monitor.token.len() {
        return None;
    }
    // HMAC verification gives a constant-time comparison without exposing the
    // per-mount capability in diagnostics.
    let comparison = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, monitor.token.as_bytes());
    let signed = ring::hmac::sign(&comparison, b"meta-harness/fsmonitor");
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes());
    ring::hmac::verify(&key, b"meta-harness/fsmonitor", signed.as_ref()).ok()?;
    Some(mount.workspace.fsmonitor_v2(since))
}

pub async fn unmount(path: &Path) -> Result<bool, AcpError> {
    let Some(registration) = registration(path) else {
        ensure_native_mount_idle(path)?;
        return Ok(false);
    };
    let canonical = registration_key(path)
        .ok_or_else(|| AcpError::Git("Could not resolve virtual checkout location.".into()))?;
    let mut owned = registration.mount.lock().await;
    if let Some(mounted) = owned.take() {
        mounted.unmount().await.map_err(vfs_error)?;
        map()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&canonical);
        Ok(true)
    } else if self::registration(path).is_some() {
        Err(AcpError::Git("The previous unmount did not finish. Restart Meta-Harness before removing this checkout.".into()))
    } else {
        Ok(false)
    }
}

pub(crate) fn ensure_native_mount_idle(path: &Path) -> Result<(), AcpError> {
    if mh_vfs::mount::native_mount_in_progress_under(path) {
        return Err(AcpError::Git(
            "WinFsp is still restoring the checkout. Try again after it finishes.".into(),
        ));
    }
    Ok(())
}

pub async fn unmount_all() {
    let paths = map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for path in paths {
        if let Err(error) = unmount(&path).await {
            tracing::warn!(%error, "Could not unmount virtual worktree");
        }
    }
}

pub(crate) async fn mount_existing(
    repo: &Path,
    path: &Path,
    branch: &str,
    options: &VfsWorktreeOptions,
    initialize_index: bool,
) -> Result<(), AcpError> {
    let _lock = lock_checkout(path).await?;
    if workspace(path).is_some() {
        return Ok(());
    }
    let path = dunce::canonicalize(path)?;
    let session = path
        .parent()
        .ok_or_else(|| AcpError::Git("Virtual worktree has no session directory.".into()))?;
    let name = path
        .file_name()
        .ok_or_else(|| AcpError::Git("Virtual worktree has no checkout name.".into()))?;
    let upper = session.join(".vfs-upper").join(name);
    let source = Arc::new(LocalGitSource::new(repo).map_err(vfs_error)?);
    let revision = if initialize_index {
        git_value(repo, &["rev-parse", "--verify", branch]).await?
    } else {
        crate::worktree::verify_managed_checkout(repo, &path)
            .await?
            .head()
            .to_owned()
    };
    let seeds = (!options.seed_dirs.is_empty()).then_some((repo, options.seed_dirs.as_slice()));
    let workspace = Arc::new(
        VirtualWorkspace::open_with_seeds(source, &revision, &options.data_dir, &upper, seeds)
            .await
            .map_err(vfs_error)?,
    );
    let mut pointer = Vec::new();
    use std::io::Read;
    mh_core::scoped_file::open_read(&path.join(".git"))?
        .take(16_384)
        .read_to_end(&mut pointer)?;
    let git = RelPath::try_from(".git".to_owned()).map_err(vfs_error)?;
    if workspace.lookup(&git).is_ok() {
        workspace
            .setattr(&git, None, Some(0))
            .await
            .map_err(vfs_error)?;
        workspace
            .write(&git, 0, &pointer)
            .await
            .map_err(vfs_error)?;
    } else {
        workspace
            .create(&git, EntryKind::File, 0o644, &pointer)
            .await
            .map_err(vfs_error)?;
    }
    let marker =
        marker(&path).ok_or_else(|| AcpError::Git("Missing virtual backing directory.".into()))?;
    // The overlay is recoverable before starting the driver. A delayed
    // rollback can restore the backing pointer after the caller has timed out.
    mh_core::scoped_file::replace(&marker, b"meta-harness-vfs-v1")?;
    let mounted = MountedWorkspace::mount_git_worktree(Arc::clone(&workspace), &path)
        .await
        .map_err(vfs_error)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, options.secret.as_bytes());
    let token = hex::encode(ring::hmac::sign(&key, id.as_bytes()).as_ref());
    let command = dunce::simplified(&options.self_exe)
        .to_string_lossy()
        .replace('\\', "/");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let hook = format!(
        "{} vfs-fsmonitor --url {} --mount {}",
        quote(&command),
        quote(&options.monitor_url),
        id
    );
    let registration = Arc::new(Registration {
        monitor: Some(MonitorAuth {
            id,
            token,
            hook: hook.clone(),
        }),
        workspace,
        mount: Mutex::new(Some(mounted)),
    });
    map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(path.clone(), registration);
    let configured = async {
        // Worktree-local configuration leaves the user's primary checkout and
        // any native worktree's fsmonitor setting independent.
        git_change(repo, &["config", "extensions.worktreeConfig", "true"]).await?;
        // Git classifies FUSE as remote on Linux and applies that check even
        // to hooks. This checkout's hook reads our authenticated loopback journal.
        git_change(
            &path,
            &["config", "--worktree", "fsmonitor.allowRemote", "true"],
        )
        .await?;
        git_change(&path, &["config", "--worktree", "core.fsmonitor", &hook]).await?;
        if initialize_index {
            git_change(&path, &["reset", "--quiet", "HEAD"]).await?;
        }
        Ok::<_, AcpError>(())
    }
    .await;
    if configured.is_err() {
        unmount(&path).await?;
    }
    configured
}

pub(crate) async fn mount_ssh(
    path: &Path,
    workspace: Arc<VirtualWorkspace>,
) -> Result<(), AcpError> {
    let _lock = lock_checkout(path).await?;
    let path = dunce::canonicalize(path)?;
    let mounted = MountedWorkspace::mount(Arc::clone(&workspace), &path)
        .await
        .map_err(vfs_error)?;
    let registration = Arc::new(Registration {
        monitor: None,
        workspace,
        mount: Mutex::new(Some(mounted)),
    });
    map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(path, registration);
    Ok(())
}

pub(crate) fn vfs_error(error: mh_vfs::VfsError) -> AcpError {
    AcpError::Io(io::Error::other(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_vfs::{BlobId, RamTreeManifest, TreeSource, VfsError};

    struct Fixture;

    #[async_trait::async_trait]
    impl TreeSource for Fixture {
        async fn head_revision(&self) -> Result<String, VfsError> {
            Ok("fixture".into())
        }

        async fn load_manifest(&self, _: &str) -> Result<RamTreeManifest, VfsError> {
            RamTreeManifest::new([])
        }

        async fn fetch_blob(&self, _: &BlobId) -> Result<Vec<u8>, VfsError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn registered_file_access_creates_parents_and_rejects_links() {
        use std::io::Read;

        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let checkout = root.join("checkout");
        let backing = Arc::new(
            VirtualWorkspace::open(
                Arc::new(Fixture),
                "fixture",
                &root.join("data"),
                &root.join("upper"),
            )
            .await
            .unwrap(),
        );
        map().lock().unwrap().insert(
            checkout.clone(),
            Arc::new(Registration {
                monitor: None,
                workspace: Arc::clone(&backing),
                mount: Mutex::new(None),
            }),
        );
        let resolved = registered_relative(&checkout, &checkout.join("nested/note"))
            .unwrap()
            .unwrap();
        assert_eq!(resolved.1.as_str(), "nested/note");
        write_file_in_registered_checkout(&resolved.0, &resolved.1, b"long content")
            .await
            .unwrap();
        backing
            .setattr(&resolved.1, Some(0o700), None)
            .await
            .unwrap();
        let mut before = backing.open_regular_file(&resolved.1).await.unwrap();
        write_file_in_registered_checkout(&resolved.0, &resolved.1, b"new")
            .await
            .unwrap();
        let mut previous = String::new();
        before.read_to_string(&mut previous).unwrap();
        assert_eq!(previous, "long content");
        assert_eq!(backing.read(&resolved.1, 0, 100).await.unwrap(), b"new");
        assert_eq!(backing.lookup(&resolved.1).unwrap().mode, 0o700);
        assert!(
            registered_relative(&checkout, &checkout.join("../outside"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            registered_relative(&checkout, &checkout.join("./nested/../nested/./note"))
                .unwrap()
                .unwrap()
                .1,
            resolved.1
        );
        assert_eq!(
            normalized_path_in_registered_checkout(
                &checkout,
                &checkout.join("./nested/../nested/note")
            )
            .unwrap()
            .unwrap(),
            checkout.join("nested/note")
        );
        assert!(
            registered_relative(&checkout, &root.join("sibling/note"))
                .unwrap()
                .is_none()
        );

        let link = RelPath::try_from("link".to_owned()).unwrap();
        backing
            .create(&link, EntryKind::Symlink, 0o777, b"nested")
            .await
            .unwrap();
        assert!(backing.open_regular_file(&link).await.is_err());
        assert!(
            write_file_in_registered_checkout(&backing, &link, b"replaced")
                .await
                .is_err()
        );
        assert!(
            write_file_in_registered_checkout(&backing, &link.join("note").unwrap(), b"replaced")
                .await
                .is_err()
        );
        assert_eq!(backing.readlink(&link).await.unwrap(), b"nested");

        // Exercise the registered checkout without relying on a host mount driver.
        let root = checkout.clone();
        tokio::task::spawn_blocking(move || {
            move_new_blocking(&root, "nested/note", "nested/held").unwrap();
            let error = move_new_blocking(&root, "nested/held", "link").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            move_new_blocking(&root, "nested/held", "nested/note").unwrap();
        })
        .await
        .unwrap();
        assert_eq!(backing.read(&resolved.1, 0, 100).await.unwrap(), b"new");
        assert_eq!(backing.readlink(&link).await.unwrap(), b"nested");
        map().lock().unwrap().remove(&checkout);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn virtual_replacement_is_visible_through_an_existing_winfsp_mount() {
        if !probe_vfs_driver().available_for_test().unwrap() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let backing = Arc::new(
            VirtualWorkspace::open(
                Arc::new(Fixture),
                "fixture",
                &root.join("data"),
                &root.join("upper"),
            )
            .await
            .unwrap(),
        );
        let path = RelPath::try_from("tracked.txt".to_owned()).unwrap();
        backing
            .replace_file(&path, b"initial contents")
            .await
            .unwrap();
        mount_ssh(&checkout, Arc::clone(&backing)).await.unwrap();
        let target = checkout.join("tracked.txt");
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"initial contents");
        let (workspace, path) = registered_relative(&checkout, &target).unwrap().unwrap();
        write_file_in_registered_checkout(&workspace, &path, b"new")
            .await
            .unwrap();
        let actual = tokio::fs::read(&target).await.unwrap();
        unmount(&checkout).await.unwrap();
        assert_eq!(actual, b"new");
    }

    #[tokio::test]
    async fn an_ssh_registration_has_no_monitor_capability() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("ssh-checkout");
        let workspace = VirtualWorkspace::open(
            Arc::new(Fixture),
            "fixture",
            &root.join("data"),
            &root.join("upper"),
        )
        .await
        .unwrap();
        map().lock().unwrap().insert(
            path.clone(),
            Arc::new(Registration {
                monitor: None,
                workspace: Arc::new(workspace),
                mount: Mutex::new(None),
            }),
        );
        assert!(monitor_hook(&path).is_none());
        assert!(monitor_query("", "", "").is_none());
        map().lock().unwrap().remove(&path);
    }
}
