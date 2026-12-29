use async_trait::async_trait;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use mh_vfs::{
    BlobId, EntryKind, LocalGitSource, RamTreeManifest, RelPath, TreeSource, VfsError,
    VirtualWorkspace,
};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};
use tokio::process::Command;

async fn git(root: &Path, args: &[&str]) -> String {
    let program = which::which("git").unwrap();
    let mut command = Command::new(program);
    prepare_isolated_command(&mut command);
    let child = command
        .current_dir(root)
        .kill_on_drop(true)
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@local"])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _tree = ProcessTreeGuard::attach(&child);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn path(value: &str) -> RelPath {
    RelPath::try_from(value.to_owned()).unwrap()
}

struct LazyFixture {
    fetches: AtomicUsize,
}

#[async_trait]
impl TreeSource for LazyFixture {
    async fn head_revision(&self) -> Result<String, VfsError> {
        Ok("initial".into())
    }
    async fn load_manifest(&self, _: &str) -> Result<RamTreeManifest, VfsError> {
        RamTreeManifest::new([(
            path("tracked.txt"),
            mh_vfs::Entry::new(
                EntryKind::File,
                0o644,
                8,
                Some(BlobId::try_from("a".repeat(40))?),
            ),
        )])
    }
    async fn fetch_blob(&self, _: &BlobId) -> Result<Vec<u8>, VfsError> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        Ok(b"original".to_vec())
    }
}

#[tokio::test]
async fn truncation_and_explicit_timestamps_need_no_blob_download() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let upper = temp.path().join("upper");
    let source = Arc::new(LazyFixture {
        fetches: AtomicUsize::new(0),
    });
    let view = VirtualWorkspace::open(source.clone(), "initial", &data, &upper)
        .await
        .unwrap();
    let file = path("tracked.txt");
    let original = view.lookup(&file).unwrap();
    assert!(original.modified() > UNIX_EPOCH);
    assert!(original.changed() > UNIX_EPOCH);

    let modified = UNIX_EPOCH - Duration::from_millis(1_230);
    let accessed = UNIX_EPOCH + Duration::from_millis(7_890);
    let touched = view
        .set_times(&file, Some(accessed), Some(modified))
        .await
        .unwrap();
    assert_eq!(touched.accessed(), accessed);
    assert_eq!(touched.modified(), modified);
    assert!(touched.changed() >= original.changed());
    assert!(view.dirty_paths().is_empty());
    assert_eq!(source.fetches.load(Ordering::Relaxed), 0);
    view.advance("updated", &[]).await.unwrap();
    assert_eq!(view.revision(), "updated");
    assert_eq!(view.lookup(&file).unwrap().modified(), modified);

    let truncated = view.setattr(&file, None, Some(0)).await.unwrap();
    assert_eq!(truncated.size, 0);
    assert_eq!(truncated.accessed(), accessed);
    assert!(truncated.modified() > UNIX_EPOCH);
    assert_eq!(view.read(&file, 0, 100).await.unwrap(), b"");
    assert_eq!(source.fetches.load(Ordering::Relaxed), 0);
    let new_stamp = view.set_times(&file, None, Some(modified)).await.unwrap();
    drop(view);
    let reopened = VirtualWorkspace::open(source, "updated", &data, &upper)
        .await
        .unwrap();
    assert_eq!(reopened.lookup(&file).unwrap().modified(), modified);
    assert_eq!(
        reopened.lookup(&file).unwrap().changed(),
        new_stamp.changed()
    );
}

