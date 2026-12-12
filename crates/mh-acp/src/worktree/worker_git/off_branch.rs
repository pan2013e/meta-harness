use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkerHead {
    reference: Option<String>,
    pub(super) oid: String,
}

impl WorkerHead {
    pub(super) fn is_managed(&self, identity: &Identity) -> bool {
        self.reference.as_deref() == Some(&identity.managed_ref)
    }

    pub(super) fn require_managed(&self, identity: &Identity) -> Result<String, AcpError> {
        if self.is_managed(identity) {
            Ok(self.oid.clone())
        } else {
            Err(self.recovery_error(
                identity,
                self.reference.is_some(),
                "Review the saved work in Interrupted Git work.",
            ))
        }
    }

    fn branch(&self) -> Option<&str> {
        self.reference.as_deref()?.strip_prefix("refs/heads/")
    }

    fn recovery_error(&self, identity: &Identity, can_restore: bool, action: &str) -> AcpError {
        AcpError::WorkerBranch {
            found: self.branch().map_or_else(
                || format!("detached HEAD ({})", &self.oid[..12]),
                str::to_owned,
            ),
            expected: identity
                .managed_ref
                .trim_start_matches("refs/heads/")
                .into(),
            action: action.into(),
            can_restore,
        }
    }
}

pub(super) fn read_head(identity: &Identity, git: &Path) -> Result<WorkerHead, AcpError> {
    let raw = required_metadata(&git.join("HEAD"))?;
    let head = std::str::from_utf8(&raw)
        .map_err(io::Error::other)?
        .trim_end_matches(['\r', '\n']);
    if identity.is_oid(head) {
        return Ok(WorkerHead {
            reference: None,
            oid: head.into(),
        });
    }
    // Only direct local branch refs are accepted. Read them through scoped handles.
    let reference = head
        .strip_prefix("ref: ")
        .filter(|name| {
            name.strip_prefix("refs/heads/")
                .is_some_and(|branch| !branch.is_empty())
                && !name.contains("..")
                && name.split('/').all(|component| {
                    !component.is_empty()
                        && !component.starts_with('.')
                        && !component.ends_with('.')
                })
                && !name.chars().any(|ch| {
                    ch.is_control()
                        || matches!(
                            ch,
                            ' ' | '\\' | ':' | '~' | '^' | '?' | '*' | '[' | '"' | '<' | '>' | '|'
                        )
                })
        })
        .ok_or_else(|| {
            git_error("The private checkout HEAD is invalid. Review its retained Git stage.")
        })?;
    let oid = read_branch_oid(identity, git, reference)?
        .ok_or_else(|| git_error("The private HEAD points to a missing branch."))?;
    Ok(WorkerHead {
        reference: Some(reference.to_owned()),
        oid,
    })
}

pub(super) fn read_branch_oid(
    identity: &Identity,
    git: &Path,
    reference: &str,
) -> Result<Option<String>, AcpError> {
    let oid = if let Some(raw) = optional_metadata(&git.join(reference))? {
        Some(
            String::from_utf8(raw)
                .map_err(io::Error::other)?
                .trim()
                .to_owned(),
        )
    } else if let Some(raw) = optional_metadata(&git.join("packed-refs"))? {
        std::str::from_utf8(&raw)
            .map_err(io::Error::other)?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(_, name)| *name == reference)
            .map(|(oid, _)| oid.to_owned())
    } else {
        None
    };
    if oid.as_deref().is_some_and(|oid| !identity.is_oid(oid)) {
        return Err(git_error(
            "The private branch does not point directly to a Git object.",
        ));
    }
    Ok(oid)
}

