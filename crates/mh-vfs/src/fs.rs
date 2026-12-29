use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
    time::SystemTime,
};

use tokio::sync::Mutex;

use crate::{
    BlobCache, Entry, EntryKind, RamTreeManifest, RelPath, TreeSource, VfsError,
    manifest::{FileTimes, Timestamp},
    upper::{Record, SparseUpperDir, UpperState, is_git},
};

pub struct VirtualWorkspace {
    source: Arc<dyn TreeSource>,
    manifest: RwLock<(String, Arc<RamTreeManifest>)>,
    cache: BlobCache,
    seeds: BTreeMap<RelPath, Entry>,
    allowed_seed_files: HashSet<PathBuf>,
    upper: SparseUpperDir,
    mutate: Mutex<()>,
}

enum Replacement<'a> {
    Bytes(&'a [u8]),
    File(File),
    NewFile(File),
}

impl VirtualWorkspace {
    pub async fn open(
        source: Arc<dyn TreeSource>,
        revision: &str,
        data_dir: &Path,
        upper_dir: &Path,
    ) -> Result<Self, VfsError> {
        Self::open_with_seeds(source, revision, data_dir, upper_dir, None).await
    }

    pub async fn open_with_seeds(
        source: Arc<dyn TreeSource>,
        revision: &str,
        data_dir: &Path,
        upper_dir: &Path,
        seed_dirs: Option<(&Path, &[String])>,
    ) -> Result<Self, VfsError> {
        let seeds = if let Some((root, dirs)) = seed_dirs {
            let root = root.to_owned();
            let dirs = dirs.to_vec();
            tokio::task::spawn_blocking(move || crate::seed::collect(&root, &dirs))
                .await
                .map_err(io::Error::other)??
        } else {
            BTreeMap::new()
        };
        let mut manifest = source.load_manifest(revision).await?.with_seeds(&seeds)?;
        manifest.set_workspace_times(None);
        let allowed_seed_files = seeds
            .values()
            .filter_map(|entry| entry.seed_file.clone())
            .collect();
        Ok(Self {
            source,
            manifest: RwLock::new((revision.to_owned(), Arc::new(manifest))),
            cache: BlobCache::open(data_dir)?,
            upper: SparseUpperDir::open(upper_dir)?,
            seeds,
            allowed_seed_files,
            mutate: Mutex::new(()),
        })
    }

    fn manifest(&self) -> Arc<RamTreeManifest> {
        Arc::clone(
            &self
                .manifest
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .1,
        )
    }

    pub fn revision(&self) -> String {
        self.manifest
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .clone()
    }

    pub fn change_cursor(&self) -> String {
        self.upper.change_cursor()
    }

    pub fn changes_since(&self, cursor: &str) -> Option<Vec<RelPath>> {
        self.upper.changes_since(cursor).1
    }

    pub fn lookup(&self, path: &RelPath) -> Result<Entry, VfsError> {
        let manifest = self.manifest();
        self.upper
            .read_state(|state| entry(&manifest, state, path))
            .map(|visible| visible.meta)
    }

    pub fn readdir(&self, path: &RelPath) -> Result<Vec<RelPath>, VfsError> {
        let manifest = self.manifest();
        self.upper
            .read_state(|state| children(&manifest, state, path))
    }

    pub async fn read(
        &self,
        path: &RelPath,
        offset: u64,
        amount: usize,
    ) -> Result<Vec<u8>, VfsError> {
        let mut file = self.open_regular_file(path).await?;
        file.seek(SeekFrom::Start(offset))?;
        let mut data = Vec::new();
        file.take(amount as u64).read_to_end(&mut data)?;
        Ok(data)
    }

    /// Open a regular file from the workspace without following links.
    pub async fn open_regular_file(&self, path: &RelPath) -> Result<File, VfsError> {
        let manifest = self.manifest();
        let (record, data) = self.upper.read_state(|state| {
            let record = entry(&manifest, state, path)?;
            if record.meta.kind != EntryKind::File {
                return Err(VfsError::from(io::ErrorKind::InvalidInput));
            }
            // Pin an existing upper file before replace can retire its name.
            let data = record
                .data
                .as_deref()
                .map(|id| {
                    Ok::<_, VfsError>(mh_core::scoped_file::open_read(&self.upper.data_path(id)?)?)
                })
                .transpose()?;
            Ok::<_, VfsError>((record, data))
        })?;
        match data {
            Some(file) => Ok(file),
            None => self.open_file(&record).await,
        }
    }

