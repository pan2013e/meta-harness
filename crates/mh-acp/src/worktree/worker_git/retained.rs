use super::*;

#[derive(Debug, Serialize)]
pub struct InterruptedGitStage {
    pub turn_id: String,
    pub base: String,
    pub head: String,
    pub index_changed: bool,
    pub can_apply: bool,
    pub commits: String,
    pub changes: String,
    pub readable: bool,
    pub error: Option<String>,
}

const OPERATIONS: &[&str] = &[
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
    "BISECT_START",
    "index.lock",
];

pub(super) fn snapshot_path(stage: &Path) -> Result<PathBuf, AcpError> {
    if optional_metadata(&stage.join("published"))?.is_some()
        && let Some(bytes) = optional_metadata(&stage.join("restored-branch.json"))?
        && let Some(snapshot) = serde_json::from_slice::<RecoveredWorkerBranch>(&bytes)?.snapshot
    {
        return sealed_path(stage, &snapshot);
    }
    let Some(bytes) = optional_metadata(&stage.join("retained"))? else {
        return Ok(stage.join("private"));
    };
    sealed_path(
        stage,
        std::str::from_utf8(&bytes).map_err(io::Error::other)?,
    )
}

fn sealed_path(stage: &Path, name: &str) -> Result<PathBuf, AcpError> {
    let name = valid_id(name)?;
    if !name.starts_with("sealed-") {
        return Err(git_error("Invalid retained Git view."));
    }
    Ok(stage.join(name))
}

pub(super) fn identity_at(
    stage: &Path,
    verified: Option<&VerifiedCheckout>,
) -> Result<Identity, AcpError> {
    let identity: Identity =
        serde_json::from_slice(&required_metadata(&stage.join("identity.json"))?)?;
    if !identity.is_oid(&identity.base)
        || !matches!(identity.object_format.as_str(), "sha1" | "sha256")
        || !identity.managed_ref.starts_with("refs/heads/")
        || verified.is_some_and(|checkout| !identity.matches_checkout(checkout))
    {
        return Err(git_error(
            "The private Git stage has an invalid checkout identity.",
        ));
    }
    Ok(identity)
}

