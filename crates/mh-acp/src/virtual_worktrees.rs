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
    id: String,
    token: String,
    hook: Option<String>,
    workspace: Arc<VirtualWorkspace>,
    mount: Mutex<Option<MountedWorkspace>>,
}

type Mounts = HashMap<PathBuf, Arc<Registration>>;
static MOUNTS: OnceLock<SyncMutex<Mounts>> = OnceLock::new();

fn map() -> &'static SyncMutex<Mounts> {
    MOUNTS.get_or_init(SyncMutex::default)
}

fn registration(path: &Path) -> Option<Arc<Registration>> {
    let path = dunce::canonicalize(path).ok()?;
    map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&path)
        .cloned()
}

pub fn monitor_hook(path: &Path) -> Option<(String, String)> {
    registration(path).and_then(|mount| Some((mount.hook.clone()?, mount.token.clone())))
}

pub fn workspace(path: &Path) -> Option<Arc<VirtualWorkspace>> {
    registration(path).map(|mount| Arc::clone(&mount.workspace))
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
        workspace
            .advance(revision, &workspace.dirty_paths())
            .await
            .map_err(vfs_error)?;
    }
    Ok(())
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

pub fn monitor_query(mount_id: &str, token: &str, since: &str) -> Option<Vec<u8>> {
    let mount = map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .find(|entry| entry.id == mount_id)
        .cloned()?;
    if token.len() != mount.token.len() {
        return None;
    }
    // HMAC verification gives a constant-time comparison without exposing the
    // per-mount capability in diagnostics.
    let comparison = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, mount.token.as_bytes());
    let signed = ring::hmac::sign(&comparison, b"meta-harness/fsmonitor");
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes());
    ring::hmac::verify(&key, b"meta-harness/fsmonitor", signed.as_ref()).ok()?;
    Some(mount.workspace.fsmonitor_v2(since))
}

pub async fn unmount(path: &Path) -> Result<bool, AcpError> {
    let Some(registration) = registration(path) else {
        return Ok(false);
    };
    let canonical = dunce::canonicalize(path)?;
    let mut owned = registration.mount.lock().await;
    if let Some(mounted) = owned.take() {
        let result = mounted.unmount().await.map_err(vfs_error);
        map()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&canonical);
        result?;
        Ok(true)
    } else {
        Ok(false)
    }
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
) -> Result<(), AcpError> {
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
    let revision = git_value(repo, &["rev-parse", "--verify", branch]).await?;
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
    let mounted = MountedWorkspace::mount(Arc::clone(&workspace), &path)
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
        id,
        token,
        hook: Some(hook.clone()),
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
        git_change(&path, &["config", "--worktree", "core.fsmonitor", &hook]).await?;
        git_change(&path, &["reset", "--quiet", "HEAD"]).await?;
        let marker = marker(&path)
            .ok_or_else(|| AcpError::Git("Missing virtual backing directory.".into()))?;
        mh_core::scoped_file::replace(&marker, b"meta-harness-vfs-v1")?;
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
    let path = dunce::canonicalize(path)?;
    let mounted = MountedWorkspace::mount(Arc::clone(&workspace), &path)
        .await
        .map_err(vfs_error)?;
    let registration = Arc::new(Registration {
        id: String::new(),
        token: String::new(),
        hook: None,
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