    pub async fn readlink(&self, path: &RelPath) -> Result<Vec<u8>, VfsError> {
        let manifest = self.manifest();
        let record = self
            .upper
            .read_state(|state| entry(&manifest, state, path))?;
        if record.meta.kind != EntryKind::Symlink {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.contents(&record).await
    }

    async fn open_file(&self, node: &Visible) -> Result<File, VfsError> {
        if let Some(id) = &node.data {
            return Ok(mh_core::scoped_file::open_read(&self.upper.data_path(id)?)?);
        }
        if let Some(path) = &node.meta.seed_file {
            if !self.allowed_seed_files.contains(path) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(mh_core::scoped_file::open_read(path)?);
        }
        let blob = node
            .meta
            .blob
            .as_ref()
            .ok_or_else(|| VfsError::Git("Missing virtual file content.".into()))?;
        self.cache.blob(self.source.as_ref(), blob).await
    }

    async fn contents(&self, node: &Visible) -> Result<Vec<u8>, VfsError> {
        if let Some(link) = node.symlink.as_ref().or(node.meta.seed_link.as_ref()) {
            return Ok(link.clone());
        }
        let mut bytes = Vec::new();
        self.open_file(node).await?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub async fn write(
        &self,
        path: &RelPath,
        offset: u64,
        bytes: &[u8],
    ) -> Result<usize, VfsError> {
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        let current = entry(&manifest, &state, path)?;
        if current.meta.kind != EntryKind::File {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut current = self.copy_up(current).await?;
        let file_id = current.data.as_deref().ok_or(io::ErrorKind::InvalidData)?;
        let mut file = mh_core::scoped_file::open_write(&self.upper.data_path(file_id)?)?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        current.meta.size = file.metadata()?.len();
        let now = SystemTime::now().into();
        current.meta.times.modified = now;
        current.meta.times.changed = now;
        state.times.remove(path);
        state.records.insert(path.clone(), current.into());
        self.persist(state, std::slice::from_ref(path))?;
        Ok(bytes.len())
    }

    /// Replace or create a regular file in a single overlay mutation.
    pub async fn replace_file(&self, path: &RelPath, bytes: &[u8]) -> Result<(), VfsError> {
        self.replace_regular_file(path, Replacement::Bytes(bytes))
            .await
    }

    /// Stream an open regular file into a single overlay mutation.
    pub async fn replace_file_from(&self, path: &RelPath, source: File) -> Result<(), VfsError> {
        self.replace_regular_file(path, Replacement::File(source))
            .await
    }

    /// Create from the current file position, checking exclusivity under the mutation lock.
    pub async fn create_file_from(&self, path: &RelPath, source: File) -> Result<(), VfsError> {
        self.replace_regular_file(path, Replacement::NewFile(source))
            .await
    }

    async fn replace_regular_file(
        &self,
        path: &RelPath,
        source: Replacement<'_>,
    ) -> Result<(), VfsError> {
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        let now = SystemTime::now().into();
        let (mut meta, created) = match entry(&manifest, &state, path) {
            Ok(_) if matches!(source, Replacement::NewFile(_)) => {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(visible) if visible.meta.kind == EntryKind::File => (visible.meta, false),
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(VfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                check_parent(&manifest, &state, path)?;
                let mut meta = Entry::new(EntryKind::File, 0o644, 0, None);
                meta.times = FileTimes::at(now);
                (meta, true)
            }
            Err(error) => return Err(error),
        };
        let (file, size) = match source {
            Replacement::Bytes(bytes) => (self.upper.allocate(bytes)?, bytes.len() as u64),
            Replacement::File(source) | Replacement::NewFile(source) => {
                self.upper.allocate_from_file(source).await?
            }
        };
        meta.size = size;
        meta.blob = None;
        meta.seed_file = None;
        meta.times.modified = now;
        meta.times.changed = now;
        state.records.insert(
            path.clone(),
            Record::Entry {
                meta,
                data: Some(file),
                symlink: None,
            },
        );
        state.times.remove(path);
        if created {
            update_parent_times(&manifest, &mut state, path, now)?;
        }
        self.persist(state, std::slice::from_ref(path))
    }

    async fn copy_up(&self, mut current: Visible) -> Result<Visible, VfsError> {
        if current.meta.kind == EntryKind::File && current.data.is_none() {
            current.data = Some(self.upper.allocate(&self.contents(&current).await?)?);
            current.meta.blob = None;
            current.meta.seed_file = None;
        }
        Ok(current)
    }

    pub async fn setattr(
        &self,
        path: &RelPath,
        mode: Option<u32>,
        size: Option<u64>,
    ) -> Result<Entry, VfsError> {
        self.setattr_with_times(path, mode, size, None, None).await
    }

    pub async fn set_times(
        &self,
        path: &RelPath,
        accessed: Option<SystemTime>,
        modified: Option<SystemTime>,
    ) -> Result<Entry, VfsError> {
        self.setattr_with_times(path, None, None, accessed, modified)
            .await
    }

    pub(crate) async fn setattr_with_times(
        &self,
        path: &RelPath,
        mode: Option<u32>,
        size: Option<u64>,
        accessed: Option<SystemTime>,
        modified: Option<SystemTime>,
    ) -> Result<Entry, VfsError> {
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        let mut visible = entry(&manifest, &state, path)?;
        let now = SystemTime::now().into();
        if let Some(mode) = mode {
            visible.meta.mode = mode & 0o777;
        }
        if let Some(size) = size {
            if visible.meta.kind != EntryKind::File {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if size == 0 && visible.data.is_none() {
                visible.data = Some(self.upper.allocate(&[])?);
                visible.meta.blob = None;
                visible.meta.seed_file = None;
            } else {
                visible = self.copy_up(visible).await?;
            }
            let id = visible.data.as_deref().ok_or(io::ErrorKind::InvalidInput)?;
            mh_core::scoped_file::open_write(&self.upper.data_path(id)?)?.set_len(size)?;
            visible.meta.size = size;
            visible.meta.times.modified = now;
        }
        if let Some(accessed) = accessed {
            visible.meta.times.accessed = accessed.into();
        }
        if let Some(modified) = modified {
            visible.meta.times.modified = modified.into();
        }
        if mode.is_none() && size.is_none() {
            if accessed.is_some() || modified.is_some() {
                visible.meta.times.changed = now;
                state.times.insert(path.clone(), visible.meta.times);
                self.upper.replace(state, std::slice::from_ref(path))?;
            }
            return Ok(visible.meta);
        }
        visible.meta.times.changed = now;
        let meta = visible.meta.clone();
        state.times.remove(path);
        state.records.insert(path.clone(), visible.into());
        self.persist(state, std::slice::from_ref(path))?;
        Ok(meta)
    }

    pub async fn create(
        &self,
        path: &RelPath,
        kind: EntryKind,
        mode: u32,
        bytes: &[u8],
    ) -> Result<Entry, VfsError> {
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        check_parent(&manifest, &state, path)?;
        if entry(&manifest, &state, path).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let now = SystemTime::now().into();
        let mut meta = Entry::new(kind, mode & 0o777, bytes.len() as u64, None);
        meta.times = FileTimes::at(now);
        let data = if kind == EntryKind::File {
            Some(self.upper.allocate(bytes)?)
        } else {
            None
        };
        let symlink = (kind == EntryKind::Symlink).then(|| bytes.to_vec());
        state.records.insert(
            path.clone(),
            Record::Entry {
                meta: meta.clone(),
                data,
                symlink,
            },
        );
        state.times.remove(path);
        update_parent_times(&manifest, &mut state, path, now)?;
        self.persist(state, std::slice::from_ref(path))?;
        Ok(meta)
    }

    pub async fn remove(&self, path: &RelPath, directory: bool) -> Result<(), VfsError> {
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        if path.is_root() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let current = entry(&manifest, &state, path)?;
        if (current.meta.kind == EntryKind::Directory) != directory {
            return Err(if directory {
                io::ErrorKind::NotADirectory
            } else {
                io::ErrorKind::IsADirectory
            }
            .into());
        }
        if directory && !children(&manifest, &state, path)?.is_empty() {
            return Err(io::ErrorKind::DirectoryNotEmpty.into());
        }
        whiteout_or_forget(&manifest, &mut state, path);
        update_parent_times(&manifest, &mut state, path, SystemTime::now().into())?;
        self.upper.replace(state, std::slice::from_ref(path))
    }

    pub async fn rename(
        &self,
        from: &RelPath,
        to: &RelPath,
        replace: bool,
    ) -> Result<(), VfsError> {
        if from.is_root() || to.is_root() || (from != to && to.is_at_or_under(from)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        check_parent(&manifest, &state, to)?;
        let source = entry(&manifest, &state, from)?;
        if from == to {
            return Ok(());
        }
        if let Ok(existing) = entry(&manifest, &state, to) {
            if !replace {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if existing.meta.kind == EntryKind::Directory {
                if source.meta.kind != EntryKind::Directory {
                    return Err(io::ErrorKind::IsADirectory.into());
                }
                if !children(&manifest, &state, to)?.is_empty() {
                    return Err(io::ErrorKind::DirectoryNotEmpty.into());
                }
            } else if source.meta.kind == EntryKind::Directory {
                return Err(io::ErrorKind::NotADirectory.into());
            }
        }
        let mut pending = vec![from.clone()];
        let mut changes = Vec::new();
        while let Some(old) = pending.pop() {
            let current = entry(&manifest, &state, &old)?;
            if current.meta.kind == EntryKind::Directory {
                pending.extend(children(&manifest, &state, &old)?);
            }
            let tail = old.relative_to(from).ok_or(io::ErrorKind::InvalidData)?;
            let new = if tail.is_empty() {
                to.clone()
            } else {
                to.join(tail)?
            };
            changes.push((old, new, current));
        }
        let mut dirty = Vec::with_capacity(changes.len() * 2);
        let now = SystemTime::now().into();
        for (old, new, mut current) in changes {
            whiteout_or_forget(&manifest, &mut state, &old);
            current.meta.times.changed = now;
            state.times.remove(&new);
            state.records.insert(new.clone(), current.into());
            if !is_git(&new) {
                state.dirty.insert(new.clone());
            }
            dirty.extend([old, new]);
        }
        update_parent_times(&manifest, &mut state, from, now)?;
        update_parent_times(&manifest, &mut state, to, now)?;
        self.upper.replace(state, &dirty)
    }

    pub fn dirty_paths(&self) -> Vec<RelPath> {
        self.upper.dirty_paths()
    }

    pub fn synced_paths(&self) -> Vec<RelPath> {
        self.upper
            .read_state(|state| state.synced.iter().cloned().collect())
    }

    /// Tracks which overlay-only paths have been written to an SSH checkout.
    /// A removal must stay queued until it has reached that checkout.
    pub async fn mark_synced(&self, path: &RelPath, present: bool) -> Result<(), VfsError> {
        if is_git(path) || path.is_root() {
            return Ok(());
        }
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        if manifest.lookup(path).is_some() {
            return Ok(());
        }
        let mut state = self.upper.snapshot();
        if present {
            if !state.synced.insert(path.clone()) {
                return Ok(());
            }
            if entry(&manifest, &state, path).is_err() {
                state.records.insert(path.clone(), Record::Whiteout);
                state.dirty.insert(path.clone());
            }
        } else {
            if !state.synced.remove(path) {
                return Ok(());
            }
            if matches!(state.records.get(path), Some(Record::Whiteout)) {
                state.records.remove(path);
                state.dirty.remove(path);
            }
        }
        self.upper.replace(state, &[])
    }

    pub async fn discard_changes(&self, paths: &[RelPath]) -> Result<(), VfsError> {
        let _guard = self.mutate.lock().await;
        let mut state = self.upper.snapshot();
        let mut removed = Vec::new();
        for path in paths {
            state.records.remove(path);
            state.times.remove(path);
            state.synced.remove(path);
            if state.dirty.remove(path) {
                removed.push(path.clone());
            }
        }
        self.upper.replace(state, &removed)
    }

    pub fn fsmonitor_v2(&self, token: &str) -> Vec<u8> {
        self.upper.fsmonitor_v2(token)
    }

    pub async fn advance(&self, revision: &str, committed: &[RelPath]) -> Result<(), VfsError> {
        self.advance_with_filemode(revision, committed, true).await
    }

    pub async fn advance_with_filemode(
        &self,
        revision: &str,
        committed: &[RelPath],
        filemode: bool,
    ) -> Result<(), VfsError> {
        let mut fresh = self
            .source
            .load_manifest(revision)
            .await?
            .with_seeds(&self.seeds)?;
        let _guard = self.mutate.lock().await;
        let previous = self.manifest();
        fresh.set_workspace_times(Some(&previous));
        let mut state = self.upper.snapshot();
        for path in committed {
            if is_git(path) {
                continue;
            }
            let current = entry(&previous, &state, path);
            let absorbed = match (&current, fresh.lookup(path)) {
                (Err(VfsError::Io(error)), None) if error.kind() == io::ErrorKind::NotFound => true,
                (Ok(current), Some(meta)) if current.meta.kind == meta.kind => match &meta.blob {
                    Some(blob) => {
                        let mut lower = Vec::new();
                        self.cache
                            .blob(self.source.as_ref(), blob)
                            .await?
                            .read_to_end(&mut lower)?;
                        (!filemode || current.meta.mode & 0o100 == meta.mode & 0o100)
                            && self.contents(current).await? == lower
                    }
                    None => current.meta.kind == EntryKind::Directory,
                },
                _ => false,
            };
            if absorbed {
                state.records.remove(path);
                if let Ok(current) = current {
                    state.times.insert(path.clone(), current.meta.times);
                }
                state.dirty.remove(path);
                state.synced.remove(path);
            }
        }
        state.times.retain(|path, _| {
            fresh.lookup(path).is_some()
                || matches!(state.records.get(path), Some(Record::Entry { .. }))
        });
        self.upper.replace(state, committed)?;
        *self
            .manifest
            .write()
            .unwrap_or_else(PoisonError::into_inner) = (revision.to_owned(), Arc::new(fresh));
        Ok(())
    }

    fn persist(&self, mut state: UpperState, changed: &[RelPath]) -> Result<(), VfsError> {
        state
            .dirty
            .extend(changed.iter().filter(|path| !is_git(path)).cloned());
        self.upper.replace(state, changed)
    }
}

impl From<io::ErrorKind> for VfsError {
    fn from(kind: io::ErrorKind) -> Self {
        Self::Io(kind.into())
    }
}

struct Visible {
    meta: Entry,
    data: Option<String>,
    symlink: Option<Vec<u8>>,
}

impl From<Visible> for Record {
    fn from(visible: Visible) -> Self {
        Self::Entry {
            meta: visible.meta,
            data: visible.data,
            symlink: visible.symlink,
        }
    }
}

fn entry(
    manifest: &RamTreeManifest,
    state: &UpperState,
    path: &RelPath,
) -> Result<Visible, VfsError> {
    let mut parent = path.parent();
    while let Some(ancestor) = parent {
        match state.records.get(&ancestor) {
            Some(Record::Whiteout) => return Err(io::ErrorKind::NotFound.into()),
            Some(Record::Entry { meta, .. }) if meta.kind != EntryKind::Directory => {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            _ => {}
        }
        parent = ancestor.parent();
    }
    let mut visible = match state.records.get(path) {
        Some(Record::Whiteout) => Err(VfsError::from(io::ErrorKind::NotFound)),
        Some(Record::Entry {
            meta,
            data,
            symlink,
        }) => Ok(Visible {
            meta: meta.clone(),
            data: data.clone(),
            symlink: symlink.clone(),
        }),
        None => manifest
            .lookup(path)
            .cloned()
            .map(|meta| Visible {
                meta,
                data: None,
                symlink: None,
            })
            .ok_or_else(|| io::ErrorKind::NotFound.into()),
    }?;
    if let Some(times) = state.times.get(path) {
        visible.meta.times = *times;
    } else if visible.meta.times == FileTimes::default()
        && let Some(lower) = manifest
            .lookup(path)
            .or_else(|| manifest.lookup(&RelPath::root()))
    {
        visible.meta.times = lower.times;
    }
    Ok(visible)
}

fn whiteout_or_forget(manifest: &RamTreeManifest, state: &mut UpperState, path: &RelPath) {
    state.times.remove(path);
    if manifest.lookup(path).is_some() || state.synced.contains(path) {
        state.records.insert(path.clone(), Record::Whiteout);
        if !is_git(path) {
            state.dirty.insert(path.clone());
        }
    } else {
        state.records.remove(path);
        state.dirty.remove(path);
    }
}

fn update_parent_times(
    manifest: &RamTreeManifest,
    state: &mut UpperState,
    path: &RelPath,
    now: Timestamp,
) -> Result<(), VfsError> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut times = entry(manifest, state, &parent)?.meta.times;
    times.modified = now;
    times.changed = now;
    state.times.insert(parent, times);
    Ok(())
}

fn children(
    manifest: &RamTreeManifest,
    state: &UpperState,
    path: &RelPath,
) -> Result<Vec<RelPath>, VfsError> {
    if entry(manifest, state, path)?.meta.kind != EntryKind::Directory {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let mut children = BTreeSet::new();
    children.extend(manifest.children(path).iter().cloned());
    children.extend(
        state
            .records
            .keys()
            .filter(|candidate| candidate.parent().as_ref() == Some(path))
            .cloned(),
    );
    Ok(children
        .into_iter()
        .filter(|child| entry(manifest, state, child).is_ok())
        .collect())
}

fn check_parent(
    manifest: &RamTreeManifest,
    state: &UpperState,
    path: &RelPath,
) -> Result<(), VfsError> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if entry(manifest, state, &parent)?.meta.kind != EntryKind::Directory {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(())
}