pub(super) fn operation_pending(snapshot: &Path) -> io::Result<bool> {
    for name in OPERATIONS {
        match snapshot.join(name).symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

pub(super) fn stage_is_empty(
    stage: &Path,
    verified: Option<&VerifiedCheckout>,
) -> Result<bool, AcpError> {
    let identity = identity_at(stage, verified)?;
    let snapshot = snapshot_path(stage)?;
    Ok(
        optional_metadata(&stage.join("publication.json"))?.is_none()
            && prior_stage_paths(stage, &identity)?.is_empty()
            && !operation_pending(&snapshot)?
            && worker_head(&identity, &snapshot)? == identity.base
            && optional_metadata(&snapshot.join("index"))?
                == optional_metadata(&stage.join("original-index"))?,
    )
}

pub(in crate::worktree) fn pending_stages(
    verified: &VerifiedCheckout,
    data: &Path,
) -> Result<Vec<PathBuf>, AcpError> {
    let mut stages = Vec::new();
    for stage in stage_paths(&checkout_stage_root(verified, data)?)? {
        if stage_id(&stage)?.starts_with("check-") || published_without_recovery(&stage)? {
            continue;
        }
        // A fingerprint only identifies live files. It does not add commits
        // or index data to Interrupted Git work.
        if (optional_metadata(&stage.join("retained"))?.is_some()
            || checkpoint::has_worktree_fingerprint(&stage)?)
            && stage_is_empty(&stage, Some(verified)).unwrap_or(false)
            && matches!(
                identity_at(&stage, Some(verified))
                    .and_then(|id| handoff::available_recorded_handoff(&id, &stage)),
                Ok(None)
            )
        {
            continue;
        }
        stages.push(stage);
    }
    stages.sort_unstable();
    Ok(stages)
}

pub(super) fn stage_paths(root: &Path) -> Result<Vec<PathBuf>, AcpError> {
    let names = match scoped_file::read_dir_names(root) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    names
        .into_iter()
        .map(|name| {
            let name = valid_id(
                name.to_str()
                    .ok_or_else(|| git_error("Invalid Git stage name."))?,
            )?;
            Ok(root.join(name))
        })
        .collect()
}

pub(super) fn published_without_recovery(stage: &Path) -> Result<bool, AcpError> {
    Ok(optional_metadata(&stage.join("published"))?.is_some()
        && optional_metadata(&stage.join("restored-branch.json"))?.is_none())
}

pub(super) fn stage_id(stage: &Path) -> Result<&str, AcpError> {
    valid_id(
        stage
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| git_error("Invalid Git stage name."))?,
    )
}

pub(super) async fn snapshot_stage(
    stage: &Path,
    verified: &VerifiedCheckout,
) -> Result<(Identity, tempfile::TempDir), AcpError> {
    let identity = identity_at(stage, Some(verified))?;
    let source = snapshot_path(stage)?;
    // Scoped file operations reject symlinked ancestors, including macOS's /var alias.
    let temp = dunce::canonicalize(std::env::temp_dir())?;
    let scratch = tempfile::Builder::new()
        .prefix("recovery-snapshot-")
        .tempdir_in(temp)?;
    init_repository(&identity, &scratch.path().join("git")).await?;
    seed_refs(&identity, &scratch.path().join("git")).await?;
    materialize_snapshot(&identity, &source, &scratch.path().join("git"), true).await?;
    Ok((identity, scratch))
}

pub async fn interrupted_stages(
    verified: &VerifiedCheckout,
    data: &Path,
    include: impl Fn(&str) -> bool,
) -> Result<Vec<InterruptedGitStage>, AcpError> {
    let mut entries = Vec::new();
    for stage in pending_stages(verified, data)? {
        let turn_id = stage_id(&stage)?;
        if !include(turn_id) {
            continue;
        }
        let result = describe_stage(&stage, verified).await;
        // A lock-free inventory can race publication or removal.
        if !stage.try_exists()? || published_without_recovery(&stage)? {
            continue;
        }
        entries.push(match result {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(%error, %turn_id, "Could not read interrupted Git stage");
                InterruptedGitStage {
                    turn_id: turn_id.to_owned(),
                    base: String::new(),
                    head: String::new(),
                    index_changed: false,
                    can_apply: false,
                    commits: String::new(),
                    changes: String::new(),
                    readable: false,
                    error: Some(error.to_string()),
                }
            }
        });
    }
    Ok(entries)
}

pub fn has_interrupted_stage(
    verified: &VerifiedCheckout,
    data: &Path,
    turn: &str,
) -> Result<bool, AcpError> {
    let stage = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    Ok(pending_stages(verified, data)?.contains(&stage))
}

async fn describe_stage(
    stage: &Path,
    verified: &VerifiedCheckout,
) -> Result<InterruptedGitStage, AcpError> {
    let (identity, snapshot) = snapshot_stage(stage, verified).await?;
    let git = snapshot.path().join("git");
    let observed = off_branch::read_head(&identity, &git)?;
    let managed = observed.is_managed(&identity);
    let head = handoff::available_recorded_handoff(&identity, stage)?.unwrap_or(observed.oid);
    let index_changed =
        optional_metadata(&git.join("index"))? != optional_metadata(&stage.join("original-index"))?;
    let commits = text(view_command(
        &identity,
        &git,
        &[
            "log",
            "-24",
            "--format=%h %s",
            &head,
            "--not",
            &identity.base,
        ],
    ))
    .await?;
    let changes = text(view_command(
        &identity,
        &git,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--stat=100,72,20",
            &identity.base,
            &head,
            "--",
        ],
    ))
    .await?;
    Ok(InterruptedGitStage {
        turn_id: stage_id(stage)?.to_owned(),
        can_apply: managed
            && verified.is_managed_head()
            && verified.head() == identity.base
            && !operation_pending(&snapshot_path(stage)?)?
            && optional_metadata(&identity.git_dir.join("index"))?
                == optional_metadata(&stage.join("original-index"))?,
        base: identity.base,
        head,
        index_changed,
        commits,
        changes,
        readable: true,
        error: None,
    })
}

