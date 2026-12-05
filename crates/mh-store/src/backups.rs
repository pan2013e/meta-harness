use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use mh_core::scoped_file;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::{StoreError, migrations};

const RETAINED_BACKUPS: usize = 5;
const TIMESTAMP_FORMAT: &str = "%Y%m%dT%H%M%S%.9fZ";
const RECEIPT_LIMIT: u64 = 4096;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct BackupInventory {
    pub count: usize,
    pub bytes: u64,
}

/// Serialize startup for one database across processes. Keep the lock file in
/// place so waiting processes cannot acquire a lock on a disconnected inode.
pub(crate) fn lock_startup(database: &Path) -> Result<File, StoreError> {
    let mut name = database.as_os_str().to_owned();
    name.push(".migration-lock");
    let path = PathBuf::from(name);
    let lock = || -> io::Result<File> {
        let file = scoped_file::open_private_lock_file(&path)?;
        file.lock()?;
        ensure_identity(
            &scoped_file::open_read(&path)?,
            scoped_file::file_identity(&file)?,
        )?;
        Ok(file)
    };
    lock().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Could not acquire the SQLite migration lock at {}. {error}",
                path.display()
            ),
        )
        .into()
    })
}

pub(crate) struct Backups<'a> {
    database: &'a Path,
    directory: PathBuf,
}

impl<'a> Backups<'a> {
    pub(crate) fn for_database(database: &'a Path) -> Result<Self, StoreError> {
        let parent = database
            .parent()
            .ok_or_else(|| io::Error::other("Missing database directory"))?;
        Ok(Self {
            database,
            directory: parent.join("backups"),
        })
    }

    pub(crate) fn save(
        &self,
        conn: &Connection,
        from: i64,
        to: i64,
    ) -> Result<PublishedBackup, StoreError> {
        let timestamp = chrono::Utc::now().format(TIMESTAMP_FORMAT).to_string();
        self.save_at(conn, from, to, &timestamp)
    }

    fn save_at(
        &self,
        conn: &Connection,
        from: i64,
        to: i64,
        timestamp: &str,
    ) -> Result<PublishedBackup, StoreError> {
        let parent = match scoped_file::create_private_directory(&self.directory) {
            Ok(()) => {
                #[cfg(unix)]
                scoped_file::sync_directory(&scoped_file::open_directory(
                    self.database
                        .parent()
                        .ok_or_else(|| io::Error::other("Missing database directory"))?,
                )?)?;
                open_private_directory(&self.directory)?
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                open_private_directory(&self.directory)?
            }
            Err(error) => return Err(error.into()),
        };
        let parent_id = scoped_file::file_identity(&parent)?;
        let stage = Stage::new(&self.directory)?;
        let snapshot = stage.path.join("snapshot.sqlite");
        let file = scoped_file::create_private_file(&snapshot)?;
        let snapshot_id = scoped_file::file_identity(&file)?;
        ensure_identity(&scoped_file::open_read(&snapshot)?, snapshot_id)?;

        // SQLite accepts Unix filenames as bytes. Casting the bound parameter
        // preserves those bytes and also keeps the filename out of the SQL text.
        conn.execute(
            "VACUUM INTO CAST(?1 AS TEXT)",
            [snapshot.as_os_str().as_encoded_bytes()],
        )?;
        verify_snapshot(&snapshot, snapshot_id, from)?;
        file.sync_all()?;

        let receipt = Receipt {
            database: self.database_name()?.as_encoded_bytes().to_vec(),
            from,
            to,
            timestamp: timestamp.to_owned(),
            size: file.metadata()?.len(),
            file_id: snapshot_id,
        };
        let mut name = self.database_stem()?.to_owned();
        name.push(format!(".v{from}-to-v{to}-{timestamp}.sqlite"));
        let final_path = self.directory.join(name);
        let final_receipt = receipt_path(&final_path)?;
        let staged_receipt = stage.path.join("receipt");
        let mut receipt_file = scoped_file::create_private_file(&staged_receipt)?;
        receipt_file.write_all(&serde_json::to_vec(&receipt)?)?;
        receipt_file.sync_all()?;
        let receipt_id = scoped_file::file_identity(&receipt_file)?;

        ensure_identity(&scoped_file::open_directory(&self.directory)?, parent_id)?;
        ensure_identity(&scoped_file::open_read(&staged_receipt)?, receipt_id)?;
        ensure_identity(&scoped_file::open_read(&snapshot)?, snapshot_id)?;
        // Publish a snapshot last. An interruption between links leaves only
        // a receipt that inventory and rotation will ignore.
        scoped_file::hard_link(&staged_receipt, &final_receipt)?;
        if let Err(error) = scoped_file::hard_link(&snapshot, &final_path) {
            drop(receipt_file);
            if scoped_file::open_read(&final_receipt)
                .is_ok_and(|file| ensure_identity(&file, receipt_id).is_ok())
            {
                let _ = scoped_file::remove_file(&final_receipt);
            }
            return Err(error.into());
        }
        ensure_identity(&scoped_file::open_read(&final_path)?, snapshot_id)?;
        ensure_identity(&scoped_file::open_read(&final_receipt)?, receipt_id)?;
        #[cfg(unix)]
        scoped_file::sync_directory(&parent)?;
        Ok(PublishedBackup {
            path: final_path,
            file_id: snapshot_id,
            receipt_id,
        })
    }

