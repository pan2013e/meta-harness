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
    // Refuse a partial checkpoint. Both the offer and acceptance inspect the
    // original flags before git add can silently ignore a working tree edit.
    let flags = checked_output(
        view_command(identity, git, &["ls-files", "-v", "-z"])
            .output()
            .await?,
    )?;
    if flags.split(|b| *b == 0).any(|entry| {
        entry
            .first()
            .is_some_and(|tag| *tag == b'S' || tag.is_ascii_lowercase())
    }) {
        // This also makes a stale explicit offer fail its fingerprint check.
        return Ok(None);
    }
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
    let mut current = None;
    for stage in retained::stage_paths(&checkout_stage_root(checkout, data)?)? {
        let turn = retained::stage_id(&stage)?;
        if let Some(started_at) = recency(turn)
            && !retained::published_without_recovery(&stage)?
            && let Some(bytes) = optional_metadata(&stage.join(FINGERPRINT_FILE))?
        {
            let recorded: WorktreeFingerprint = serde_json::from_slice(&bytes)?;
            let matches = if recorded.head == checkout.head() {
                let observed = match &current {
                    Some(observed) => observed,
                    None => current.insert(WorktreeFingerprint::capture(checkout).await?),
                };
                if observed.is_none() {
                    continue;
                }
                observed.as_ref() == Some(&recorded)
            } else {
                false
            };
            if matches {
                previous.push((started_at, turn.to_owned(), recorded));
            } else if let Ok(identity) = retained::identity_at(&stage, Some(checkout)) {
                retire_fingerprint(&stage, &identity)?;
            }
        }
    }
    Ok(previous
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, turn, recorded)| (turn, recorded)))
}

/// The stage is disposable until publication may have changed a public ref or index.
pub(super) struct CheckpointCleanup {
    path: PathBuf,
    pub(super) armed: bool,
}

impl Drop for CheckpointCleanup {
    fn drop(&mut self) {
        if self.armed
            && self.path.exists()
            && let Err(error) =
                release_journal_keep(&self.path).and_then(|()| Ok(remove_stage_dir(&self.path)?))
        {
            tracing::warn!(%error, "Could not remove an abandoned workspace checkpoint");
        }
    }
}

/// Called after the failed turn's worker scope has stopped and its checkpoint
/// has published. Stages with their own commits or index remain available.
pub fn remove_consumed_worktree_stage(
    checkout: &VerifiedCheckout,
    data: &Path,
    turn: &str,
) -> Result<(), AcpError> {
    let stage = checkout_stage_root(checkout, data)?.join(valid_id(turn)?);
    if retained::published_without_recovery(&stage)?
        && retained::identity_at(&stage, Some(checkout)).is_ok()
        && retained::stage_is_empty(&stage, Some(checkout)).unwrap_or(false)
    {
        remove_stage_dir(&stage)?;
    }
    Ok(())
}

pub(super) fn retire_fingerprint(stage: &Path, identity: &Identity) -> Result<(), AcpError> {
    if has_worktree_fingerprint(stage)? {
        if handoff::available_recorded_handoff(identity, stage)?.is_none()
            && retained::stage_is_empty(stage, None).unwrap_or(false)
            && retained::identity_at(stage, None)
                .is_ok_and(|previous| same_checkout(&previous, identity))
        {
            // Keep private files available to a persistent worker until its
            // supervisor cleans them up. The stage is no longer recoverable.
            scoped_file::replace(&stage.join("published"), identity.base.as_bytes())?;
        }
        remove_file_if_present(&stage.join(FINGERPRINT_FILE))?;
    }
    Ok(())
}

