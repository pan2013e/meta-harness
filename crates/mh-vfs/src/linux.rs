use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use fuser::{
    BsdFileFlags, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation,
    INodeNo, LockOwner, OpenFlags, RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory,
    ReplyEmpty, ReplyEntry, ReplyOpen, ReplyWrite, Request, TimeOrNow, WriteFlags,
};

use crate::{Entry, EntryKind, RelPath, VfsError, VirtualWorkspace};

const TTL: Duration = Duration::ZERO;

pub(crate) struct LinuxFs {
    workspace: Arc<VirtualWorkspace>,
    runtime: tokio::runtime::Handle,
    names: Mutex<Inodes>,
    uid: u32,
    gid: u32,
}

struct Inodes {
    next: u64,
    by_path: BTreeMap<RelPath, INodeNo>,
    by_inode: HashMap<INodeNo, RelPath>,
}

impl LinuxFs {
    pub(crate) fn new(workspace: Arc<VirtualWorkspace>) -> Self {
        // SAFETY: These calls read identifiers for the mounting process.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        Self {
            workspace,
            runtime: tokio::runtime::Handle::current(),
            names: Mutex::new(Inodes {
                next: 2,
                by_path: BTreeMap::from([(RelPath::root(), INodeNo::ROOT)]),
                by_inode: HashMap::from([(INodeNo::ROOT, RelPath::root())]),
            }),
            uid,
            gid,
        }
    }

    fn inode(&self, path: &RelPath) -> INodeNo {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(inode) = names.by_path.get(path) {
            return *inode;
        }
        let inode = INodeNo(names.next);
        names.next += 1;
        names.by_path.insert(path.clone(), inode);
        names.by_inode.insert(inode, path.clone());
        inode
    }

    fn path(&self, inode: INodeNo) -> Result<RelPath, VfsError> {
        self.names
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_inode
            .get(&inode)
            .cloned()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn child(&self, parent: INodeNo, name: &OsStr) -> Result<RelPath, VfsError> {
        let names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        Self::child_locked(&names, parent, name)
    }

    fn child_locked(names: &Inodes, parent: INodeNo, name: &OsStr) -> Result<RelPath, VfsError> {
        let name = name
            .to_str()
            .ok_or_else(|| VfsError::InvalidPath(name.to_string_lossy().into_owned()))?;
        names
            .by_inode
            .get(&parent)
            .ok_or(io::ErrorKind::NotFound)?
            .join(name)
    }

    fn attr(&self, path: &RelPath, entry: Entry) -> FileAttr {
        FileAttr {
            ino: self.inode(path),
            size: entry.size,
            blocks: entry.size.div_ceil(512),
            atime: entry.accessed(),
            mtime: entry.modified(),
            ctime: entry.changed(),
            crtime: UNIX_EPOCH,
            kind: kind(entry.kind),
            perm: entry.mode as u16,
            nlink: if entry.kind == EntryKind::Directory {
                2
            } else {
                1
            },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn forget_paths(&self, path: &RelPath) {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        Self::forget_paths_locked(&mut names, path);
    }

    fn forget_paths_locked(names: &mut Inodes, path: &RelPath) {
        let doomed = names
            .by_path
            .iter()
            .filter(|(entry, _)| entry.is_at_or_under(path))
            .map(|(entry, inode)| (entry.clone(), *inode))
            .collect::<Vec<_>>();
        for (path, inode) in doomed {
            names.by_path.remove(&path);
            names.by_inode.remove(&inode);
        }
    }

    fn remap_paths_locked(
        names: &mut Inodes,
        from: &RelPath,
        to: &RelPath,
    ) -> Result<(), VfsError> {
        let moved = names
            .by_path
            .iter()
            .filter_map(|(path, inode)| {
                path.relative_to(from).map(|suffix| {
                    let target = if suffix.is_empty() {
                        Ok(to.clone())
                    } else {
                        to.join(suffix)
                    }?;
                    Ok::<_, VfsError>((path.clone(), *inode, target))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Self::forget_paths_locked(names, to);
        for (old, inode, target) in moved {
            names.by_path.remove(&old);
            names.by_path.insert(target.clone(), inode);
            names.by_inode.insert(inode, target);
        }
        Ok(())
    }

    fn remove_child(&self, parent: INodeNo, name: &OsStr, directory: bool) -> Result<(), VfsError> {
        let path = self.child(parent, name)?;
        self.runtime
            .block_on(self.workspace.remove(&path, directory))?;
        self.forget_paths(&path);
        Ok(())
    }
}

fn kind(kind: EntryKind) -> FileType {
    match kind {
        EntryKind::Directory => FileType::Directory,
        EntryKind::File => FileType::RegularFile,
        EntryKind::Symlink => FileType::Symlink,
    }
}

fn errno(error: VfsError) -> Errno {
    match error {
        VfsError::Io(error) => match error.kind() {
            io::ErrorKind::NotFound => Errno::ENOENT,
            io::ErrorKind::PermissionDenied => Errno::EACCES,
            io::ErrorKind::AlreadyExists => Errno::EEXIST,
            io::ErrorKind::InvalidInput => Errno::EINVAL,
            io::ErrorKind::IsADirectory => Errno::EISDIR,
            io::ErrorKind::NotADirectory => Errno::ENOTDIR,
            io::ErrorKind::DirectoryNotEmpty => Errno::ENOTEMPTY,
            _ => Errno::EIO,
        },
        VfsError::InvalidPath(_) => Errno::EINVAL,
        _ => Errno::EIO,
    }
}

fn requested_time(value: TimeOrNow, now: SystemTime) -> SystemTime {
    match value {
        TimeOrNow::SpecificTime(time) => time,
        TimeOrNow::Now => now,
    }
}

impl Filesystem for LinuxFs {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let result = self.child(parent, name).and_then(|path| {
            self.workspace
                .lookup(&path)
                .map(|meta| self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        let result = self.path(ino).and_then(|path| {
            self.workspace
                .lookup(&path)
                .map(|meta| self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn setattr(
        &self,
        _: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _: Option<SystemTime>,
        _: Option<FileHandle>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        if uid.is_some_and(|id| id != self.uid) || gid.is_some_and(|id| id != self.gid) {
            reply.error(Errno::EPERM);
            return;
        }
        let result = self.path(ino).and_then(|path| {
            let meta = if mode.is_none() && size.is_none() && atime.is_none() && mtime.is_none() {
                self.workspace.lookup(&path)?
            } else {
                let now = SystemTime::now();
                self.runtime.block_on(self.workspace.setattr_with_times(
                    &path,
                    mode,
                    size,
                    atime.map(|value| requested_time(value, now)),
                    mtime.map(|value| requested_time(value, now)),
                ))?
            };
            Ok(self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn readlink(&self, _: &Request, ino: INodeNo, reply: ReplyData) {
        match self
            .path(ino)
            .and_then(|path| self.runtime.block_on(self.workspace.readlink(&path)))
        {
            Ok(value) => reply.data(&value),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn mkdir(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        reply: ReplyEntry,
    ) {
        let result = self.child(parent, name).and_then(|path| {
            let meta = self.runtime.block_on(self.workspace.create(
                &path,
                EntryKind::Directory,
                mode & !umask,
                &[],
            ))?;
            Ok(self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn unlink(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.remove_child(parent, name, false) {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn rmdir(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.remove_child(parent, name, true) {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn symlink(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        target: &Path,
        reply: ReplyEntry,
    ) {
        let result = self.child(parent, name).and_then(|path| {
            let meta = self.runtime.block_on(self.workspace.create(
                &path,
                EntryKind::Symlink,
                0o777,
                target.as_os_str().as_bytes(),
            ))?;
            Ok(self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn rename(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        new: &OsStr,
        flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let noreplace = flags.bits() == libc::RENAME_NOREPLACE;
        if !flags.is_empty() && !noreplace {
            reply.error(Errno::EINVAL);
            return;
        }
        let result = (|| {
            let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
            let from = Self::child_locked(&names, parent, name)?;
            let target = Self::child_locked(&names, newparent, new)?;
            self.runtime
                .block_on(self.workspace.rename(&from, &target, !noreplace))?;
            if from != target {
                Self::remap_paths_locked(&mut names, &from, &target)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn read(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        match self.path(ino).and_then(|path| {
            self.runtime
                .block_on(self.workspace.read(&path, offset, size as usize))
        }) {
            Ok(bytes) => reply.data(&bytes),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn write(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        match self.path(ino).and_then(|path| {
            self.runtime
                .block_on(self.workspace.write(&path, offset, data))
        }) {
            Ok(size) => reply.written(size as u32),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let result = (|| {
            let dir = self.path(ino)?;
            let parent = dir.parent().map_or(INodeNo::ROOT, |path| self.inode(&path));
            let mut entries = vec![
                (ino, FileType::Directory, ".".to_owned()),
                (parent, FileType::Directory, "..".to_owned()),
            ];
            for child in self.workspace.readdir(&dir)? {
                if let Ok(meta) = self.workspace.lookup(&child) {
                    entries.push((self.inode(&child), kind(meta.kind), child.name().to_owned()));
                }
            }
            Ok::<_, VfsError>(entries)
        })();
        match result {
            Ok(entries) => {
                for (i, (inode, kind, name)) in
                    entries.into_iter().enumerate().skip(offset as usize)
                {
                    if reply.add(inode, (i + 1) as u64, kind, name) {
                        break;
                    }
                }
                reply.ok();
            }
            Err(error) => reply.error(errno(error)),
        }
    }

    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        match self.path(ino).and_then(|path| {
            let meta = self.workspace.lookup(&path)?;
            if meta.kind == EntryKind::File && flags.0 & libc::O_TRUNC != 0 {
                return self
                    .runtime
                    .block_on(self.workspace.setattr(&path, None, Some(0)));
            }
            Ok(meta)
        }) {
            Ok(meta) if meta.kind == EntryKind::File => {
                reply.opened(FileHandle(ino.0), FopenFlags::empty())
            }
            Ok(_) => reply.error(Errno::EISDIR),
            Err(error) => reply.error(errno(error)),
        }
    }

    fn create(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        _: i32,
        reply: ReplyCreate,
    ) {
        let result = self.child(parent, name).and_then(|path| {
            let meta = self.runtime.block_on(self.workspace.create(
                &path,
                EntryKind::File,
                mode & !umask,
                &[],
            ))?;
            Ok(self.attr(&path, meta))
        });
        match result {
            Ok(attr) => reply.created(
                &TTL,
                &attr,
                Generation(0),
                FileHandle(attr.ino.0),
                FopenFlags::empty(),
            ),
            Err(error) => reply.error(errno(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_subtree_keeps_moved_inodes_and_forgets_replaced_target() {
        let rel = |name: &str| RelPath::try_from(name.to_owned()).unwrap();
        let by_path = BTreeMap::from([
            (RelPath::root(), INodeNo::ROOT),
            (rel("source"), INodeNo(2)),
            (rel("source/child"), INodeNo(3)),
            (rel("target"), INodeNo(4)),
            (rel("target/stale"), INodeNo(5)),
            (rel("neighbor"), INodeNo(6)),
        ]);
        let mut names = Inodes {
            next: 7,
            by_inode: by_path
                .iter()
                .map(|(path, inode)| (*inode, path.clone()))
                .collect(),
            by_path,
        };
        LinuxFs::remap_paths_locked(&mut names, &rel("source"), &rel("target")).unwrap();
        assert_eq!(names.by_path.get(&rel("target")), Some(&INodeNo(2)));
        assert_eq!(names.by_inode.get(&INodeNo(3)), Some(&rel("target/child")));
        assert!(!names.by_inode.contains_key(&INodeNo(4)));
        assert!(!names.by_path.contains_key(&rel("target/stale")));
        assert_eq!(names.by_path.get(&rel("neighbor")), Some(&INodeNo(6)));
    }
}