pub(in crate::worktree) async fn preserve_stage(
    stage: &Path,
    verified: &VerifiedCheckout,
    data: &Path,
    session: &str,
) -> Result<PathBuf, AcpError> {
    let prefix = format!("{}-git-", super::super::sanitize_ref_component(session));
    let (bundle, _) = super::super::archive::recovery_storage(data, &prefix)?;
    if let Err(error) = export_stage(stage, verified, bundle.path(), session).await {
        tracing::warn!(%error, turn = stage_id(stage)?, "Retaining raw Git stage for manual recovery");
        let raw = bundle.path().join("raw-stage");
        scoped_file::create_dir_all(&raw)?;
        let links = copy_recovery_stage(stage, &raw)?;
        let supplemental = async {
            let Ok(identity) = identity_at(stage, Some(verified)) else {
                return Ok(None);
            };
            let recovery = handoff::verified_handoff(&identity, stage)?;
            if let Some((_, oid)) = &recovery {
                let scratch_git = bundle.path().join("handoff-scratch");
                init_repository(&identity, &scratch_git).await?;
                pack_objects(
                    &identity,
                    &scratch_git,
                    &bundle.path().join("handoff.pack"),
                    &format!("{oid}\n"),
                    false,
                )
                .await?;
                remove_stage_dir(&scratch_git)?;
            }
            Ok::<_, AcpError>(recovery)
        }
        .await;
        let (recovery, incomplete) = match supplemental {
            Ok(recovery) => (recovery, None),
            Err(error) => (None, Some(error.to_string())),
        };
        scoped_file::replace(
            &bundle.path().join("recovery.json"),
            &serde_json::to_vec_pretty(&serde_json::json!({
                "kind": "raw_interrupted_git", "turn_id": stage_id(stage)?, "session_id": session,
                "checkout": verified.checkout(), "links": links, "handoff_recovery": recovery, "handoff_error": incomplete, "export_error": error.to_string(),
            }))?,
        )?;
        if let Some(reason) = incomplete {
            let path = super::super::archive::publish_recovery(bundle)?;
            return Err(git_error(format!(
                "Git export failed: {error}. Raw files saved at {}. Checkout retained because handoff export failed: {reason}",
                path.display()
            )));
        }
    }
    Ok(super::super::archive::publish_recovery(bundle)?)
}

fn copy_recovery_stage(source: &Path, destination: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut links = Vec::new();
    let mut directories = vec![PathBuf::new()];
    while let Some(directory) = directories.pop() {
        for name in scoped_file::read_dir_names(&source.join(&directory))? {
            let relative = directory.join(name);
            let path = source.join(&relative);
            let metadata = scoped_file::symlink_metadata(&path)?;
            if metadata.is_dir() {
                scoped_file::create_dir_all(&destination.join(&relative))?;
                directories.push(relative);
            } else if metadata.is_file() {
                io::copy(
                    &mut scoped_file::open_read(&path)?,
                    &mut scoped_file::create_private_file(&destination.join(relative))?,
                )?;
            } else if metadata.file_type().is_symlink() {
                links.push((relative, scoped_file::read_link(&path)?));
            }
        }
    }
    Ok(links)
}