    pub(crate) fn inventory(&self) -> Result<BackupInventory, StoreError> {
        let mut inventory = BackupInventory::default();
        for backup in self.owned()? {
            inventory.count += 1;
            inventory.bytes = inventory
                .bytes
                .saturating_add(backup.receipt.size)
                .saturating_add(backup.receipt_bytes);
        }
        Ok(inventory)
    }

    pub(crate) fn rotate(&self, current: &PublishedBackup) -> Result<(), StoreError> {
        let mut backups = self.owned()?;
        let index = backups
            .iter()
            .position(|backup| {
                backup.path == current.path
                    && backup.receipt.file_id == current.file_id
                    && backup.receipt_id == current.receipt_id
            })
            .ok_or_else(|| io::Error::other("The current SQLite backup changed before rotation"))?;
        let published = backups.swap_remove(index);
        verify_snapshot(&published.path, current.file_id, published.receipt.from)?;
        backups.sort_by(|a, b| b.receipt.timestamp.cmp(&a.receipt.timestamp));
        let mut retained = 1;
        for backup in backups {
            let receipt = &backup.receipt;
            if verify_snapshot(&backup.path, receipt.file_id, receipt.from).is_err() {
                continue;
            }
            if retained < RETAINED_BACKUPS {
                retained += 1;
                continue;
            }
            ensure_identity(&scoped_file::open_read(&backup.path)?, receipt.file_id)?;
            ensure_identity(
                &scoped_file::open_read(&backup.receipt_path)?,
                backup.receipt_id,
            )?;
            scoped_file::remove_file(&backup.path)?;
            scoped_file::remove_file(&backup.receipt_path)?;
        }
        Ok(())
    }

