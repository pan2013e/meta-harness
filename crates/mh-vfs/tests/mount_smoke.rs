use mh_vfs::{
    BlobId, Entry, EntryKind, MountedWorkspace, RamTreeManifest, RelPath, TreeSource, VfsError,
    VirtualWorkspace, probe_vfs_driver,
};
use std::{
    fs::{self, FileTimes},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

struct Fixture;

#[async_trait::async_trait]
impl TreeSource for Fixture {
    async fn head_revision(&self) -> Result<String, VfsError> {
        Ok("fixture".into())
    }
    async fn load_manifest(&self, _: &str) -> Result<RamTreeManifest, VfsError> {
        RamTreeManifest::new([(
            RelPath::try_from("seed.txt".to_owned())?,
            Entry::new(
                EntryKind::File,
                0o644,
                6,
                Some(BlobId::try_from("a".repeat(40))?),
            ),
        )])
    }
    async fn fetch_blob(&self, _: &BlobId) -> Result<Vec<u8>, VfsError> {
        Ok(b"before".to_vec())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn mounted_workspace_serves_real_file_operations_or_reports_the_missing_driver() {
    let result = probe_vfs_driver();
    eprintln!("{}: {}", result.driver, result.detail);
    let available = result.available_for_test().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("mounted");
    std::fs::create_dir(&target).unwrap();
    let workspace = Arc::new(
        VirtualWorkspace::open(
            Arc::new(Fixture),
            "fixture",
            &temp.path().join("data"),
            &temp.path().join("upper"),
        )
        .await
        .unwrap(),
    );
    if !available {
        assert!(!result.detail.is_empty());
        assert!(matches!(
            MountedWorkspace::mount(workspace, &target).await,
            Err(VfsError::Unavailable(_))
        ));
        return;
    }
    let mount = MountedWorkspace::mount(Arc::clone(&workspace), &target)
        .await
        .unwrap();
    let inside = target.clone();
    tokio::task::spawn_blocking(move || {
        let path = inside.join("seed.txt");
        assert_eq!(fs::read(&path).unwrap(), b"before");
        assert!(fs::metadata(&path).unwrap().modified().unwrap() > UNIX_EPOCH);
        let accessed = UNIX_EPOCH + Duration::from_secs(946_684_800);
        let modified = accessed + Duration::from_secs(60);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_times(
            FileTimes::new()
                .set_accessed(accessed)
                .set_modified(modified),
        )
        .unwrap();
        drop(file);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        fs::write(&path, b"after").unwrap();
        let before = fs::metadata(&path).unwrap();
        assert!(before.modified().unwrap() > modified);
        fs::create_dir(inside.join("nested")).unwrap();
        let renamed = inside.join("nested/renamed.txt");
        fs::rename(&path, &renamed).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let after = fs::metadata(&renamed).unwrap();
            assert_ne!(before.ino(), 0);
            assert_eq!(before.ino(), after.ino());
            assert!(after.ctime() >= before.ctime());
        }
        assert_eq!(fs::read(renamed).unwrap(), b"after");
    })
    .await
    .unwrap();
    assert!(
        workspace
            .dirty_paths()
            .contains(&RelPath::try_from("nested/renamed.txt".to_owned()).unwrap())
    );
    mount.unmount().await.unwrap();
    assert!(!target.join("nested").exists());
    assert!(target.is_dir());
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn windows_restores_git_backing_after_mount_failure_unmount_and_drop() {
    let result = probe_vfs_driver();
    eprintln!("{}: {}", result.driver, result.detail);
    if !result.available_for_test().unwrap() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let target = root.join("git-backed");
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    run_git(&project, &["init", "-q"]).await;
    run_git(
        &project,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@local",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    )
    .await;
    run_git(
        &project,
        &[
            "worktree",
            "add",
            "--no-checkout",
            "--detach",
            target.to_str().unwrap(),
        ],
    )
    .await;
    let pointer = fs::read(target.join(".git")).unwrap();
    fs::write(target.join("preexisting"), b"keep").unwrap();
    let overlay = Arc::new(
        VirtualWorkspace::open(
            Arc::new(Fixture),
            "fixture",
            &root.join("data"),
            &root.join("upper"),
        )
        .await
        .unwrap(),
    );
    overlay
        .create(
            &RelPath::try_from(".git".to_owned()).unwrap(),
            EntryKind::File,
            0o644,
            &pointer,
        )
        .await
        .unwrap();

    assert!(
        MountedWorkspace::mount_git_worktree(Arc::clone(&overlay), &target)
            .await
            .is_err()
    );
    assert_eq!(fs::read(target.join(".git")).unwrap(), pointer);
    assert_eq!(fs::read(target.join("preexisting")).unwrap(), b"keep");
    fs::remove_file(target.join("preexisting")).unwrap();

    let mount = MountedWorkspace::mount_git_worktree(Arc::clone(&overlay), &target)
        .await
        .unwrap();
    let path = target.clone();
    let expected = pointer.clone();
    tokio::task::spawn_blocking(move || {
        assert_eq!(fs::read(path.join(".git")).unwrap(), expected);
        assert_eq!(fs::read(path.join("seed.txt")).unwrap(), b"before");
    })
    .await
    .unwrap();
    run_git(&target, &["rev-parse", "--resolve-git-dir", ".git"]).await;
    run_git(&target, &["rev-parse", "--show-toplevel"]).await;
    mount.unmount().await.unwrap();
    assert_eq!(fs::read(target.join(".git")).unwrap(), pointer);
    assert!(!target.join("seed.txt").exists());

    let mount = MountedWorkspace::mount_git_worktree(overlay, &target)
        .await
        .unwrap();
    drop(mount);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !target.join("seed.txt").exists()
                && fs::read(target.join(".git")).is_ok_and(|file| file == pointer)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[cfg(windows)]
async fn run_git(root: &std::path::Path, args: &[&str]) {
    use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
    let mut command = tokio::process::Command::new(which::which("git").unwrap());
    prepare_isolated_command(&mut command);
    let child = command
        .arg("-C")
        .arg(root)
        .args(args)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _tree = ProcessTreeGuard::attach(&child);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