async fn export_stage(
    stage: &Path,
    verified: &VerifiedCheckout,
    bundle: &Path,
    session: &str,
) -> Result<(), AcpError> {
    let (identity, snapshot) = snapshot_stage(stage, verified).await?;
    let git = snapshot.path().join("git");
    let head = off_branch::read_head(&identity, &git)?.oid;
    let mut roots = indexed_roots(&identity, &git, &head).await?;
    roots.push_str(&operation_roots(&identity, &snapshot_path(stage)?)?);
    if let Some(managed) = off_branch::read_branch_oid(&identity, &git, &identity.managed_ref)? {
        roots.push_str(&managed);
        roots.push('\n');
    }
    let recovery = handoff::verified_handoff(&identity, stage)?;
    if let Some((_, oid)) = &recovery {
        roots.push_str(oid);
        roots.push('\n');
    }
    let pack = bundle.join("objects.pack");
    // Export a self-contained object pack, including public history and staged objects.
    pack_objects(&identity, &git, &pack, &roots, false).await?;
    let index = index_snapshot(&snapshot.path().join("git/index"))?;
    seed_index_and_merge(&snapshot.path().join("git"), bundle, index.as_ref())?;
    for name in ["original-index", "lineage.json", "publication.json"] {
        if let Some(bytes) = optional_metadata(&stage.join(name))? {
            scoped_file::replace(&bundle.join(name), &bytes)?;
        }
    }
    scoped_file::replace(
        &bundle.join("recovery.json"),
        &serde_json::to_vec_pretty(&serde_json::json!({
            "kind": "interrupted_git", "turn_id": stage_id(stage)?, "session_id": session,
            "head": head, "identity": identity, "handoff_recovery": recovery,
        }))?,
    )?;
    Ok(())
}

pub fn interrupted_branch_name(session: &str, turn: &str) -> String {
    format!(
        "mh-recovered/{}/{}",
        super::super::sanitize_ref_component(session),
        turn
    )
}

pub async fn save_interrupted_branch(
    verified: &VerifiedCheckout,
    data: &Path,
    turn: &str,
    session: &str,
) -> Result<String, AcpError> {
    let stage = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    if !pending_stages(verified, data)?.contains(&stage) {
        return Err(git_error("No interrupted Git stage matches this turn."));
    }
    let (identity, snapshot) = snapshot_stage(&stage, verified).await?;
    let head = match handoff::available_recorded_handoff(&identity, &stage)? {
        Some(recovered) => recovered,
        None => off_branch::read_head(&identity, &snapshot.path().join("git"))?.oid,
    };
    let branch = interrupted_branch_name(session, turn);
    let reference = format!("refs/heads/{branch}");
    save_recovery_ref(
        &identity,
        &snapshot.path().join("git"),
        &snapshot.path().join("recover.pack"),
        &head,
        &reference,
    )
    .await?;
    Ok(branch)
}

pub(super) async fn save_recovery_ref(
    identity: &Identity,
    git: &Path,
    pack: &Path,
    head: &str,
    reference: &str,
) -> Result<(), AcpError> {
    let existing = common_command(identity, &["rev-parse", "--verify", "--quiet", reference])
        .output()
        .await?;
    if existing.status.success()
        && std::str::from_utf8(&existing.stdout)
            .map_err(io::Error::other)?
            .trim()
            == head
    {
        return Ok(());
    }
    pack_accepted_objects(identity, git, pack, &format!("{head}\n")).await?;
    index_pack(
        common_command(identity, &["index-pack", "--stdin", "--strict"]),
        pack,
    )
    .await?;
    text(common_command(
        identity,
        &["update-ref", reference, head, &"0".repeat(head.len())],
    ))
    .await?;
    Ok(())
}