    fn owned(&self) -> Result<Vec<OwnedBackup>, StoreError> {
        let _directory = match open_private_directory(&self.directory) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let stem = self.database_stem()?.as_encoded_bytes();
        let database = self.database_name()?.as_encoded_bytes();
        let mut backups = Vec::new();
        for name in scoped_file::read_dir_names(&self.directory)? {
            let Some((from, to, timestamp)) = parse_backup_name(stem, &name) else {
                continue;
            };
            let path = self.directory.join(&name);
            let receipt_path = receipt_path(&path)?;
            let Ok(receipt_file) = scoped_file::open_read(&receipt_path) else {
                continue;
            };
            let receipt_id = scoped_file::file_identity(&receipt_file)?;
            let mut bytes = Vec::new();
            receipt_file
                .take(RECEIPT_LIMIT + 1)
                .read_to_end(&mut bytes)?;
            let Ok(receipt) = serde_json::from_slice::<Receipt>(&bytes) else {
                continue;
            };
            if bytes.len() as u64 > RECEIPT_LIMIT
                || receipt.database != database
                || receipt.from != from
                || receipt.to != to
                || receipt.timestamp != timestamp
            {
                continue;
            }
            let Ok(file) = scoped_file::open_read(&path) else {
                continue;
            };
            if file.metadata()?.len() == receipt.size
                && ensure_identity(&file, receipt.file_id).is_ok()
                && check_sqlite_header(&file).is_ok()
            {
                backups.push(OwnedBackup {
                    path,
                    receipt_path,
                    receipt,
                    receipt_id,
                    receipt_bytes: bytes.len() as u64,
                });
            }
        }
        Ok(backups)
    }

    fn database_name(&self) -> Result<&OsStr, StoreError> {
        self.database
            .file_name()
            .ok_or_else(|| io::Error::other("Missing database name").into())
    }

    fn database_stem(&self) -> Result<&OsStr, StoreError> {
        self.database
            .file_stem()
            .ok_or_else(|| io::Error::other("Missing database name").into())
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    database: Vec<u8>,
    from: i64,
    to: i64,
    timestamp: String,
    size: u64,
    file_id: (u64, u64),
}

struct OwnedBackup {
    path: PathBuf,
    receipt_path: PathBuf,
    receipt: Receipt,
    receipt_id: (u64, u64),
    receipt_bytes: u64,
}

pub(crate) struct PublishedBackup {
    path: PathBuf,
    file_id: (u64, u64),
    receipt_id: (u64, u64),
}

fn receipt_path(path: &Path) -> io::Result<PathBuf> {
    let mut name = OsString::from(".");
    name.push(
        path.file_name()
            .ok_or_else(|| io::Error::other("Missing backup name"))?,
    );
    name.push(".receipt");
    Ok(path.with_file_name(name))
}

fn parse_backup_name<'a>(stem: &[u8], name: &'a OsStr) -> Option<(i64, i64, &'a str)> {
    let tail = std::str::from_utf8(name.as_encoded_bytes().strip_prefix(stem)?).ok()?;
    let (from, rest) = tail
        .strip_prefix(".v")?
        .strip_suffix(".sqlite")?
        .split_once("-to-v")?;
    let (to, timestamp) = rest.split_once('-')?;
    let from = from.parse().ok()?;
    let to = to.parse().ok()?;
    chrono::NaiveDateTime::parse_from_str(timestamp, TIMESTAMP_FORMAT).ok()?;
    (from > 0 && from < to).then_some((from, to, timestamp))
}

fn open_private_directory(path: &Path) -> io::Result<File> {
    let dir = scoped_file::open_directory(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if dir.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SQLite backup directory must have owner-only permissions (0700)",
            ));
        }
    }
    Ok(dir)
}

fn ensure_identity(file: &File, expected: (u64, u64)) -> io::Result<()> {
    if scoped_file::file_identity(file)? != expected {
        return Err(io::Error::other("SQLite backup path changed during access"));
    }
    Ok(())
}

fn check_sqlite_header(mut file: &File) -> io::Result<()> {
    let mut header = [0u8; 20];
    file.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" || header[18..20] != [1, 1] {
        return Err(io::Error::other("Expected a self-contained SQLite backup"));
    }
    Ok(())
}

fn verify_snapshot(path: &Path, identity: (u64, u64), version: i64) -> Result<(), StoreError> {
    let file = scoped_file::open_read_pinned(path)?;
    ensure_identity(&file, identity)?;
    check_sqlite_header(&file)?;
    let backup = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    backup.pragma_update(None, "trusted_schema", false)?;
    let check: String = backup.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" || migrations::schema_version(&backup)? != version {
        return Err(io::Error::other("SQLite pre-migration backup failed validation").into());
    }
    ensure_identity(&scoped_file::open_read(path)?, identity)?;
    Ok(())
}

