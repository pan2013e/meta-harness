use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{Entry, RelPath, VfsError};

const CHANGES_LIMIT: usize = 8192;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum Record {
    Whiteout,
    Entry {
        meta: Entry,
        data: Option<String>,
        symlink: Option<Vec<u8>>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct UpperState {
    pub records: BTreeMap<RelPath, Record>,
    pub dirty: BTreeSet<RelPath>,
}

pub struct SparseUpperDir {
    root: PathBuf,
    state: RwLock<UpperState>,
    journal: RwLock<VecDeque<(u64, RelPath)>>,
    sequence: AtomicU64,
    epoch: String,
}

impl SparseUpperDir {
    pub fn open(root: &Path) -> Result<Self, VfsError> {
        let root = mh_core::normalize_for_create(root)?;
        mh_core::scoped_file::create_dir_all(&root.join("files"))?;
        let state = match mh_core::scoped_file::open_read(&root.join("state.json")) {
            Ok(input) => serde_json::from_reader(input)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => UpperState::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            root,
            state: RwLock::new(state),
            journal: RwLock::default(),
            sequence: AtomicU64::new(0),
            epoch: uuid::Uuid::new_v4().simple().to_string(),
        })
    }

    pub(crate) fn snapshot(&self) -> UpperState {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn read_state<T>(&self, read: impl FnOnce(&UpperState) -> T) -> T {
        read(&self.state.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn replace(&self, state: UpperState, changed: &[RelPath]) -> Result<(), VfsError> {
        let encoded = serde_json::to_vec(&state)?;
        mh_core::scoped_file::replace(&self.root.join("state.json"), &encoded)?;
        *self.state.write().unwrap_or_else(PoisonError::into_inner) = state;
        let mut journal = self.journal.write().unwrap_or_else(PoisonError::into_inner);
        for path in changed.iter().filter(|path| !is_git(path)) {
            let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
            journal.push_back((sequence, path.clone()));
            if journal.len() > CHANGES_LIMIT {
                journal.pop_front();
            }
        }
        Ok(())
    }

    pub(crate) fn allocate(&self, contents: &[u8]) -> Result<String, VfsError> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        mh_core::scoped_file::replace(&self.data_path(&id)?, contents)?;
        Ok(id)
    }

    pub(crate) fn data_path(&self, id: &str) -> Result<PathBuf, VfsError> {
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(VfsError::InvalidPath(id.into()));
        }
        Ok(self.root.join("files").join(id))
    }

    pub fn dirty_paths(&self) -> Vec<RelPath> {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .dirty
            .iter()
            .cloned()
            .collect()
    }

    pub fn fsmonitor_v2(&self, token: &str) -> Vec<u8> {
        // The journal lock makes each response describe one complete sequence.
        let journal = self.journal.read().unwrap_or_else(PoisonError::into_inner);
        let now = self.sequence.load(Ordering::Acquire);
        let mut bytes = format!("{}:{now}\0", self.epoch).into_bytes();
        let before = token
            .split_once(':')
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seq)| seq.parse::<u64>().ok());
        let Some(before) = before
            .filter(|before| *before <= now && *before >= now.saturating_sub(journal.len() as u64))
        else {
            bytes.extend_from_slice(b"/\0");
            return bytes;
        };
        let mut returned = std::collections::HashSet::new();
        for (_, path) in journal.iter().rev().take_while(|(seq, _)| *seq > before) {
            if returned.insert(path) {
                bytes.extend_from_slice(path.as_str().as_bytes());
                bytes.push(0);
            }
        }
        bytes
    }
}

pub(crate) fn is_git(path: &RelPath) -> bool {
    path.as_str().split('/').next() == Some(".git")
}