#[tokio::test]
async fn streaming_a_new_file_never_replaces_an_existing_entry() {
    let temp = tempfile::tempdir().unwrap();
    let source = Arc::new(LazyFixture {
        fetches: AtomicUsize::new(0),
    });
    let view = VirtualWorkspace::open(
        source,
        "initial",
        &temp.path().join("data"),
        &temp.path().join("upper"),
    )
    .await
    .unwrap();
    let input = temp.path().join("input");
    fs::write(&input, b"reviewed").unwrap();
    let target = path("held");
    view.create_file_from(&target, fs::File::open(&input).unwrap())
        .await
        .unwrap();
    fs::write(&input, b"new").unwrap();
    assert!(
        matches!(view.create_file_from(&target, fs::File::open(&input).unwrap()).await,
        Err(VfsError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(view.read(&target, 0, 32).await.unwrap(), b"reviewed");
    let link = path("link");
    view.create(&link, EntryKind::Symlink, 0o777, b"held")
        .await
        .unwrap();
    assert!(
        view.create_file_from(&link, fs::File::open(&input).unwrap())
            .await
            .is_err()
    );
    assert_eq!(view.readlink(&link).await.unwrap(), b"held");
}

#[tokio::test]
async fn frees_displaced_data_and_only_tracks_deletions_that_can_reach_git_or_ssh() {
    let temp = tempfile::tempdir().unwrap();
    let upper = temp.path().join("upper");
    let source = Arc::new(LazyFixture {
        fetches: AtomicUsize::new(0),
    });
    let view = VirtualWorkspace::open(source, "initial", &temp.path().join("data"), &upper)
        .await
        .unwrap();
    let first = path("first");
    let second = path("second");
    let cursor = view.change_cursor();
    view.create(&first, EntryKind::File, 0o644, b"first")
        .await
        .unwrap();
    view.create(&second, EntryKind::File, 0o644, b"second")
        .await
        .unwrap();
    assert_eq!(fs::read_dir(upper.join("files")).unwrap().count(), 2);
    view.rename(&first, &second, true).await.unwrap();
    assert_eq!(view.read(&second, 0, 50).await.unwrap(), b"first");
    assert_eq!(fs::read_dir(upper.join("files")).unwrap().count(), 1);
    view.remove(&second, false).await.unwrap();
    assert_eq!(fs::read_dir(upper.join("files")).unwrap().count(), 0);
    assert!(view.dirty_paths().is_empty());
    assert_eq!(
        view.changes_since(&cursor).unwrap(),
        [second.clone(), first.clone()]
    );

    view.create(&first, EntryKind::File, 0o644, b"sent remotely")
        .await
        .unwrap();
    view.mark_synced(&first, true).await.unwrap();
    assert_eq!(view.synced_paths(), std::slice::from_ref(&first));
    view.remove(&first, false).await.unwrap();
    assert_eq!(view.dirty_paths(), std::slice::from_ref(&first));
    assert!(view.lookup(&first).is_err());
    view.mark_synced(&first, false).await.unwrap();
    assert!(view.dirty_paths().is_empty());
    assert!(view.synced_paths().is_empty());

    // The transfer can finish after a local delete has already removed the record.
    view.mark_synced(&second, true).await.unwrap();
    assert_eq!(view.dirty_paths(), std::slice::from_ref(&second));
    view.mark_synced(&second, false).await.unwrap();
    assert!(view.dirty_paths().is_empty());
    let tracked = path("tracked.txt");
    view.remove(&tracked, false).await.unwrap();
    assert_eq!(view.dirty_paths(), [tracked]);
}

#[tokio::test]
async fn advancing_only_compares_executable_mode_when_git_tracks_it() {
    let temp = tempfile::tempdir().unwrap();
    let source = Arc::new(LazyFixture {
        fetches: AtomicUsize::new(0),
    });
    let view = VirtualWorkspace::open(
        source,
        "initial",
        &temp.path().join("data"),
        &temp.path().join("upper"),
    )
    .await
    .unwrap();
    let file = path("tracked.txt");
    let paths = std::slice::from_ref(&file);
    view.setattr(&file, Some(0o755), None).await.unwrap();
    view.advance("one", paths).await.unwrap();
    assert_eq!(view.dirty_paths(), paths);
    view.advance_with_filemode("two", paths, false)
        .await
        .unwrap();
    assert!(view.dirty_paths().is_empty());
    assert_eq!(view.read(&file, 0, 100).await.unwrap(), b"original");
}

struct Counting {
    source: LocalGitSource,
    fetches: AtomicUsize,
}

#[async_trait]
impl TreeSource for Counting {
    async fn head_revision(&self) -> Result<String, VfsError> {
        self.source.head_revision().await
    }
    async fn load_manifest(&self, revision: &str) -> Result<RamTreeManifest, VfsError> {
        self.source.load_manifest(revision).await
    }
    async fn fetch_blob(&self, oid: &BlobId) -> Result<Vec<u8>, VfsError> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        self.source.fetch_blob(oid).await
    }
}

#[tokio::test]
async fn deduplicates_local_git_blobs_and_maintains_overlay_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir_all(root.join("nested/dir")).unwrap();
    std::fs::write(root.join("nested/dir/tracked.txt"), "baseline").unwrap();
    std::fs::create_dir(root.join("fixture-cache")).unwrap();
    std::fs::write(root.join("fixture-cache/dependency.txt"), "seed data").unwrap();
    std::fs::write(root.join(".gitignore"), "/fixture-cache\n").unwrap();
    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "outside the project").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("fixture-cache/escape")).unwrap();
    }
    git(&root, &["init"]).await;
    git(&root, &["add", "--all"]).await;
    git(&root, &["commit", "-m", "seed"]).await;
    let source = Arc::new(Counting {
        source: LocalGitSource::new(&root).unwrap(),
        fetches: AtomicUsize::new(0),
    });
    let revision = source.head_revision().await.unwrap();
    let data = temp.path().join("cache-data");
    let seed_dirs = ["fixture-cache".to_owned()];
    let mut views = Vec::new();
    for i in 0..5 {
        let source: Arc<dyn TreeSource> = source.clone();
        views.push(
            VirtualWorkspace::open_with_seeds(
                source,
                &revision,
                &data,
                &temp.path().join(format!("upper-{i}")),
                (i == 0).then_some((root.as_path(), seed_dirs.as_slice())),
            )
            .await
            .unwrap(),
        );
    }
    for view in &views {
        assert_eq!(view.readdir(&path("nested")).unwrap(), [path("nested/dir")]);
        assert_eq!(
            view.lookup(&path("nested/dir/tracked.txt")).unwrap().kind,
            EntryKind::File
        );
        assert_eq!(
            view.read(&path("nested/dir/tracked.txt"), 0, 100)
                .await
                .unwrap(),
            b"baseline"
        );
    }
    assert_eq!(source.fetches.load(Ordering::Relaxed), 1);
    let view = &views[0];
    assert_eq!(
        view.read(&path("fixture-cache/dependency.txt"), 0, 100)
            .await
            .unwrap(),
        b"seed data"
    );
    assert!(view.lookup(&path("fixture-cache/escape")).is_err());
    view.write(&path("fixture-cache/dependency.txt"), 0, b"copy")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join("fixture-cache/dependency.txt")).unwrap(),
        b"seed data"
    );
    let initial = view.fsmonitor_v2("");
    let cursor = std::str::from_utf8(initial.split(|&byte| byte == 0).next().unwrap()).unwrap();
    view.rename(&path("nested/dir"), &path("moved"), true)
        .await
        .unwrap();
    assert!(view.lookup(&path("nested/dir/tracked.txt")).is_err());
    view.write(&path("moved/tracked.txt"), 0, b"edited")
        .await
        .unwrap();
    view.setattr(&path("moved/tracked.txt"), Some(0o755), Some(6))
        .await
        .unwrap();
    assert_eq!(
        view.read(&path("moved/tracked.txt"), 0, 100).await.unwrap(),
        b"edited"
    );
    assert_eq!(view.lookup(&path("moved/tracked.txt")).unwrap().mode, 0o755);
    assert_eq!(
        views[1]
            .read(&path("nested/dir/tracked.txt"), 0, 100)
            .await
            .unwrap(),
        b"baseline"
    );
    view.remove(&path("moved/tracked.txt"), false)
        .await
        .unwrap();
    assert!(view.readdir(&path("moved")).unwrap().is_empty());
    view.create(&path(".git"), EntryKind::Directory, 0o755, &[])
        .await
        .unwrap();
    view.create(
        &path(".git/index.lock"),
        EntryKind::File,
        0o644,
        b"index bytes",
    )
    .await
    .unwrap();
    view.rename(&path(".git/index.lock"), &path(".git/index"), true)
        .await
        .unwrap();
    assert_eq!(
        view.read(&path(".git/index"), 0, 100).await.unwrap(),
        b"index bytes"
    );
    assert!(!view.dirty_paths().contains(&path(".git/index")));
    let changes = view.fsmonitor_v2(cursor);
    assert!(
        changes
            .split(|&byte| byte == 0)
            .any(|entry| entry == b"moved/tracked.txt")
    );
    assert!(
        !changes
            .windows(b".git/index".len())
            .any(|entry| entry == b".git/index")
    );
    let entries = std::fs::read_dir(data.join("cache/blobs"))
        .unwrap()
        .map(|entry| std::fs::read_dir(entry.unwrap().path()).unwrap().count())
        .sum::<usize>();
    assert_eq!(entries, 1);
    assert!(!mh_vfs::BlobCache::clear_unpinned(&data).unwrap());
    drop(views);
    assert!(mh_vfs::BlobCache::clear_unpinned(&data).unwrap());
}
