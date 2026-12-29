//! File access for a verified checkout. WinFsp exposes a directory reparse
//! point, which cannot be traversed by the no-follow native file helpers.
use std::{fs::File, io, path::PathBuf, sync::Arc};

use mh_core::scoped_file;
use mh_vfs::{EntryKind, RelPath, VirtualWorkspace};
use tokio::runtime::Handle;

use crate::virtual_worktrees::{self, workspace_io};

pub(super) enum Kind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Clone)]
pub(super) struct Checkout {
    pub path: PathBuf,
    pub view: Option<Arc<VirtualWorkspace>>,
}

pub(super) fn relative(name: &str) -> io::Result<RelPath> {
    RelPath::try_from(name.to_owned()).map_err(workspace_io)
}

// The synchronous methods run on Tokio blocking workers.
impl Checkout {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        // verify_managed_checkout already canonicalized the parent and
        // verified the Git pointer against this registered workspace.
        if cfg!(windows)
            && let Some(view) = virtual_worktrees::workspace(&path)
        {
            return Ok(Self {
                path,
                view: Some(view),
            });
        }
        Ok(Self {
            path: dunce::canonicalize(path)?,
            view: None,
        })
    }

    pub fn kind(&self, name: &str) -> io::Result<Kind> {
        if let Some(view) = &self.view {
            return view
                .lookup(&relative(name)?)
                .map(|meta| match meta.kind {
                    EntryKind::File => Kind::File,
                    EntryKind::Directory => Kind::Directory,
                    EntryKind::Symlink => Kind::Symlink,
                })
                .map_err(workspace_io);
        }
        let meta = scoped_file::symlink_metadata(&self.path.join(name))?;
        if meta.is_dir() {
            Ok(Kind::Directory)
        } else if meta.is_symlink() {
            Ok(Kind::Symlink)
        } else if meta.is_file() {
            Ok(Kind::File)
        } else {
            Ok(Kind::Other)
        }
    }

    pub fn read_link(&self, name: &str) -> io::Result<Vec<u8>> {
        if let Some(view) = &self.view {
            return Handle::current()
                .block_on(view.readlink(&relative(name)?))
                .map_err(workspace_io);
        }
        Ok(scoped_file::read_link(&self.path.join(name))?
            .into_os_string()
            .into_encoded_bytes())
    }

    pub fn open_read(&self, name: &str) -> io::Result<File> {
        if let Some(view) = &self.view {
            return Handle::current()
                .block_on(view.open_regular_file(&relative(name)?))
                .map_err(workspace_io);
        }
        scoped_file::open_read(&self.path.join(name))
    }

    pub fn create_dir(&self, name: &str) -> io::Result<()> {
        if let Some(view) = &self.view {
            return Handle::current()
                .block_on(view.create(&relative(name)?, EntryKind::Directory, 0o755, &[]))
                .map(|_| ())
                .map_err(workspace_io);
        }
        scoped_file::create_dir(&self.path.join(name))
    }

    pub fn remove(&self, name: &str, directory: bool) -> io::Result<()> {
        if let Some(view) = &self.view {
            return Handle::current()
                .block_on(view.remove(&relative(name)?, directory))
                .map_err(workspace_io);
        }
        if directory {
            scoped_file::remove_empty_dir(&self.path.join(name))
        } else {
            scoped_file::remove_file(&self.path.join(name))
        }
    }
}
