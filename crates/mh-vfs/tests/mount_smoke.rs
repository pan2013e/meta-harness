use mh_vfs::{
    BlobId, Entry, EntryKind, MountedWorkspace, RamTreeManifest, RelPath, TreeSource, VfsError,
    VirtualWorkspace, probe_vfs_driver,
};
use std::sync::Arc;

struct Fixture;

#[async_trait::async_trait]
impl TreeSource for Fixture {
    async fn head_revision(&self) -> Result<String, VfsError> {
        Ok("fixture".into())
    }
    async fn load_manifest(&self, _: &str) -> Result<RamTreeManifest, VfsError> {
        RamTreeManifest::new([(
            RelPath::try_from("seed.txt".to_owned())?,
            Entry {
                kind: EntryKind::File,
                mode: 0o644,
                size: 6,
                blob: Some(BlobId::try_from("a".repeat(40))?),
                seed_file: None,
                seed_link: None,
            },
        )])
    }
    async fn fetch_blob(&self, _: &BlobId) -> Result<Vec<u8>, VfsError> {
        Ok(b"before".to_vec())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn mounted_workspace_serves_real_file_operations_or_reports_the_missing_driver() {
    let result = probe_vfs_driver();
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
    if !result.available {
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
        assert_eq!(std::fs::read(inside.join("seed.txt")).unwrap(), b"before");
        std::fs::write(inside.join("seed.txt"), b"after").unwrap();
        std::fs::create_dir(inside.join("nested")).unwrap();
        std::fs::rename(inside.join("seed.txt"), inside.join("nested/renamed.txt")).unwrap();
        assert_eq!(
            std::fs::read(inside.join("nested/renamed.txt")).unwrap(),
            b"after"
        );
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
}
