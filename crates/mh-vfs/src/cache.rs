use std::{
    collections::HashMap,
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex, OnceLock, PoisonError, Weak},
};

use tokio::sync::Mutex;

use crate::{BlobId, TreeSource, VfsError};

#[derive(Clone)]
pub struct BlobCache(Arc<Cache>);

struct Cache {
    root: PathBuf,
    pending: Mutex<HashMap<BlobId, Weak<Mutex<()>>>>,
}

type Caches = HashMap<PathBuf, Weak<Cache>>;
static CACHES: OnceLock<SyncMutex<Caches>> = OnceLock::new();

fn caches() -> &'static SyncMutex<Caches> {
    CACHES.get_or_init(SyncMutex::default)
}

impl BlobCache {
    pub fn open(data_dir: &Path) -> Result<Self, VfsError> {
        let root = mh_core::normalize_for_create(data_dir)?.join("cache/blobs");
        let mut caches = caches().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cache) = caches.get(&root).and_then(Weak::upgrade) {
            return Ok(Self(cache));
        }
        mh_core::scoped_file::create_dir_all(&root)?;
        let cache = Arc::new(Cache {
            root: root.clone(),
            pending: Mutex::default(),
        });
        caches.insert(root, Arc::downgrade(&cache));
        Ok(Self(cache))
    }

    pub fn clear_unpinned(data_dir: &Path) -> Result<bool, VfsError> {
        let root = mh_core::normalize_for_create(data_dir)?.join("cache/blobs");
        let mut caches = caches().lock().unwrap_or_else(PoisonError::into_inner);
        if caches.get(&root).and_then(Weak::upgrade).is_some() {
            return Ok(false);
        }
        let canonical = match dunce::canonicalize(&root) {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                caches.remove(&root);
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        };
        if canonical != root {
            return Err(VfsError::InvalidPath(root.display().to_string()));
        }
        std::fs::remove_dir_all(&root)?;
        caches.remove(&root);
        Ok(true)
    }

    pub async fn blob(&self, source: &dyn TreeSource, id: &BlobId) -> Result<File, VfsError> {
        let path = self.0.root.join(&id.as_str()[..2]).join(id.as_str());
        match mh_core::scoped_file::open_read(&path) {
            Ok(file) => return Ok(file),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let fetch_lock = {
            let mut pending = self.0.pending.lock().await;
            pending.retain(|_, lock| lock.strong_count() > 0);
            let entry = pending.entry(id.clone()).or_default();
            if let Some(lock) = entry.upgrade() {
                lock
            } else {
                let lock = Arc::new(Mutex::new(()));
                *entry = Arc::downgrade(&lock);
                lock
            }
        };
        let _fetch = fetch_lock.lock().await;
        if let Ok(file) = mh_core::scoped_file::open_read(&path) {
            return Ok(file);
        }
        let content = source.fetch_blob(id).await?;
        let path_for_write = path.clone();
        tokio::task::spawn_blocking(move || -> Result<File, VfsError> {
            let parent = path_for_write
                .parent()
                .ok_or_else(|| VfsError::InvalidPath(path_for_write.display().to_string()))?;
            mh_core::scoped_file::create_dir_all(parent)?;
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            temp.write_all(&content)?;
            temp.as_file().sync_all()?;
            match temp.persist_noclobber(&path_for_write) {
                Ok(_) => {}
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.error.into()),
            }
            Ok(mh_core::scoped_file::open_read(&path_for_write)?)
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RamTreeManifest;

    struct Fixture;

    #[async_trait::async_trait]
    impl TreeSource for Fixture {
        async fn head_revision(&self) -> Result<String, VfsError> {
            Ok("fixture".into())
        }

        async fn load_manifest(&self, _: &str) -> Result<RamTreeManifest, VfsError> {
            RamTreeManifest::new([])
        }

        async fn fetch_blob(&self, _: &BlobId) -> Result<Vec<u8>, VfsError> {
            Ok(vec![5])
        }
    }

    #[tokio::test]
    async fn old_download_keys_are_reclaimed_as_new_blobs_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let cache = BlobCache::open(dir.path()).unwrap();
        for n in 0..8 {
            let id = BlobId::try_from(format!("{n:040x}")).unwrap();
            cache.blob(&Fixture, &id).await.unwrap();
            let pending = cache.0.pending.lock().await;
            assert_eq!(pending.len(), 1);
            assert!(pending.contains_key(&id));
        }
    }
}
