use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
};

use tokio::sync::Mutex;

use crate::{
    BlobCache, Entry, EntryKind, RamTreeManifest, RelPath, TreeSource, VfsError,
    upper::{Record, SparseUpperDir, UpperState, is_git},
};

pub struct VirtualWorkspace {
    source: Arc<dyn TreeSource>,
    manifest: RwLock<Arc<RamTreeManifest>>,
    cache: BlobCache,
    seeds: BTreeMap<RelPath, Entry>,
    allowed_seed_files: HashSet<PathBuf>,
    upper: SparseUpperDir,
    mutate: Mutex<()>,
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
        let manifest = source.load_manifest(revision).await?.with_seeds(&seeds)?;
        let allowed_seed_files = seeds
            .values()
            .filter_map(|entry| entry.seed_file.clone())
            .collect();
        Ok(Self {
            source,
            manifest: RwLock::new(Arc::new(manifest)),
            cache: BlobCache::open(data_dir)?,
            upper: SparseUpperDir::open(upper_dir)?,
            seeds,
            allowed_seed_files,
            mutate: Mutex::new(()),
        })
    }

    fn manifest(&self) -> Arc<RamTreeManifest> {
        Arc::clone(&self.manifest.read().unwrap_or_else(PoisonError::into_inner))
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
        let manifest = self.manifest();
        let record = self
            .upper
            .read_state(|state| entry(&manifest, state, path))?;
        if record.meta.kind != EntryKind::File {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut file = self.open_file(&record).await?;
        file.seek(SeekFrom::Start(offset))?;
        let mut data = Vec::new();
        file.take(amount as u64).read_to_end(&mut data)?;
        Ok(data)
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
        state.records.insert(path.clone(), current.into());
        self.persist(state, std::slice::from_ref(path))?;
        Ok(bytes.len())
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
        let _guard = self.mutate.lock().await;
        let manifest = self.manifest();
        let mut state = self.upper.snapshot();
        let mut visible = self.copy_up(entry(&manifest, &state, path)?).await?;
        if let Some(mode) = mode {
            visible.meta.mode = mode & 0o777;
        }
        if let Some(size) = size {
            let id = visible.data.as_deref().ok_or(io::ErrorKind::InvalidInput)?;
            mh_core::scoped_file::open_write(&self.upper.data_path(id)?)?.set_len(size)?;
            visible.meta.size = size;
        }
        let meta = visible.meta.clone();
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
        let meta = Entry {
            kind,
            mode: mode & 0o777,
            size: bytes.len() as u64,
            blob: None,
            seed_file: None,
            seed_link: None,
        };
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
        state.records.insert(path.clone(), Record::Whiteout);
        self.persist(state, std::slice::from_ref(path))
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
        for (old, new, current) in changes {
            state.records.insert(old.clone(), Record::Whiteout);
            state.records.insert(new.clone(), current.into());
            dirty.extend([old, new]);
        }
        self.persist(state, &dirty)
    }

    pub fn dirty_paths(&self) -> Vec<RelPath> {
        self.upper.dirty_paths()
    }

    pub async fn discard_changes(&self, paths: &[RelPath]) -> Result<(), VfsError> {
        let _guard = self.mutate.lock().await;
        let mut state = self.upper.snapshot();
        let mut removed = Vec::new();
        let mut retired = Vec::new();
        for path in paths {
            if let Some(Record::Entry {
                data: Some(file), ..
            }) = state.records.remove(path)
            {
                retired.push(file);
            }
            if state.dirty.remove(path) {
                removed.push(path.clone());
            }
        }
        retired.retain(|file| {
            !state.records.values().any(|record| {
            matches!(record, Record::Entry { data: Some(existing), .. } if existing == file)
        })
        });
        self.upper.replace(state, &removed)?;
        for id in retired {
            let _ = mh_core::scoped_file::remove_file(&self.upper.data_path(&id)?);
        }
        Ok(())
    }

    pub fn fsmonitor_v2(&self, token: &str) -> Vec<u8> {
        self.upper.fsmonitor_v2(token)
    }

    pub async fn advance(&self, revision: &str, committed: &[RelPath]) -> Result<(), VfsError> {
        let fresh = self
            .source
            .load_manifest(revision)
            .await?
            .with_seeds(&self.seeds)?;
        let _guard = self.mutate.lock().await;
        let previous = self.manifest();
        let mut state = self.upper.snapshot();
        let mut retired = Vec::new();
        for path in committed {
            if is_git(path) {
                continue;
            }
            let absorbed = match (entry(&previous, &state, path), fresh.lookup(path)) {
                (Err(VfsError::Io(error)), None) if error.kind() == io::ErrorKind::NotFound => true,
                (Ok(current), Some(meta)) if current.meta.kind == meta.kind => match &meta.blob {
                    Some(blob) => {
                        let mut lower = Vec::new();
                        self.cache
                            .blob(self.source.as_ref(), blob)
                            .await?
                            .read_to_end(&mut lower)?;
                        current.meta.mode & 0o100 == meta.mode & 0o100
                            && self.contents(&current).await? == lower
                    }
                    None => current.meta.kind == EntryKind::Directory,
                },
                _ => false,
            };
            if absorbed {
                if let Some(Record::Entry {
                    data: Some(file), ..
                }) = state.records.remove(path)
                {
                    retired.push(file);
                }
                state.dirty.remove(path);
            }
        }
        let remaining = state
            .records
            .values()
            .filter_map(|record| match record {
                Record::Entry { data, .. } => data.as_deref(),
                Record::Whiteout => None,
            })
            .collect::<std::collections::HashSet<_>>();
        retired.retain(|id| !remaining.contains(id.as_str()));
        self.upper.replace(state, committed)?;
        *self
            .manifest
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(fresh);
        for id in retired {
            let _ = mh_core::scoped_file::remove_file(&self.upper.data_path(&id)?);
        }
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
    match state.records.get(path) {
        Some(Record::Whiteout) => Err(io::ErrorKind::NotFound.into()),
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
    }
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
