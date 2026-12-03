use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::VfsError;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelPath(String);

impl RelPath {
    pub fn root() -> Self {
        Self(String::new())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or_default()
    }

    pub fn parent(&self) -> Option<Self> {
        (!self.is_root()).then(|| {
            Self(
                self.0
                    .rsplit_once('/')
                    .map_or("", |(parent, _)| parent)
                    .to_owned(),
            )
        })
    }

    pub fn join(&self, name: &str) -> Result<Self, VfsError> {
        if self.is_root() {
            Self::try_from(name.to_owned())
        } else {
            Self::try_from(format!("{}/{name}", self.0))
        }
    }

    pub fn is_at_or_under(&self, ancestor: &Self) -> bool {
        ancestor.is_root()
            || self == ancestor
            || self
                .0
                .strip_prefix(&ancestor.0)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }

    pub fn relative_to(&self, ancestor: &Self) -> Option<&str> {
        if ancestor.is_root() {
            return Some(self.as_str());
        }
        if self == ancestor {
            return Some("");
        }
        self.0.strip_prefix(&ancestor.0)?.strip_prefix('/')
    }
}

impl TryFrom<String> for RelPath {
    type Error = VfsError;
    fn try_from(path: String) -> Result<Self, Self::Error> {
        if !path.is_empty()
            && (path.contains(['\\', '\0', ':'])
                || path.split('/').any(|part| matches!(part, "" | "." | "..")))
        {
            return Err(VfsError::InvalidPath(path));
        }
        Ok(Self(path))
    }
}

impl From<RelPath> for String {
    fn from(path: RelPath) -> Self {
        path.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobId(String);

impl BlobId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BlobId {
    type Error = VfsError;
    fn try_from(id: String) -> Result<Self, Self::Error> {
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(VfsError::Git("Invalid Git object ID.".into()));
        }
        Ok(Self(id.to_ascii_lowercase()))
    }
}

impl From<BlobId> for String {
    fn from(id: BlobId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: EntryKind,
    pub mode: u32,
    pub size: u64,
    pub blob: Option<BlobId>,
    #[serde(default)]
    pub seed_file: Option<PathBuf>,
    #[serde(default)]
    pub seed_link: Option<Vec<u8>>,
}

impl Entry {
    pub fn directory(mode: u32) -> Self {
        Self {
            kind: EntryKind::Directory,
            mode,
            size: 0,
            blob: None,
            seed_file: None,
            seed_link: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RamTreeManifest {
    entries: BTreeMap<RelPath, Entry>,
    children: BTreeMap<RelPath, Vec<RelPath>>,
}

impl RamTreeManifest {
    pub fn new(entries: impl IntoIterator<Item = (RelPath, Entry)>) -> Result<Self, VfsError> {
        let mut files = BTreeMap::from([(RelPath::root(), Entry::directory(0o755))]);
        for (path, entry) in entries {
            if files
                .get(&path)
                .is_some_and(|current| current.kind != entry.kind)
            {
                return Err(VfsError::InvalidPath(path.0));
            }
            let mut parent = path.parent();
            while let Some(dir) = parent {
                let value = files
                    .entry(dir.clone())
                    .or_insert_with(|| Entry::directory(0o755));
                if value.kind != EntryKind::Directory {
                    return Err(VfsError::InvalidPath(dir.0));
                }
                parent = dir.parent();
            }
            files.insert(path, entry);
        }
        let mut children = BTreeMap::<RelPath, Vec<RelPath>>::new();
        for path in files.keys() {
            if let Some(parent) = path.parent() {
                children.entry(parent).or_default().push(path.clone());
            }
        }
        Ok(Self {
            entries: files,
            children,
        })
    }

    pub fn lookup(&self, path: &RelPath) -> Option<&Entry> {
        self.entries.get(path)
    }

    pub fn children(&self, path: &RelPath) -> &[RelPath] {
        self.children.get(path).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn with_seeds(mut self, seeds: &BTreeMap<RelPath, Entry>) -> Result<Self, VfsError> {
        for (path, record) in seeds {
            if self.entries.contains_key(path) {
                continue;
            }
            let mut valid_parent = true;
            let mut parent = path.parent();
            while let Some(current) = parent {
                if self
                    .entries
                    .get(&current)
                    .is_some_and(|value| value.kind != EntryKind::Directory)
                {
                    valid_parent = false;
                    break;
                }
                parent = current.parent();
            }
            if valid_parent {
                self.entries.insert(path.clone(), record.clone());
            }
        }
        Self::new(self.entries)
    }
}