pub async fn recover_interrupted_branch(
    verified: &VerifiedCheckout,
    data: &Path,
    turn: &str,
    apply: bool,
) -> Result<(), AcpError> {
    let stage = checkout_stage_root(verified, data)?.join(valid_id(turn)?);
    if !pending_stages(verified, data)?.contains(&stage) {
        return Err(git_error("No interrupted Git stage matches this turn."));
    }
    let identity = identity_at(&stage, Some(verified))?;
    let recovered = handoff::available_recorded_handoff(&identity, &stage)?;
    if apply {
        check_public_base(&identity, verified)?;
        if operation_pending(&snapshot_path(&stage)?)? {
            return Err(git_error(
                "The interrupted stage has an unfinished Git operation.",
            ));
        }
        let previous = optional_metadata(&stage.join("retained"))?;
        let git_dir = if previous.is_some() && recovered.is_none() {
            snapshot_path(&stage)?
        } else {
            let source = snapshot_path(&stage)?;
            let destination = stage.join(format!(
                "sealed-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..16]
            ));
            init_repository(&identity, &destination).await?;
            seed_refs(&identity, &destination).await?;
            materialize_snapshot(&identity, &source, &destination, false).await?;
            if let Some(head) = recovered {
                text(view_command(
                    &identity,
                    &destination,
                    &["update-ref", &identity.managed_ref, &head],
                ))
                .await?;
                text(view_command(&identity, &destination, &["read-tree", &head])).await?;
            }
            destination
        };
        let index = optional_metadata(&stage.join("original-index"))?;
        let environment = identity.git_environment(&git_dir);
        let sealed = SealedWorkerGit {
            stage: WorkerGitStage {
                original_index: index,
                original_exclude: None,
                previous_stages: prior_stage_paths(&stage, &identity)?,
                identity,
                root: stage.clone(),
                ignored_fetched_history: false,
            },
            git_dir,
            environment,
            ignored_fetched_history: false,
        };
        let prepared = sealed.prepare_publication(verified).await;
        if prepared.is_err()
            && let Some(previous) = previous
        {
            scoped_file::replace(&stage.join("retained"), &previous)?;
        }
        prepared?.publish(verified).await?;
        if let Err(error) = identity_at(&stage, Some(verified))
            .and_then(|id| handoff::retire_handoff_ref(&stage, &id))
        {
            tracing::warn!(%error, turn, "Applied interrupted Git work but could not retire its recovery ref");
        }
    } else {
        let paths = scoped_file::read_dir_names(
            stage
                .parent()
                .ok_or_else(|| git_error("Missing stage directory."))?,
        )?;
        for name in paths {
            let other = stage.with_file_name(name);
            if other != stage
                && optional_metadata(&other.join("published"))?.is_none()
                && prior_stage_paths(&other, &identity)?.contains(&stage)
            {
                return Err(git_error(
                    "A later retained turn depends on this Git stage.",
                ));
            }
        }
        finish_preserved_stage(&stage)?;
    }
    Ok(())
}

fn finish_preserved_stage(stage: &Path) -> Result<(), AcpError> {
    let identity = identity_at(stage, None)?;
    IndexLock::release_interrupted(&identity.git_dir, stage)?;
    handoff::retire_handoff_ref(stage, &identity)?;
    release_journal_keep(stage)?;
    remove_stage_dir(stage)?;
    Ok(())
}

