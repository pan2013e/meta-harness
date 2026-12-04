use std::{
    io,
    path::{Path, PathBuf},
};

use mh_vfs::{Entry, EntryKind, RelPath, VfsError, VirtualWorkspace};

use crate::{AcpError, virtual_worktrees::vfs_error};

use super::{missing, same_file_bytes, workspace_parents};

pub(super) struct FileSnapshot {
    meta: Entry,
    contents: Contents,
}

enum Contents {
    Data(PathBuf),
    Link(Vec<u8>),
    Directory,
}

pub(super) fn relative(path: &Path) -> Result<RelPath, AcpError> {
    let name = path.to_str().ok_or_else(super::invalid_record)?;
    #[cfg(windows)]
    let name = name.replace('\\', "/");
    #[cfg(not(windows))]
    let name = name.to_owned();
    RelPath::try_from(name).map_err(vfs_error)
}

fn metadata(workspace: &VirtualWorkspace, path: &RelPath) -> Result<Option<Entry>, AcpError> {
    match workspace.lookup(path) {
        Ok(entry) => Ok(Some(entry)),
        Err(VfsError::Io(error)) if missing(&error) => Ok(None),
        Err(error) => Err(vfs_error(error)),
    }
}

pub(super) async fn remove(workspace: &VirtualWorkspace, path: &RelPath) -> Result<(), AcpError> {
    if let Some(entry) = metadata(workspace, path)? {
        workspace
            .remove(path, entry.kind == EntryKind::Directory)
            .await
            .map_err(vfs_error)?;
    }
    Ok(())
}

pub(super) async fn remove_new(
    workspace: &VirtualWorkspace,
    path: &RelPath,
) -> Result<bool, AcpError> {
    let Some(entry) = metadata(workspace, path)? else {
        return Ok(false);
    };
    match workspace
        .remove(path, entry.kind == EntryKind::Directory)
        .await
    {
        Ok(()) => Ok(true),
        Err(VfsError::Io(error)) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
        Err(error) => Err(vfs_error(error)),
    }
}

async fn remove_replacement(workspace: &VirtualWorkspace, path: &RelPath) -> Result<(), AcpError> {
    let mut pending = vec![path.clone()];
    let mut ordered = Vec::new();
    while let Some(path) = pending.pop() {
        if let Some(entry) = metadata(workspace, &path)? {
            if entry.kind == EntryKind::Directory {
                pending.extend(workspace.readdir(&path).map_err(vfs_error)?);
            }
            ordered.push((path, entry.kind));
        }
    }
    for (path, kind) in ordered.into_iter().rev() {
        workspace
            .remove(&path, kind == EntryKind::Directory)
            .await
            .map_err(vfs_error)?;
    }
    Ok(())
}

impl FileSnapshot {
    pub(super) fn recovery_entry(&self) -> serde_json::Value {
        let contents = match &self.contents {
            Contents::Data(path) => {
                serde_json::json!({"saved": path.file_name().and_then(|name| name.to_str()) })
            }
            Contents::Link(bytes) => serde_json::json!({"symlink_hex": hex::encode(bytes) }),
            Contents::Directory => serde_json::Value::Null,
        };
        serde_json::json!({ "kind": "mounted", "metadata": self.meta, "contents": contents })
    }

    pub(super) async fn capture(
        workspace: &VirtualWorkspace,
        path: &RelPath,
        backup: PathBuf,
    ) -> Result<Option<Self>, AcpError> {
        let Some(meta) = metadata(workspace, path)? else {
            return Ok(None);
        };
        let contents = match meta.kind {
            EntryKind::File => {
                let mut source = workspace.open_regular_file(path).await.map_err(vfs_error)?;
                let mut saved = mh_core::scoped_file::create_new(&backup)?;
                io::copy(&mut source, &mut saved)?;
                Contents::Data(backup)
            }
            EntryKind::Symlink => {
                Contents::Link(workspace.readlink(path).await.map_err(vfs_error)?)
            }
            EntryKind::Directory => Contents::Directory,
        };
        Ok(Some(Self { meta, contents }))
    }

    pub(super) fn validate_backup(&self) -> io::Result<()> {
        if let Contents::Data(saved) = &self.contents {
            mh_core::scoped_file::open_read(saved)?;
        }
        Ok(())
    }

