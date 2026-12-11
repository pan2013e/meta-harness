use super::*;

/// Inspect a listener's checkout without running hooks, filters or fsmonitor
/// commands from the listener's Git configuration.
pub async fn preview_checkout_state(
    checkout: &VerifiedCheckout,
    data: &Path,
    private_git: Option<&Path>,
) -> Result<(String, Option<bool>), AcpError> {
    let identity = Identity::new(checkout).await?;
    let root = mh_core::normalize_for_create(data)?.join("worker-git");
    let private = private_git.filter(|git| {
        git.strip_prefix(&root).is_ok_and(|relative| {
            relative.components().count() == 3
                && relative
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
        }) && git.file_name() == Some(OsStr::new("private"))
    });
    let private = match private {
        Some(git) if optional_metadata(&git.join("HEAD"))?.is_some() => {
            let stage = git
                .parent()
                .ok_or_else(|| git_error("Invalid preview Git stage."))?;
            retained::identity_at(stage, Some(checkout))?;
            Some(git)
        }
        _ => None,
    };
    let head = match private {
        Some(git) => off_branch::read_head(&identity, git)?.oid,
        None => checkout.head().to_owned(),
    };
    let dirty = tokio::time::timeout(
        std::time::Duration::from_millis(350),
        preview_dirty(&identity, data, private, &head),
    )
    .await
    .ok()
    .and_then(Result::ok);
    Ok((head, dirty))
}

async fn preview_dirty(
    identity: &Identity,
    data: &Path,
    private: Option<&Path>,
    head: &str,
) -> Result<bool, AcpError> {
    let scratch = tempfile::Builder::new()
        .prefix("preview-git-")
        .tempdir_in(data)?;
    let git = scratch.path().join("git");
    init_repository(identity, &git).await?;
    let index_dir = private.unwrap_or(&identity.git_dir);
    scoped_file::replace(&git.join("HEAD"), format!("{head}\n").as_bytes())?;
    if let Some(index) = optional_metadata(&index_dir.join("index"))? {
        scoped_file::replace(&git.join("index"), &index)?;
    }
    install_exclude(
        &git,
        optional_metadata(&identity.common.join("info/exclude"))?,
    )
    .await?;
    let mut command = view_command(
        identity,
        &git,
        &[
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
        ],
    );
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    if let Some(private) = private {
        command.env("GIT_OBJECT_DIRECTORY", private.join("objects"));
    }
    Ok(!checked_output(super::super::wait_for_git(command, false).await?)?.is_empty())
}

pub async fn preview_unmanaged_head(cwd: &Path) -> Option<String> {
    let mut command = trusted_git();
    command
        .current_dir(cwd)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args(["rev-parse", "--verify", "HEAD"]);
    let oid = String::from_utf8(
        checked_output(super::super::wait_for_git(command, false).await.ok()?).ok()?,
    )
    .ok()?;
    let oid = oid.trim();
    (matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| oid.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[tokio::test]
    async fn reads_the_listener_private_head_and_checks_the_index_without_running_filters() {
        let temp = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(temp.path()).unwrap();
        let repo = root.join("repo");
        let data = root.join("data");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo).await.unwrap();
        let workspace = create_session_integration_worktree(&repo, "preview")
            .await
            .unwrap();
        let checkout = verify_managed_checkout(&repo, &workspace.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&checkout, &data, "turn_preview", None)
            .await
            .unwrap();
        let git = stage.root.join("private");
        stage.configure_author("codex", false).await.unwrap();
        std::fs::write(workspace.path.join(".gitattributes"), "demo filter=probe\n").unwrap();
        std::fs::write(workspace.path.join("demo"), "one").unwrap();
        text(view_command(
            &stage.identity,
            &git,
            &["add", "--", "demo", ".gitattributes"],
        ))
        .await
        .unwrap();
        text(view_command(
            &stage.identity,
            &git,
            &["commit", "-m", "Private demo"],
        ))
        .await
        .unwrap();
        let private_head = off_branch::read_head(&stage.identity, &git).unwrap().oid;
        assert_ne!(private_head, checkout.head());
        assert_eq!(
            preview_checkout_state(&checkout, &data, Some(&git))
                .await
                .unwrap(),
            (private_head.clone(), Some(false)),
        );

        text(view_command(
            &stage.identity,
            &git,
            &[
                "config",
                "filter.probe.clean",
                "touch preview-filter-ran && cat",
            ],
        ))
        .await
        .unwrap();
        std::fs::write(workspace.path.join("demo"), "two changed").unwrap();
        assert_eq!(
            preview_checkout_state(&checkout, &data, Some(&git))
                .await
                .unwrap(),
            (private_head, Some(true)),
        );
        assert!(!workspace.path.join("preview-filter-ran").exists());
        assert_eq!(
            preview_unmanaged_head(&workspace.path).await.as_deref(),
            Some(checkout.head())
        );
    }
}