pub async fn prepare_worktree_checkpoint(
    checkout: &VerifiedCheckout,
    data: &Path,
    stage_id: &str,
    expected: &WorktreeFingerprint,
    message: &str,
    author: Option<(&str, bool)>,
) -> Result<Option<PreparedWorkerGitPublication>, AcpError> {
    if checkout.head() != expected.head || retained::operation_pending(checkout.git_dir())? {
        return Ok(None);
    }
    let path = checkout_stage_root(checkout, data)?.join(valid_id(stage_id)?);
    if path.try_exists()? {
        return Err(git_error(
            "The workspace checkpoint already has a Git stage.",
        ));
    }
    let cleanup = CheckpointCleanup { path, armed: true };
    let stage = WorkerGitStage::prepare(checkout, data, stage_id, None).await?;
    if let Some((handle, use_user)) = author {
        stage.configure_author(handle, use_user).await?;
    }
    let sealed = stage.seal().await?;
    if fingerprint(&stage.identity, &sealed.git_dir)
        .await?
        .as_ref()
        != Some(expected)
    {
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
            return Ok(None);
        }
    }
    sealed.commit_staged(message).await?;
    let prepared = sealed.prepare_with_cleanup(checkout, Some(cleanup)).await?;
    Ok(Some(prepared))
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
        let (identity, scratch) = snapshot::public_snapshot(&verified).await.unwrap();
        let git = scratch.path().join("git");
        std::fs::write(checkout.path.join("hidden"), "before").unwrap();
        text(view_command(&identity, &git, &["add", "hidden"]))
            .await
            .unwrap();
        std::fs::write(checkout.path.join("hidden"), "after").unwrap();
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            text(view_command(
                &identity,
                &git,
                &["update-index", flag, "hidden"],
            ))
            .await
            .unwrap();
            assert!(fingerprint(&identity, &git).await.unwrap().is_none());
            text(view_command(
                &identity,
                &git,
                &["update-index", &flag.replace("--", "--no-"), "hidden"],
            ))
            .await
            .unwrap();
        }
        std::fs::remove_file(checkout.path.join("hidden")).unwrap();
        let failed = WorkerGitStage::prepare(&verified, &data, "turn_failed", None)
            .await
            .unwrap();
        let doc = checkout.path.join("draft.txt");
        std::fs::write(&doc, "recover this").unwrap();
        failed.remember_worktree(&verified).await.unwrap();
        assert!(!has_pending_stage(&verified, &data).unwrap());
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
                "Stale checkpoint",
                None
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
        assert!(!has_worktree_fingerprint(&failed.root).unwrap());
        assert!(!has_pending_stage(&verified, &data).unwrap());
        std::fs::write(&doc, "recover this").unwrap();
        failed.remember_worktree(&verified).await.unwrap();
        let abandoned = prepare_worktree_checkpoint(
            &verified,
            &data,
            "turn_checkpoint_abandoned",
            &fingerprint,
            "Abandoned workspace checkpoint",
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let stage = &abandoned.sealed.stage.root;
        let journal: PublicationJournal =
            serde_json::from_slice(&required_metadata(&stage.join("publication.json")).unwrap())
                .unwrap();
        let keep = abandoned
            .sealed
            .stage
            .identity
            .common
            .join("objects/pack")
            .join(format!("pack-{}.keep", journal.pack_id.unwrap()));
        assert_eq!(
            std::fs::read_to_string(&keep).unwrap(),
            format!("{}\n", keep_marker(stage).unwrap())
        );
        let owners = usize::from(abandoned.unaccepted_pin.0.is_some())
            + usize::from(
                abandoned
                    .checkpoint_cleanup
                    .as_ref()
                    .is_some_and(|guard| guard.armed),
            );
        drop(abandoned);
        assert!(
            !checkout_stage_root(&verified, &data)
                .unwrap()
                .join("turn_checkpoint_abandoned")
                .exists()
        );
        assert!(!keep.try_exists().unwrap());
        assert_eq!(
            owners, 1,
            "only one guard may release the checkpoint pack pin"
        );
        assert_eq!(std::fs::read_to_string(&doc).unwrap(), "recover this");
        assert!(has_worktree_fingerprint(&failed.root).unwrap());
        let prepared = prepare_worktree_checkpoint(
            &verified,
            &data,
            "check-recover",
            &fingerprint,
            "Recovered work from turn turn_failed",
            Some(("codex", false)),
        )
        .await
        .unwrap()
        .unwrap();
        let hash = prepared.candidate().to_owned();
        prepared.publish(&verified).await.unwrap();
        assert!(!has_worktree_fingerprint(&failed.root).unwrap());
        remove_consumed_worktree_stage(&verified, &data, "turn_failed").unwrap();
        assert!(!failed.root.exists());
        let current = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        assert!(!has_pending_stage(&current, &data).unwrap());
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