    pub(super) fn is_leaf(&self) -> bool {
        !matches!(self.contents, Contents::Directory)
    }

    pub(super) async fn matches(
        expected: Option<&Self>,
        workspace: &VirtualWorkspace,
        path: &RelPath,
    ) -> Result<bool, AcpError> {
        let current = metadata(workspace, path)?;
        let (Some(expected), Some(current)) = (expected, &current) else {
            return Ok(expected.is_none() && current.is_none());
        };
        if current.kind != expected.meta.kind
            || current.mode != expected.meta.mode
            || current.size != expected.meta.size
        {
            return Ok(false);
        }
        match &expected.contents {
            Contents::Data(saved) => {
                if current.accessed() != expected.meta.accessed()
                    || current.modified() != expected.meta.modified()
                {
                    return Ok(false);
                }
                let file = workspace.open_regular_file(path).await.map_err(vfs_error)?;
                let saved = saved.clone();
                let size = current.size;
                Ok(tokio::task::spawn_blocking(move || {
                    let saved = mh_core::scoped_file::open_read(&saved)?;
                    if saved.metadata()?.len() != size {
                        return Ok(false);
                    }
                    same_file_bytes(file, saved, size)
                })
                .await
                .map_err(io::Error::other)??)
            }
            Contents::Link(expected) => {
                Ok(workspace.readlink(path).await.map_err(vfs_error)? == *expected)
            }
            Contents::Directory => Ok(true),
        }
    }

    pub(super) async fn restore(
        &self,
        workspace: &VirtualWorkspace,
        path: &RelPath,
    ) -> Result<(), AcpError> {
        let current = metadata(workspace, path)?;
        let same_kind = current
            .as_ref()
            .is_some_and(|current| current.kind == self.meta.kind);
        let source = if let Contents::Data(saved) = &self.contents {
            let saved = saved.clone();
            Some(
                tokio::task::spawn_blocking(move || mh_core::scoped_file::open_read(&saved))
                    .await
                    .map_err(io::Error::other)??,
            )
        } else {
            None
        };
        ensure_parents(workspace, path).await?;
        if !same_kind || self.meta.kind == EntryKind::Symlink {
            remove_replacement(workspace, path).await?;
        }
        match (&self.contents, source) {
            (Contents::Data(_), Some(source)) => {
                workspace
                    .replace_file_from(path, source)
                    .await
                    .map_err(vfs_error)?;
            }
            (Contents::Data(_), None) => {
                return Err(io::Error::from(io::ErrorKind::InvalidData).into());
            }
            (Contents::Link(target), _) => {
                workspace
                    .create(path, self.meta.kind, self.meta.mode, target)
                    .await
                    .map_err(vfs_error)?;
            }
            (Contents::Directory, _) if !same_kind => {
                workspace
                    .create(path, self.meta.kind, self.meta.mode, &[])
                    .await
                    .map_err(vfs_error)?;
            }
            _ => {}
        }
        if workspace.lookup(path).map_err(vfs_error)?.mode != self.meta.mode {
            workspace
                .setattr(path, Some(self.meta.mode), None)
                .await
                .map_err(vfs_error)?;
        }
        workspace
            .set_times(path, Some(self.meta.accessed()), Some(self.meta.modified()))
            .await
            .map_err(vfs_error)?;
        Ok(())
    }
}

async fn ensure_parents(workspace: &VirtualWorkspace, path: &RelPath) -> Result<(), AcpError> {
    for parent in workspace_parents(path.as_path()) {
        let parent = relative(parent)?;
        if let Some(entry) = metadata(workspace, &parent)? {
            if entry.kind == EntryKind::Directory {
                continue;
            }
            remove(workspace, &parent).await?;
        }
        workspace
            .create(&parent, EntryKind::Directory, 0o755, &[])
            .await
            .map_err(vfs_error)?;
    }
    Ok(())
}

pub(super) async fn prepare_git_restore(
    workspace: &VirtualWorkspace,
    path: &RelPath,
    directory: bool,
) -> Result<(), AcpError> {
    ensure_parents(workspace, path).await?;
    if let Some(entry) = metadata(workspace, path)?
        && (entry.kind == EntryKind::Directory) != directory
    {
        remove_replacement(workspace, path).await?;
    }
    Ok(())
}
