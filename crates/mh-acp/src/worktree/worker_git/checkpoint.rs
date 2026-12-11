use super::*;

const FINGERPRINT_FILE: &str = "worktree-recovery.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeFingerprint {
    head: String,
    index: String,
    worktree: String,
}

impl WorktreeFingerprint {
    pub async fn capture(verified: &VerifiedCheckout) -> Result<Option<Self>, AcpError> {
        if retained::operation_pending(verified.git_dir())? {
            return Ok(None);
        }
        let (identity, scratch) = super::snapshot::public_snapshot(verified).await?;
        let git = scratch.path().join("git");
        fingerprint(&identity, &git).await
    }
}

async fn fingerprint(
    identity: &Identity,
    git: &Path,
) -> Result<Option<WorktreeFingerprint>, AcpError> {
    let head_tree = text(view_command(
        identity,
        git,
        &["rev-parse", &format!("{}^{{tree}}", identity.base)],
    ))
    .await?;
    let index = text(view_command(identity, git, &["write-tree"])).await?;
    text(view_command(identity, git, &["add", "-A"])).await?;
    let worktree = text(view_command(identity, git, &["write-tree"])).await?;
    Ok(
        (index != head_tree || worktree != head_tree).then(|| WorktreeFingerprint {
            head: identity.base.clone(),
            index,
            worktree,
        }),
    )
}

impl WorkerGitStage {
    pub async fn remember_worktree(&self, checkout: &VerifiedCheckout) -> Result<(), AcpError> {
        check_public_base(&self.identity, checkout)?;
        if optional_metadata(&self.identity.git_dir.join("index"))? != self.original_index {
            return Ok(());
        }
        if let Some(value) = WorktreeFingerprint::capture(checkout).await? {
            let path = self.root.join(FINGERPRINT_FILE);
            blocking(move || Ok(scoped_file::replace(&path, &serde_json::to_vec(&value)?)?))
                .await?;
        }
        Ok(())
    }
}

pub(super) fn has_worktree_fingerprint(stage: &Path) -> Result<bool, AcpError> {
    Ok(optional_metadata(&stage.join(FINGERPRINT_FILE))?.is_some())
}

pub async fn matching_worktree_recovery(
    checkout: &VerifiedCheckout,
    data: &Path,
    recency: impl Fn(&str) -> Option<i64>,
) -> Result<Option<(String, WorktreeFingerprint)>, AcpError> {
    let mut previous = Vec::new();
    for stage in retained::pending_stages(checkout, data)? {
        let turn = retained::stage_id(&stage)?;
        if let Some(started_at) = recency(turn)
            && let Some(bytes) = optional_metadata(&stage.join(FINGERPRINT_FILE))?
        {
            let recorded: WorktreeFingerprint = serde_json::from_slice(&bytes)?;
            if recorded.head == checkout.head() {
                previous.push((started_at, turn.to_owned(), recorded));
            }
        }
    }
    if previous.is_empty() {
        return Ok(None);
    }
    previous.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let current = WorktreeFingerprint::capture(checkout).await?;
    Ok(previous.into_iter().find_map(|(_, turn, recorded)| {
        (current.as_ref() == Some(&recorded)).then_some((turn, recorded))
    }))
}

pub async fn prepare_worktree_checkpoint(
    checkout: &VerifiedCheckout,
    data: &Path,
    stage_id: &str,
    expected: &WorktreeFingerprint,
    message: &str,
) -> Result<Option<PreparedWorkerGitPublication>, AcpError> {
    if checkout.head() != expected.head || retained::operation_pending(checkout.git_dir())? {
        return Ok(None);
    }
    let stage = WorkerGitStage::prepare(checkout, data, stage_id, None).await?;
    let sealed = stage.seal().await?;
    if fingerprint(&stage.identity, &sealed.git_dir)
        .await?
        .as_ref()
        != Some(expected)
    {
        remove_stage_dir(&stage.root)?;
        return Ok(None);
    }
    if expected.index != expected.worktree {
        let index = sealed.git_dir.join("index");
        if let Some(original) = &stage.original_index {
            scoped_file::replace(&index, original)?;
        }
        sealed
            .commit_staged("checkpoint: preserve staged workspace changes")
            .await?;
        text(view_command(
            &stage.identity,
            &sealed.git_dir,
            &["add", "-A"],
        ))
        .await?;
        let worktree = text(view_command(
            &stage.identity,
            &sealed.git_dir,
            &["write-tree"],
        ))
        .await?;
        if worktree != expected.worktree {
            remove_stage_dir(&stage.root)?;
            return Ok(None);
        }
    }
    sealed.commit_staged(message).await?;
    sealed.prepare_publication(checkout).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[tokio::test]
    async fn checkpoints_only_the_recorded_failed_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let project = root.join("repo");
        let data = root.join("data");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "checkpoint")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let failed = WorkerGitStage::prepare(&verified, &data, "turn_failed", None)
            .await
            .unwrap();
        let doc = checkout.path.join("draft.txt");
        std::fs::write(&doc, "recover this").unwrap();
        failed.remember_worktree(&verified).await.unwrap();
        let (turn, fingerprint) = matching_worktree_recovery(&verified, &data, |_| Some(0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(turn, "turn_failed");
        assert!(
            matching_worktree_recovery(&verified, &data, |_| None)
                .await
                .unwrap()
                .is_none()
        );

        std::fs::write(&doc, "newer edits!").unwrap();
        assert!(
            prepare_worktree_checkpoint(
                &verified,
                &data,
                "check-stale",
                &fingerprint,
                "Stale checkpoint"
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            matching_worktree_recovery(&verified, &data, |_| Some(0))
                .await
                .unwrap()
                .is_none()
        );
        std::fs::write(&doc, "recover this").unwrap();
        let prepared = prepare_worktree_checkpoint(
            &verified,
            &data,
            "check-recover",
            &fingerprint,
            "Recovered work from turn turn_failed",
        )
        .await
        .unwrap()
        .unwrap();
        let hash = prepared.candidate().to_owned();
        prepared.publish(&verified).await.unwrap();
        assert_eq!(
            text(common_command(
                &failed.identity,
                &["log", "-1", "--format=%s", &hash]
            ))
            .await
            .unwrap(),
            "Recovered work from turn turn_failed"
        );
        assert_eq!(
            text(common_command(
                &failed.identity,
                &["show", &format!("{hash}:draft.txt")]
            ))
            .await
            .unwrap(),
            "recover this"
        );
    }
}