pub(super) async fn set_snapshot_head(
    identity: &Identity,
    git: &Path,
    head: &WorkerHead,
) -> Result<(), AcpError> {
    if let Some(reference) = &head.reference {
        text(view_command(
            identity,
            git,
            &["update-ref", reference, &head.oid],
        ))
        .await?;
        if reference != &identity.managed_ref {
            text(view_command(
                identity,
                git,
                &["symbolic-ref", "HEAD", reference],
            ))
            .await?;
        }
    } else {
        text(view_command(
            identity,
            git,
            &["update-ref", "--no-deref", "HEAD", &head.oid],
        ))
        .await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveredWorkerBranch {
    pub original: String,
    pub recovery: String,
    #[serde(default)]
    pub ignored_fetched_history: bool,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    pub(super) snapshot: Option<String>,
}

impl WorkerGitStage {
    pub async fn recover_off_branch(
        &self,
        verified: &VerifiedCheckout,
        data: &Path,
        session: &str,
        can_restore: bool,
    ) -> Result<(RecoveredWorkerBranch, Option<SealedWorkerGit>), AcpError> {
        let source = self.root.join("private");
        let head = read_head(&self.identity, &source)?;
        check_recoverable(&self.identity, &source, &head, can_restore)?;
        let sealed = self.seal_snapshot(true).await?;
        let recovered = recover_snapshot(&sealed, verified, data, session, &head).await?;
        let managed = restore_managed_commits(self, &sealed).await?;
        Ok((recovered, managed))
    }
}

pub async fn restored_worker_commit(
    verified: &VerifiedCheckout,
    data: &Path,
    session: &str,
    turn: &str,
) -> Result<Option<String>, AcpError> {
    let stage = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    let Some(marker) = optional_metadata(&stage.join("restored-branch.json"))? else {
        return Ok(None);
    };
    let recovered: RecoveredWorkerBranch = serde_json::from_slice(&marker)?;
    let branch = retained::interrupted_branch_name(session, turn);
    let identity = retained::identity_at(&stage, Some(verified))?;
    let saved = if let Some(commit) = &recovered.commit {
        commit.clone()
    } else {
        read_head(&identity, &retained::snapshot_path(&stage)?)?.oid
    };
    let expected = text(common_command(
        &identity,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    ))
    .await?;
    if recovered.recovery != branch || expected != saved {
        return Err(git_error(
            "The recovery branch changed. Review it before applying.",
        ));
    }
    Ok(Some(expected))
}

pub fn interrupted_worker_branch(
    verified: &VerifiedCheckout,
    data: &Path,
    turn: &str,
) -> Result<bool, AcpError> {
    let root = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    if !root.try_exists()? {
        return Ok(false);
    }
    let identity = retained::identity_at(&root, Some(verified))?;
    let source = retained::snapshot_path(&root)?;
    Ok(!read_head(&identity, &source)?.is_managed(&identity))
}

pub async fn restore_interrupted_worker_branch(
    verified: &VerifiedCheckout,
    data: &Path,
    session: &str,
    turn: &str,
    can_restore: bool,
) -> Result<Option<RecoveredWorkerBranch>, AcpError> {
    let root = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    if !root.try_exists()? {
        return Ok(None);
    }
    let identity = retained::identity_at(&root, Some(verified))?;
    let source = retained::snapshot_path(&root)?;
    let head = read_head(&identity, &source)?;
    if head.is_managed(&identity) {
        return Ok(None);
    }
    check_recoverable(&identity, &source, &head, can_restore)?;
    let git_dir = root.join(format!(
        "sealed-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    ));
    init_repository(&identity, &git_dir).await?;
    seed_refs(&identity, &git_dir).await?;
    let original_exclude = optional_metadata(&identity.common.join("info/exclude"))?;
    install_exclude(&git_dir, original_exclude.clone()).await?;
    let ignored_fetched_history = materialize_snapshot(&identity, &source, &git_dir, true).await?;
    let sealed = SealedWorkerGit {
        environment: identity.git_environment(&git_dir),
        stage: WorkerGitStage {
            original_index: optional_metadata(&root.join("original-index"))?,
            original_exclude,
            previous_stages: prior_stage_paths(&root, &identity)?,
            identity,
            root,
            ignored_fetched_history: false,
        },
        git_dir,
        ignored_fetched_history,
    };
    recover_snapshot(&sealed, verified, data, session, &head)
        .await
        .map(Some)
}

fn check_recoverable(
    identity: &Identity,
    source: &Path,
    head: &WorkerHead,
    can_restore: bool,
) -> Result<(), AcpError> {
    if !can_restore || head.branch().is_none() || retained::operation_pending(source)? {
        return Err(head.recovery_error(identity, false,
            "Review and save the retained commits from Interrupted Git work. Restore the managed checkout before starting new work."));
    }
    Ok(())
}

async fn recover_snapshot(
    sealed: &SealedWorkerGit,
    verified: &VerifiedCheckout,
    data: &Path,
    session: &str,
    head: &WorkerHead,
) -> Result<RecoveredWorkerBranch, AcpError> {
    let identity = &sealed.stage.identity;
    let root = &sealed.stage.root;
    check_public_base(identity, verified)?;
    if optional_metadata(&identity.git_dir.join("index"))? != sealed.stage.original_index {
        return Err(head.recovery_error(
            identity,
            false,
            "The managed index changed. Review Interrupted Git work before restoring it.",
        ));
    }
    let original = head
        .branch()
        .ok_or_else(|| git_error("A detached checkout requires manual Git recovery."))?
        .to_owned();
    if let Some(recovered) = optional_metadata(&root.join("restored-branch.json"))? {
        return Ok(serde_json::from_slice(&recovered)?);
    }
    let prepared_marker = root.join("off-branch-pending.json");
    let recovery = if let Some(prepared) = optional_metadata(&prepared_marker)? {
        serde_json::from_slice::<RecoveredWorkerBranch>(&prepared)?
    } else {
        sealed
            .commit_staged("checkpoint: preserve the off-branch index")
            .await?;
        sealed
            .checkpoint_if_dirty("git-broker", "preserve off-branch worktree changes")
            .await?;
        sealed.retain_for_resume().await?;
        let recovery =
            retained::save_interrupted_branch(verified, data, retained::stage_id(root)?, session)
                .await?;
        let recovered = RecoveredWorkerBranch {
            original,
            recovery,
            ignored_fetched_history: sealed.ignored_fetched_history(),
            commit: Some(read_head(identity, &sealed.git_dir)?.oid),
            snapshot: sealed
                .git_dir
                .file_name()
                .and_then(OsStr::to_str)
                .map(str::to_owned),
        };
        scoped_file::replace(&prepared_marker, &serde_json::to_vec(&recovered)?)?;
        recovered
    };
    // Update files through the sealed index. The public index and branch stay on
    // the managed commit. Two-tree read-tree also checks for obstructing files.
    // A scratch index keeps the retained snapshot usable if restoration fails.
    if !managed_files_clean(identity).await? {
        let temp = dunce::canonicalize(std::env::temp_dir())?;
        let restore = tempfile::Builder::new()
            .prefix("restore-managed-")
            .tempdir_in(temp)?;
        let index = restore.path().join("index");
        let bytes = required_metadata(&sealed.git_dir.join("index"))?;
        scoped_file::replace(&index, &bytes)?;
        let mut command = view_command(
            identity,
            &sealed.git_dir,
            &["read-tree", "-m", "-u", "HEAD", &identity.base],
        );
        command.env("GIT_INDEX_FILE", index);
        text(command).await?;
    }
    if !managed_files_clean(identity).await? {
        return Err(head.recovery_error(identity, true,
            "The saved recovery branch is available. The worktree still has changes; review them before restoring the checkout."));
    }
    scoped_file::replace(
        &root.join("restored-branch.json"),
        &serde_json::to_vec(&recovery)?,
    )?;
    Ok(recovery)
}

// The off-branch snapshot remains available through its own recovery ref and
// retained index. Publish commits on the managed ref through the normal journal.
async fn restore_managed_commits(
    stage: &WorkerGitStage,
    saved: &SealedWorkerGit,
) -> Result<Option<SealedWorkerGit>, AcpError> {
    let identity = &stage.identity;
    let Some(candidate) = read_branch_oid(identity, &saved.git_dir, &identity.managed_ref)? else {
        return Ok(None);
    };
    if candidate == identity.base {
        return Ok(None);
    }
    let mut managed = stage.seal_from(&saved.git_dir, true).await?;
    set_snapshot_head(
        identity,
        &managed.git_dir,
        &WorkerHead {
            reference: Some(identity.managed_ref.clone()),
            oid: candidate.clone(),
        },
    )
    .await?;
    text(view_command(
        identity,
        &managed.git_dir,
        &["symbolic-ref", "HEAD", &identity.managed_ref],
    ))
    .await?;
    if !managed.contains_commit(&identity.base).await? {
        return Err(git_error(
            "The managed commit does not descend from its public tip. Review the retained Git work before applying it.",
        ));
    }
    // Seed the managed index from its public base. Two-tree read-tree updates
    // the files without overwriting a concurrent modification.
    text(view_command(
        identity,
        &managed.git_dir,
        &["read-tree", &identity.base],
    ))
    .await?;
    text(view_command(
        identity,
        &managed.git_dir,
        &["update-index", "--refresh"],
    ))
    .await?;
    text(view_command(
        identity,
        &managed.git_dir,
        &["read-tree", "-m", "-u", &identity.base, &candidate],
    ))
    .await?;
    managed.ignored_fetched_history |= saved.ignored_fetched_history();
    managed.retain_for_resume().await?;
    Ok(Some(managed))
}

async fn managed_files_clean(identity: &Identity) -> Result<bool, AcpError> {
    let output = view_command(
        identity,
        &identity.git_dir,
        &["status", "--porcelain", "--untracked-files=all"],
    )
    .env("GIT_COMMON_DIR", &identity.common)
    .env("GIT_OBJECT_DIRECTORY", identity.common.join("objects"))
    .env("GIT_OPTIONAL_LOCKS", "0")
    .output()
    .await?;
    Ok(checked_output(output)?.is_empty())
}
