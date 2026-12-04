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

use crate::{Entry, RelPath, VfsError, manifest::FileTimes};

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

impl Record {
    fn data_id(&self) -> Option<&str> {
        match self {
            Self::Entry { data, .. } => data.as_deref(),
            Self::Whiteout => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct UpperState {
    pub records: BTreeMap<RelPath, Record>,
    pub dirty: BTreeSet<RelPath>,
    #[serde(default)]
    pub times: BTreeMap<RelPath, FileTimes>,
    #[serde(default)]
    pub synced: BTreeSet<RelPath>,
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
        let retired = {
            let mut old = self.state.write().unwrap_or_else(PoisonError::into_inner);
            let retained = state
                .records
                .values()
                .filter_map(Record::data_id)
                .collect::<std::collections::HashSet<_>>();
            let retired = old
                .records
                .values()
                .filter_map(Record::data_id)
                .filter(|id| !retained.contains(id))
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>();
            *old = state;
            retired
        };
        let mut journal = self.journal.write().unwrap_or_else(PoisonError::into_inner);
        for path in changed.iter().filter(|path| !is_git(path)) {
            let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
            journal.push_back((sequence, path.clone()));
            if journal.len() > CHANGES_LIMIT {
                journal.pop_front();
            }
        }
        drop(journal);
        for file in retired {
            let path = self.data_path(&file)?;
            match mh_core::scoped_file::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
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

    pub(crate) fn change_cursor(&self) -> String {
        let _journal = self.journal.read().unwrap_or_else(PoisonError::into_inner);
        format!("{}:{}", self.epoch, self.sequence.load(Ordering::Acquire))
    }

    pub(crate) fn changes_since(&self, token: &str) -> (String, Option<Vec<RelPath>>) {
        // The journal lock makes each response describe one complete sequence.
        let journal = self.journal.read().unwrap_or_else(PoisonError::into_inner);
        let now = self.sequence.load(Ordering::Acquire);
        let cursor = format!("{}:{now}", self.epoch);
        let before = token
            .split_once(':')
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seq)| seq.parse::<u64>().ok());
        let Some(before) = before
            .filter(|before| *before <= now && *before >= now.saturating_sub(journal.len() as u64))
        else {
            return (cursor, None);
        };
        let mut returned = std::collections::HashSet::new();
        let changed = journal
            .iter()
            .rev()
            .take_while(|(seq, _)| *seq > before)
            .filter_map(|(_, path)| returned.insert(path).then_some(path.clone()))
            .collect();
        (cursor, Some(changed))
    }

    pub fn fsmonitor_v2(&self, token: &str) -> Vec<u8> {
        let (cursor, paths) = self.changes_since(token);
        let mut bytes = cursor.into_bytes();
        bytes.push(0);
        match paths {
            Some(paths) => {
                for path in paths {
                    bytes.extend_from_slice(path.as_str().as_bytes());
                    bytes.push(0);
                }
            }
            None => {
                bytes.extend_from_slice(b"/\0");
            }
        }
        bytes
    }
}

pub(crate) fn is_git(path: &RelPath) -> bool {
    path.as_str().split('/').next() == Some(".git")
}
