use std::{
    fs, io,
    path::{Path, PathBuf},
};

use mh_vfs::{Entry, EntryKind, RelPath, VfsError, VirtualWorkspace};

use crate::{AcpError, virtual_worktrees::vfs_error};

use super::{missing, same_file_bytes};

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

impl FileSnapshot {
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
                let mut saved = fs::File::create_new(&backup)?;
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
                let saved = fs::File::open(saved)?;
                let size = current.size;
                Ok(
                    tokio::task::spawn_blocking(move || same_file_bytes(file, saved, size))
                        .await
                        .map_err(io::Error::other)??,
                )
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
        if !same_kind || self.meta.kind == EntryKind::Symlink {
            remove(workspace, path).await?;
            ensure_parents(workspace, path).await?;
            let contents = match &self.contents {
                Contents::Data(saved) => tokio::fs::read(saved).await?,
                Contents::Link(target) => target.clone(),
                Contents::Directory => Vec::new(),
            };
            workspace
                .create(path, self.meta.kind, self.meta.mode, &contents)
                .await
                .map_err(vfs_error)?;
        } else {
            if let Contents::Data(saved) = &self.contents {
                let bytes = tokio::fs::read(saved).await?;
                workspace
                    .replace_file(path, &bytes)
                    .await
                    .map_err(vfs_error)?;
            }
            if current.is_some_and(|current| current.mode != self.meta.mode) {
                workspace
                    .setattr(path, Some(self.meta.mode), None)
                    .await
                    .map_err(vfs_error)?;
            }
        }
        workspace
            .set_times(path, Some(self.meta.accessed()), Some(self.meta.modified()))
            .await
            .map_err(vfs_error)?;
        Ok(())
    }
}

async fn ensure_parents(workspace: &VirtualWorkspace, path: &RelPath) -> Result<(), AcpError> {
    let mut missing = Vec::new();
    let mut parent = path.parent();
    while let Some(path) = parent {
        if metadata(workspace, &path)?.is_some() {
            break;
        }
        parent = path.parent();
        missing.push(path);
    }
    for path in missing.into_iter().rev() {
        workspace
            .create(&path, EntryKind::Directory, 0o755, &[])
            .await
            .map_err(vfs_error)?;
    }
    Ok(())
}