struct Stage {
    path: PathBuf,
    handle: Option<File>,
}

impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        let path = parent.join(format!(".mh-backup-{}", uuid::Uuid::new_v4().simple()));
        scoped_file::create_private_directory(&path)?;
        let handle = Some(open_private_directory(&path)?);
        Ok(Self { path, handle })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let Ok(identity) = scoped_file::file_identity(&handle) else {
            return;
        };
        let visible = scoped_file::open_directory(&self.path);
        if !visible.is_ok_and(|dir| ensure_identity(&dir, identity).is_ok()) {
            return;
        }
        for name in ["receipt", "snapshot.sqlite", "snapshot.sqlite-journal"] {
            let _ = scoped_file::remove_file(&self.path.join(name));
        }
        drop(handle);
        let _ = scoped_file::remove_empty_dir(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use std::{
        sync::{Arc, Barrier},
        time::{Duration, Instant},
    };

    fn legacy_database(path: &Path) -> Connection {
        let connection = Connection::open(path).unwrap();
        migrations::apply_migrations_through(&connection, migrations::LATEST_SCHEMA_VERSION - 1)
            .unwrap();
        connection
    }

    #[test]
    fn fresh_and_unchanged_databases_do_not_create_backups() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.db");
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            assert_eq!(
                store.schema_version().unwrap(),
                migrations::LATEST_SCHEMA_VERSION
            );
            assert_eq!(
                store.backup_inventory().unwrap(),
                BackupInventory::default()
            );
            assert!(!tmp.path().join("backups").exists());
        }
        let memory = Store::open_in_memory().unwrap();
        assert_eq!(
            memory.backup_inventory().unwrap(),
            BackupInventory::default()
        );
    }

    #[test]
    fn backup_contains_uncheckpointed_commits_and_excludes_an_open_transaction() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.db");
        let writer = legacy_database(&path);
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint=0;
             PRAGMA application_id=123456;
             PRAGMA user_version=456;
             CREATE TABLE wal_fixture(value TEXT);
             PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .unwrap();
        let checkpointed = std::fs::read(&path).unwrap();
        writer
            .execute("INSERT INTO wal_fixture VALUES ('committed in WAL')", [])
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), checkpointed);
        writer
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO wal_fixture VALUES ('not yet committed');")
            .unwrap();

        let canonical = mh_core::normalize_path(tmp.path())
            .unwrap()
            .join("state.db");
        let backups = Backups::for_database(&canonical).unwrap();
        let open_path = path.clone();
        let opener = std::thread::spawn(move || Store::open(&open_path));
        let started = Instant::now();
        let backup = loop {
            if let Some(backup) = backups.owned().unwrap().pop() {
                break backup;
            }
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "snapshot did not finish while a WAL writer was active"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let snapshot =
            Connection::open_with_flags(&backup.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let values: Vec<String> = snapshot
            .prepare("SELECT value FROM wal_fixture")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(values, ["committed in WAL"]);
        assert_eq!(
            migrations::schema_version(&snapshot).unwrap(),
            migrations::LATEST_SCHEMA_VERSION - 1
        );
        let application_id: i64 = snapshot
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .unwrap();
        let user_version: i64 = snapshot
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!((application_id, user_version), (123456, 456));
        writer.execute_batch("ROLLBACK").unwrap();
        let migrated = opener.join().unwrap().unwrap();
        assert_eq!(
            migrated.schema_version().unwrap(),
            migrations::LATEST_SCHEMA_VERSION
        );
        assert_eq!(migrated.backup_inventory().unwrap().count, 1);
    }

    #[test]
    fn concurrent_opens_publish_one_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.db");
        drop(legacy_database(&path));
        let barrier = Arc::new(Barrier::new(3));
        let start_open = || {
            let barrier = Arc::clone(&barrier);
            let path = path.clone();
            std::thread::spawn(move || {
                barrier.wait();
                Store::open(&path)
            })
        };
        let a = start_open();
        let b = start_open();
        barrier.wait();
        let a = a.join().unwrap();
        let b = b.join().unwrap();
        let a = a.expect("first concurrent database open failed");
        let b = b.expect("second concurrent database open failed");
        assert_eq!(
            a.schema_version().unwrap(),
            migrations::LATEST_SCHEMA_VERSION
        );
        assert_eq!(
            b.schema_version().unwrap(),
            migrations::LATEST_SCHEMA_VERSION
        );
        assert_eq!(a.backup_inventory().unwrap().count, 1);
        assert_eq!(a.backup_inventory().unwrap(), b.backup_inventory().unwrap());
    }

    #[test]
    fn failure_to_publish_a_backup_leaves_the_database_unmigrated() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.db");
        drop(legacy_database(&path));
        let before = std::fs::read(&path).unwrap();
        let obstruction = tmp.path().join("backups");
        std::fs::write(&obstruction, "do not touch").unwrap();
        let Err(error) = Store::open(&path) else {
            panic!("migration ran without a backup")
        };
        assert!(error.to_string().contains("before migration"));
        assert_eq!(std::fs::read(&obstruction).unwrap(), b"do not touch");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            migrations::schema_version(&Connection::open(&path).unwrap()).unwrap(),
            migrations::LATEST_SCHEMA_VERSION - 1
        );
    }

    #[test]
    fn rotation_preserves_unowned_files_and_runs_only_after_successful_migration() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = mh_core::normalize_path(tmp.path()).unwrap();
        let path = parent.join("state.db");
        let old = legacy_database(&path);
        let from = migrations::LATEST_SCHEMA_VERSION - 1;
        let to = migrations::LATEST_SCHEMA_VERSION;
        let backups = Backups::for_database(&path).unwrap();
        for day in 1..=5 {
            backups
                .save_at(&old, from, to, &format!("202001{day:02}T000000.000000000Z"))
                .unwrap();
        }
        let sibling = parent.join("state.sqlite");
        let sibling_db = legacy_database(&sibling);
        let sibling_backups = Backups::for_database(&sibling).unwrap();
        sibling_backups
            .save_at(&sibling_db, from, to, "20190101T000000.000000000Z")
            .unwrap();
        let other = sibling_backups.owned().unwrap().pop().unwrap().path;
        let lookalike = backups.directory.join(format!(
            "state.v{from}-to-v{to}-20180101T000000.000000000Z.sqlite"
        ));
        std::fs::copy(&other, &lookalike).unwrap();

        old.execute_batch(
            "CREATE TRIGGER reject_migration BEFORE INSERT ON schema_migrations
             BEGIN SELECT RAISE(ABORT, 'test migration failure'); END;",
        )
        .unwrap();
        drop(old);
        assert!(Store::open(&path).is_err());
        assert_eq!(backups.inventory().unwrap().count, 6);

        let old = Connection::open(&path).unwrap();
        old.execute("DROP TRIGGER reject_migration", []).unwrap();
        drop(old);
        let store = Store::open(&path).unwrap();
        let inventory = store.backup_inventory().unwrap();
        assert_eq!(inventory.count, RETAINED_BACKUPS);
        assert_eq!(sibling_backups.inventory().unwrap().count, 1);
        assert!(lookalike.is_file());
        assert!(other.is_file());
        let owned = backups.owned().unwrap();
        assert!(
            owned
                .iter()
                .all(|backup| backup.receipt.timestamp.as_str() > "20200102T000000.000000000Z")
        );
        assert_eq!(
            inventory.bytes,
            owned
                .iter()
                .map(|backup| std::fs::metadata(&backup.path).unwrap().len()
                    + std::fs::metadata(&backup.receipt_path).unwrap().len())
                .sum::<u64>()
        );
    }

    #[test]
    fn rotation_retains_the_current_snapshot_when_the_clock_moves_backward() {
        let tmp = tempfile::tempdir().unwrap();
        let path = mh_core::normalize_path(tmp.path())
            .unwrap()
            .join("state.db");
        let old = legacy_database(&path);
        let to = migrations::LATEST_SCHEMA_VERSION;
        let backups = Backups::for_database(&path).unwrap();
        for day in 1..=5 {
            backups
                .save_at(
                    &old,
                    to - 1,
                    to,
                    &format!("203001{day:02}T000000.000000000Z"),
                )
                .unwrap();
        }
        let current = backups
            .save_at(&old, to - 1, to, "20290101T000000.000000000Z")
            .unwrap();
        backups.rotate(&current).unwrap();
        let retained = backups.owned().unwrap();
        assert_eq!(retained.len(), RETAINED_BACKUPS);
        assert!(
            retained
                .iter()
                .any(|backup| backup.receipt.file_id == current.file_id)
        );
        assert!(
            retained
                .iter()
                .all(|backup| backup.receipt.timestamp != "20300101T000000.000000000Z")
        );
    }

    #[test]
    fn backup_publication_refuses_to_overwrite_an_existing_target() {
        let tmp = tempfile::tempdir().unwrap();
        let path = mh_core::normalize_path(tmp.path())
            .unwrap()
            .join("state.db");
        let old = legacy_database(&path);
        let backups = Backups::for_database(&path).unwrap();
        scoped_file::create_private_directory(&backups.directory).unwrap();
        let from = migrations::LATEST_SCHEMA_VERSION - 1;
        let to = migrations::LATEST_SCHEMA_VERSION;
        let timestamp = "20200101T000000.000000000Z";
        let target = backups
            .directory
            .join(format!("state.v{from}-to-v{to}-{timestamp}.sqlite"));
        std::fs::write(&target, b"keep existing").unwrap();
        assert!(backups.save_at(&old, from, to, timestamp).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep existing");
        assert_eq!(backups.inventory().unwrap(), BackupInventory::default());
        assert_eq!(std::fs::read_dir(&backups.directory).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn backup_directory_and_files_are_private_and_refuse_substituted_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let parent = mh_core::normalize_path(tmp.path()).unwrap();
        let configured = parent.join("configured");
        let real = parent.join("real");
        std::fs::create_dir(&real).unwrap();
        symlink(&real, &configured).unwrap();
        let path = configured.join("state.db");
        drop(legacy_database(&path));
        let outside = parent.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let backup_dir = real.join("backups");
        symlink(&outside, &backup_dir).unwrap();
        assert!(Store::open(&path).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        std::fs::remove_file(&backup_dir).unwrap();

        let store = Store::open(&path).unwrap();
        let canonical_path = real.join("state.db");
        let backups = Backups::for_database(&canonical_path).unwrap();
        let backup = backups.owned().unwrap().pop().unwrap();
        assert_eq!(
            std::fs::metadata(&backup_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for file in [&backup.path, &backup.receipt_path] {
            assert_eq!(
                std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let moved = outside.join("actual.sqlite");
        std::fs::rename(&backup.path, &moved).unwrap();
        symlink(&moved, &backup.path).unwrap();
        assert_eq!(store.backup_inventory().unwrap().count, 0);
        let published = PublishedBackup {
            path: backup.path.clone(),
            file_id: backup.receipt.file_id,
            receipt_id: backup.receipt_id,
        };
        assert!(backups.rotate(&published).is_err());
        assert!(
            std::fs::symlink_metadata(&backup.path)
                .unwrap()
                .is_symlink()
        );
        assert!(moved.exists());
    }
}
