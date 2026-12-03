use async_trait::async_trait;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use mh_vfs::{
    BlobId, EntryKind, LocalGitSource, RamTreeManifest, RelPath, TreeSource, VfsError,
    VirtualWorkspace,
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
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