pub(in crate::worktree) fn remove_retained_stage(
    stage: &Path,
    checkout: &VerifiedCheckout,
) -> Result<(), AcpError> {
    IndexLock::release_interrupted(checkout.git_dir(), stage)?;
    // Leave any pack pins whose ownership cannot be verified.
    if let Ok(identity) = identity_at(stage, Some(checkout)) {
        handoff::retire_handoff_ref(stage, &identity)?;
        if let Err(error) = release_journal_keep(stage) {
            tracing::warn!(%error, "Could not release a retained Git pack pin");
        }
    }
    remove_stage_dir(stage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        CleanupIntent, cleanup_session_checkouts, create_session_integration_worktree, git_value,
        init_git_repo, isolate_worker_git_branch, verify_managed_checkout,
    };

    #[tokio::test]
    async fn deleting_a_chat_discards_the_retained_git_stage_without_a_bundle() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("project");
        let data = root.join("data");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "delete-stage")
            .await
            .unwrap();
        let current = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&current, &data, "turn_delete", None)
            .await
            .unwrap();
        std::fs::write(checkout.path.join("private.txt"), "staged content").unwrap();
        text(view_command(
            &stage.identity,
            &stage.root.join("private"),
            &["add", "private.txt"],
        ))
        .await
        .unwrap();
        std::fs::write(checkout.path.join("private.txt"), "different live content").unwrap();
        assert!(!pending_stages(&current, &data).unwrap().is_empty());

        cleanup_session_checkouts(&project, "delete-stage", &data, CleanupIntent::DeleteChat)
            .await
            .unwrap();
        assert!(!stage.root.exists());
        assert!(!checkout.path.exists());
        assert!(!data.join("workspace-recovery").exists());
    }

    #[tokio::test]
    async fn preserves_an_off_branch_worker_and_restores_the_managed_checkout() {
        for resume in [false, true] {
            let fixture = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(fixture.path()).unwrap();
            let project = root.join("project");
            let data = root.join("data");
            std::fs::create_dir(&project).unwrap();
            std::fs::write(project.join("tracked"), "base").unwrap();
            init_git_repo(&project).await.unwrap();
            let checkout = create_session_integration_worktree(&project, "off-branch")
                .await
                .unwrap();
            let verified = verify_managed_checkout(&project, &checkout.path)
                .await
                .unwrap();
            let stage = WorkerGitStage::prepare(&verified, &data, "turn_off_branch", None)
                .await
                .unwrap();
            let foreign = snapshot::tests::shallow_fetch_unrelated(&stage, &root).await;
            let git = stage.root.join("private");
            text(view_command(
                &stage.identity,
                &git,
                &["checkout", "-b", "review/docs"],
            ))
            .await
            .unwrap();

            std::fs::write(checkout.path.join("tracked"), "committed").unwrap();
            text(view_command(
                &stage.identity,
                &git,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@local",
                    "commit",
                    "-am",
                    "Prepare the guide",
                ],
            ))
            .await
            .unwrap();
            std::fs::write(checkout.path.join("tracked"), "index edit").unwrap();
            text(view_command(&stage.identity, &git, &["add", "tracked"]))
                .await
                .unwrap();
            std::fs::write(checkout.path.join("tracked"), "working edit").unwrap();
            std::fs::write(checkout.path.join("untracked"), "new file").unwrap();

            let error = stage.seal().await.err().unwrap();
            assert!(matches!(error, AcpError::WorkerBranch { .. }));
            assert!(error.to_string().contains("review/docs"));
            assert!(
                error
                    .to_string()
                    .contains(verified.managed_ref().trim_start_matches("refs/heads/"))
            );
            let entries = interrupted_stages(&verified, &data, |_| true)
                .await
                .unwrap();
            assert!(entries[0].readable && !entries[0].can_apply);
            let export = root.join("export");
            std::fs::create_dir(&export).unwrap();
            export_stage(&stage.root, &verified, &export, "off-branch")
                .await
                .unwrap();
            assert!(export.join("objects.pack").exists());

            let recovered = if resume {
                restore_interrupted_worker_branch(
                    &verified,
                    &data,
                    "off-branch",
                    "turn_off_branch",
                    true,
                )
                .await
                .unwrap()
                .unwrap()
            } else {
                stage
                    .recover_off_branch(&verified, &data, "off-branch", true)
                    .await
                    .unwrap()
                    .0
            };
            assert_eq!(recovered.original, "review/docs");
            assert!(recovered.ignored_fetched_history);
            assert!(
                !common_command(&stage.identity, &["cat-file", "-e", &foreign])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            assert_eq!(
                git_value(&checkout.path, &["rev-parse", "HEAD"])
                    .await
                    .unwrap(),
                verified.head()
            );
            assert_eq!(
                std::fs::read_to_string(checkout.path.join("tracked")).unwrap(),
                "base"
            );
            assert!(!checkout.path.join("untracked").exists());
            assert_eq!(
                git_value(
                    &project,
                    &["show", &format!("{}:tracked", recovered.recovery)]
                )
                .await
                .unwrap(),
                "working edit"
            );
            assert_eq!(
                git_value(
                    &project,
                    &["show", &format!("{}^:tracked", recovered.recovery)]
                )
                .await
                .unwrap(),
                "index edit"
            );
            assert_eq!(
                git_value(
                    &project,
                    &["show", &format!("{}:untracked", recovered.recovery)]
                )
                .await
                .unwrap(),
                "new file"
            );
            assert!(
                restored_worker_commit(&verified, &data, "off-branch", "turn_off_branch")
                    .await
                    .unwrap()
                    .is_some()
            );
            let fresh = WorkerGitStage::prepare(&verified, &data, "turn_next", None)
                .await
                .unwrap();
            assert!(fresh.seal().await.is_ok());
        }
    }

    #[tokio::test]
    async fn checkpoints_same_length_edits_with_matching_index_timestamps() {
        use std::time::{Duration, UNIX_EPOCH};

        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("project");
        let data = root.join("data");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("tracked"), "before").unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "racy")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let tracked = checkout.path.join("tracked");
        let stamp = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        scoped_file::open_write(&tracked)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        git_value(&checkout.path, &["update-index", "--refresh"])
            .await
            .unwrap();
        scoped_file::open_write(&verified.git_dir().join("index"))
            .unwrap()
            .set_modified(stamp)
            .unwrap();

        let stage = WorkerGitStage::prepare(&verified, &data, "turn_racy", None)
            .await
            .unwrap();
        std::fs::write(&tracked, "edited").unwrap();
        // Keep the same inode, byte count and mtime. Ignore ctime in the
        // test so this models a filesystem that records both writes in one tick.
        scoped_file::open_write(&tracked)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let sealed = stage.seal().await.unwrap();
        text(view_command(
            &stage.identity,
            &sealed.git_dir,
            &["config", "--local", "core.trustctime", "false"],
        ))
        .await
        .unwrap();
        sealed
            .checkpoint_if_dirty("codex", "Same-length edit")
            .await
            .unwrap();
        assert_eq!(
            text(view_command(
                &stage.identity,
                &sealed.git_dir,
                &["show", "HEAD:tracked"],
            ))
            .await
            .unwrap(),
            "edited"
        );
    }

    #[tokio::test]
    async fn archives_retained_stage_and_exports_a_recoverable_pack_on_delete() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("project");
        let data = root.join("data");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("file"), "base").unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "retention")
            .await
            .unwrap();
        isolate_worker_git_branch(&checkout.path, "retention")
            .await
            .unwrap();
        let current = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&current, &data, "turn_private", None)
            .await
            .unwrap();
        std::fs::write(checkout.path.join("file"), "unpublished").unwrap();
        snapshot::tests::shallow_fetch_unrelated(&stage, &root).await;
        let private = stage.root.join("private");
        text(view_command(&stage.identity, &private, &["add", "-A"]))
            .await
            .unwrap();
        text(view_command(
            &stage.identity,
            &private,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@local",
                "commit",
                "-m",
                "Private changes",
            ],
        ))
        .await
        .unwrap();
        let id = worker_head(&stage.identity, &private).unwrap();
        assert_ne!(id, current.head());

        let locations = cleanup_session_checkouts(
            &project,
            "retention",
            &data,
            CleanupIntent::Archive("Retained"),
        )
        .await
        .unwrap();
        assert_eq!(locations.len(), 1);
        assert!(checkout.path.is_dir());
        assert_eq!(
            interrupted_stages(&current, &data, |_| true).await.unwrap()[0].head,
            id
        );
        let resumed =
            WorkerGitStage::prepare(&current, &data, "check-resume", Some("turn_private"))
                .await
                .unwrap();
        assert_eq!(
            worker_head(&resumed.identity, &resumed.root.join("private")).unwrap(),
            id
        );

        cleanup_session_checkouts(&project, "retention", &data, CleanupIntent::Delete)
            .await
            .unwrap();
        assert!(!checkout.path.exists());
        assert!(!stage.root.exists());
        let path = std::fs::read_dir(data.join("workspace-recovery"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("objects.pack").is_file())
            .unwrap();
        let path = mh_core::normalize_path(&path).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("recovery.json")).unwrap()).unwrap();
        assert_eq!(manifest["head"], id);
        let recovered = fixture.path().join("recovered");
        std::fs::create_dir(&recovered).unwrap();
        init_git_repo(&recovered).await.unwrap();
        index_pack(
            crate::worktree::workspace_git(&recovered, &["index-pack", "--stdin", "--strict"]),
            &path.join("objects.pack"),
        )
        .await
        .unwrap();
        assert_eq!(
            text(crate::worktree::workspace_git(
                &recovered,
                &["show", &format!("{id}:file")]
            ))
            .await
            .unwrap(),
            "unpublished"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn saves_recovery_branch_and_applies_only_to_the_verified_base() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        let data = fixture.path().join("data");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "apply")
            .await
            .unwrap();
        isolate_worker_git_branch(&checkout.path, "apply")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &data, "turn_preserve", None)
            .await
            .unwrap();
        std::fs::write(checkout.path.join("recovered.txt"), "private content").unwrap();
        let sealed = stage.seal().await.unwrap();
        sealed
            .checkpoint_if_dirty("fixture", "recovery commit")
            .await
            .unwrap();
        sealed.retain_for_resume().await.unwrap();
        let head = worker_head(&stage.identity, &sealed.git_dir).unwrap();
        for _ in 0..2 {
            let branch = save_interrupted_branch(&verified, &data, "turn_preserve", "apply")
                .await
                .unwrap();
            assert_eq!(
                git_value(&project, &["rev-parse", &branch]).await.unwrap(),
                head
            );
        }
        assert_eq!(
            git_value(&checkout.path, &["rev-parse", "HEAD"])
                .await
                .unwrap(),
            verified.head()
        );
        let index = verified.git_dir().join("index");
        let baseline = optional_metadata(&index).unwrap();
        scoped_file::replace(&index, b"changed index").unwrap();
        assert!(
            recover_interrupted_branch(&verified, &data, "turn_preserve", true)
                .await
                .is_err()
        );
        let baseline = baseline.unwrap();
        scoped_file::replace(&index, &baseline).unwrap();
        recover_interrupted_branch(&verified, &data, "turn_preserve", true)
            .await
            .unwrap();
        assert_eq!(
            git_value(&checkout.path, &["rev-parse", "HEAD"])
                .await
                .unwrap(),
            head
        );
        assert!(!has_pending_stage(&verified, &data).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn preserves_unreadable_stage_on_delete() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        let data = fixture.path().join("data");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "raw")
            .await
            .unwrap();
        isolate_worker_git_branch(&checkout.path, "raw")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &data, "turn_raw", None)
            .await
            .unwrap();
        let private_head = stage.root.join("private/HEAD");
        scoped_file::replace(&private_head, verified.head().as_bytes()).unwrap();
        let detached = interrupted_stages(&verified, &data, |_| true)
            .await
            .unwrap();
        assert!(detached[0].readable && !detached[0].can_apply);
        let restore =
            restore_interrupted_worker_branch(&verified, &data, "raw", "turn_raw", true).await;
        assert!(matches!(
            restore,
            Err(AcpError::WorkerBranch {
                can_restore: false,
                ..
            })
        ));

        let head = b"unreadable private HEAD\n";
        scoped_file::replace(&private_head, head).unwrap();
        assert!(
            !interrupted_stages(&verified, &data, |_| true)
                .await
                .unwrap()[0]
                .readable
        );
        cleanup_session_checkouts(&project, "raw", &data, CleanupIntent::Delete)
            .await
            .unwrap();
        let bundle = std::fs::read_dir(data.join("workspace-recovery"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("raw-stage").is_dir())
            .unwrap();
        assert_eq!(
            std::fs::read(bundle.join("raw-stage/private/HEAD")).unwrap(),
            head
        );
        assert!(!stage.root.exists());
        assert!(!checkout.path.exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sealed_empty_stage_does_not_block_cleanup() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        let data = fixture.path().join("data");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "empty")
            .await
            .unwrap();
        isolate_worker_git_branch(&checkout.path, "empty")
            .await
            .unwrap();
        let current = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&current, &data, "turn_empty", None)
            .await
            .unwrap();
        stage
            .seal()
            .await
            .unwrap()
            .retain_for_resume()
            .await
            .unwrap();
        assert!(!has_pending_stage(&current, &data).unwrap());
        cleanup_inactive_stage(&stage.root).unwrap();
        assert!(!stage.root.exists());
    }
}
