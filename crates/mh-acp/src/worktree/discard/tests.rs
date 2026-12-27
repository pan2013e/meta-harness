use super::super::{DiscardFixture, commit_worktree_with_message};
use std::fs;

#[tokio::test]
async fn discard_refuses_hidden_edits_even_after_refresh() {
    for flag in ["assume-unchanged", "skip-worktree"] {
        let fixture = DiscardFixture::new("discard-hidden", &[("file.txt", "base")]).await;
        let file = fixture.path("file.txt");
        fs::write(&file, "committed").unwrap();
        fixture.commit().await;
        for staged in [false, true] {
            if staged {
                fs::write(&file, "staged").unwrap();
                fixture.git(&["add", "file.txt"]).await;
            }
            fixture
                .git(&["update-index", &format!("--{flag}"), "file.txt"])
                .await;
            fs::write(&file, "local edit").unwrap();
            let reviewed = fixture.reviewed("file.txt").await;
            let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
            assert!(error.contains(flag), "{error}");
            assert_eq!(fixture.read("file.txt"), "local edit");
            assert_eq!(
                fixture.git(&["show", ":file.txt"]).await,
                if staged { "staged" } else { "committed" }
            );
            fixture
                .git(&["update-index", &format!("--no-{flag}"), "file.txt"])
                .await;
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discard_reports_a_save_through_the_previous_file_handle() {
    use std::io::Write;
    let fixture = DiscardFixture::new("discard-handle", &[("docs/file.txt", "base")]).await;
    let file = fixture.path("docs/file.txt");
    fs::write(&file, "reviewed").unwrap();
    fixture.commit().await;
    let reviewed = fixture.reviewed("docs/file.txt").await;
    fixture
        .git(&["config", "core.filesRefLockTimeout", "30000"])
        .await;
    let lock = fixture.lock_branch().await;
    let mut writer = fs::OpenOptions::new().write(true).open(&file).unwrap();
    let editor = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !fs::read_to_string(&file).is_ok_and(|text| text == "base") {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        writer.write_all(b"late editor save").unwrap();
        fs::remove_file(lock).unwrap();
    });
    let result = fixture.discard(&reviewed).await.unwrap();
    editor.join().unwrap();
    assert!(result.commit.is_some());
    let warning = result.warning.unwrap();
    assert!(warning.message.contains(&warning.path));
    assert!(warning.path.starts_with("docs/.mh-discard-"));
    assert_eq!(fixture.read(&warning.path), "late editor save");
    assert_eq!(fixture.read("docs/file.txt"), "base");
}

#[tokio::test]
async fn discard_recovery_files_stay_local_in_bulk_commits() {
    let fixture = DiscardFixture::new("discard-local", &[("docs/file.txt", "base")]).await;
    let paths = [
        super::temporary_name("top"),
        super::temporary_name("docs/file.txt"),
    ];
    for path in &paths {
        assert!(super::is_recovery_path(path));
        fs::write(fixture.path(path), "recovery").unwrap();
    }
    let commit = commit_worktree_with_message(&fixture.checkout.path, "Nothing else")
        .await
        .unwrap();
    assert!(commit.is_none());
    fs::write(fixture.path("docs/file.txt"), "change").unwrap();
    fs::write(fixture.path(".mh-discard-notes"), "ordinary file").unwrap();
    fixture.commit().await;
    assert_eq!(
        fixture.git(&["ls-tree", "-r", "--name-only", "HEAD"]).await,
        ".mh-discard-notes\ndocs/file.txt"
    );
    for path in paths {
        assert_eq!(fixture.read(&path), "recovery");
    }
}
