use super::*;

#[derive(Default, Serialize)]
pub struct GitHandoffReport {
    reported_commit: Option<String>,
    commit_exists: bool,
    changes: Option<GitHandoffChanges>,
    recovery_ref: Option<String>,
}

#[derive(Default, Serialize)]
struct GitHandoffChanges {
    staged: ChangedPaths,
    unstaged: ChangedPaths,
    untracked: ChangedPaths,
}

#[derive(Default, Serialize)]
struct ChangedPaths {
    count: usize,
    paths: Vec<String>,
}

impl ChangedPaths {
    fn push(&mut self, path: &[u8]) {
        self.count += 1;
        if self.paths.len() < 100 {
            self.paths.push(String::from_utf8_lossy(path).into_owned());
        }
    }
}

impl WorkerGitStage {
    pub async fn failed_handoff_report(
        &self,
        checkout: Option<&VerifiedCheckout>,
        session: &str,
        preserve_files: bool,
        save_ref: bool,
    ) -> GitHandoffReport {
        let mut report = GitHandoffReport::default();
        let source = retained::snapshot_path(&self.root).ok();
        report.reported_commit = source
            .as_deref()
            .and_then(|git| off_branch::read_head(&self.identity, git).ok())
            .map(|head| head.oid);

        let Some(checkout) = checkout else {
            return report;
        };
        let snapshot = retained::snapshot_stage(&self.root, checkout).await;
        let (identity, scratch) = match snapshot {
            Ok(view) => {
                report.commit_exists = report.reported_commit.is_some();
                view
            }
            Err(error) => {
                tracing::warn!(%error, "Could not verify the private Git state after handoff failure");
                if let Some(oid) = &report.reported_commit {
                    report.commit_exists = common_command(
                        &self.identity,
                        &["cat-file", "-e", &format!("{oid}^{{commit}}")],
                    )
                    .status()
                    .await
                    .is_ok_and(|status| status.success());
                }
                match snapshot::public_snapshot(checkout).await {
                    Ok(view) => view,
                    Err(error) => {
                        tracing::warn!(%error, "Could not read the managed Git state after handoff failure");
                        return report;
                    }
                }
            }
        };
        let git = scratch.path().join("git");
        if let Err(error) = install_exclude(&git, self.original_exclude.clone()).await {
            tracing::warn!(%error, "Could not load repository exclusions for the failed handoff report");
            return report;
        }
        match report_changes(&identity, &git).await {
            Ok(changes) => report.changes = Some(changes),
            Err(error) => {
                tracing::warn!(%error, "Could not list Git changes after handoff failure")
            }
        }
        if save_ref {
            let sealed = SealedWorkerGit {
                stage: WorkerGitStage {
                    root: self.root.clone(),
                    identity,
                    original_index: self.original_index.clone(),
                    original_exclude: self.original_exclude.clone(),
                    previous_stages: Vec::new(),
                    ignored_fetched_history: false,
                },
                git_dir: git.clone(),
                environment: self.identity.git_environment(&git),
                ignored_fetched_history: false,
            };
            match save_handoff_ref(&sealed, scratch.path(), session, preserve_files).await {
                Ok(reference) => report.recovery_ref = Some(reference),
                Err(error) => {
                    tracing::warn!(%error, "Could not save a recovery ref after handoff failure")
                }
            }
        }
        report
    }
}

async fn report_changes(identity: &Identity, git: &Path) -> Result<GitHandoffChanges, AcpError> {
    let output = checked_output(
        view_command(
            identity,
            git,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .await?,
    )?;
    let mut changes = GitHandoffChanges::default();
    for record in output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let [index, worktree, b' ', path @ ..] = record else {
            return Err(git_error(
                "Invalid status record in the failed handoff report.",
            ));
        };
        if [*index, *worktree] == *b"??" {
            changes.untracked.push(path);
        } else {
            if *index != b' ' {
                changes.staged.push(path);
            }
            if *worktree != b' ' {
                changes.unstaged.push(path);
            }
        }
    }
    Ok(changes)
}

const RECOVERY_FILE: &str = "handoff-recovery";

pub(super) fn recorded_recovery_ref(stage: &Path) -> Result<Option<String>, AcpError> {
    optional_metadata(&stage.join(RECOVERY_FILE))?
        .map(|bytes| String::from_utf8(bytes).map_err(io::Error::other))
        .transpose()
        .map_err(Into::into)
}

fn recovery_ref(session: &str, stage: &Path) -> Result<String, AcpError> {
    Ok(format!(
        "refs/mh-recovery/{}/{}",
        super::super::sanitize_ref_component(session),
        retained::stage_id(stage)?,
    ))
}

fn checkout_session(identity: &Identity) -> Option<&str> {
    identity
        .managed_ref
        .strip_prefix("refs/heads/mh/")?
        .split_once('/')
        .map(|(session, _)| session)
}

pub(super) fn handoff_ref(
    identity: &Identity,
    stage: &Path,
) -> Result<Option<(String, String)>, AcpError> {
    let Some(session) = checkout_session(identity) else {
        return Ok(None);
    };
    let reference = recovery_ref(session, stage)?;
    let output = common_command(identity, &["rev-parse", "--verify", "--quiet", &reference])
        .into_std()
        .output()?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    let oid = String::from_utf8(checked_output(output)?).map_err(io::Error::other)?;
    let oid = oid.trim();
    if !identity.is_oid(oid) {
        return Err(git_error("Invalid handoff recovery commit."));
    }
    Ok(Some((reference, oid.to_owned())))
}

pub(super) fn available_recorded_handoff(
    identity: &Identity,
    stage: &Path,
) -> Result<Option<String>, AcpError> {
    Ok(verified_handoff(identity, stage)?.map(|(_, oid)| oid))
}

pub(super) fn verified_handoff(
    identity: &Identity,
    stage: &Path,
) -> Result<Option<(String, String)>, AcpError> {
    let Some(expected) = recorded_recovery_ref(stage)? else {
        return Ok(None);
    };
    let Some((reference, actual)) = handoff_ref(identity, stage)? else {
        return Ok(None);
    };
    if actual != expected {
        return Err(git_error("The Git handoff recovery ref changed."));
    }
    Ok(Some((reference, actual)))
}

pub(super) fn retire_handoff_ref(stage: &Path, identity: &Identity) -> Result<(), AcpError> {
    if let Some((reference, oid)) = handoff_ref(identity, stage)? {
        if let Some(recorded) = recorded_recovery_ref(stage)?
            && recorded != oid
        {
            return Err(git_error("The Git handoff recovery ref changed."));
        }
        checked_output(
            common_command(
                identity,
                &["update-ref", "--no-deref", "-d", &reference, &oid],
            )
            .into_std()
            .output()?,
        )?;
    }
    remove_file_if_present(&stage.join(RECOVERY_FILE))?;
    Ok(())
}

pub(in crate::worktree) async fn remove_session_handoff_refs(
    repo: &Path,
    session: &str,
) -> Result<(), AcpError> {
    let prefix = format!(
        "refs/mh-recovery/{}/",
        super::super::sanitize_ref_component(session)
    );
    let mut list = trusted_git();
    list.current_dir(repo)
        .args(["for-each-ref", "--format=%(refname) %(objectname)", &prefix]);
    for entry in text(list).await?.lines() {
        let (reference, oid) = entry
            .split_once(' ')
            .ok_or_else(|| git_error("Invalid handoff recovery ref."))?;
        if reference
            .strip_prefix(&prefix)
            .is_some_and(|turn| valid_id(turn).is_ok())
        {
            let mut delete = trusted_git();
            delete
                .current_dir(repo)
                .args(["update-ref", "--no-deref", "-d", reference, oid]);
            text(delete).await?;
        }
    }
    Ok(())
}

fn changed_paths(identity: &Identity, from: &str, to: &str) -> Result<Vec<u8>, AcpError> {
    checked_output(
        common_command(
            identity,
            &[
                "diff",
                "--no-ext-diff",
                "--no-renames",
                "--ignore-submodules=none",
                "--name-only",
                "-z",
                from,
                to,
                "--",
            ],
        )
        .into_std()
        .output()?,
    )
}

fn retire_integrated_handoff(
    stage: &Path,
    identity: &Identity,
    candidate: &str,
) -> Result<(), AcpError> {
    let Some(recovered) = available_recorded_handoff(identity, stage)? else {
        return Ok(());
    };
    let ancestor = common_command(
        identity,
        &["merge-base", "--is-ancestor", &recovered, candidate],
    )
    .into_std()
    .output()?;
    if !ancestor.status.success() {
        if ancestor.status.code() != Some(1) {
            checked_output(ancestor)?;
        }
        // Matching the final tree cannot prove that an intermediate staged
        // snapshot is safe to discard.
        let count = checked_output(
            common_command(
                identity,
                &["rev-list", "--count", &recovered, "--not", &identity.base],
            )
            .into_std()
            .output()?,
        )?;
        if count != b"1\n" {
            return Ok(());
        }
        let changed = changed_paths(identity, &identity.base, &recovered)?;
        let different = changed_paths(identity, &recovered, candidate)?;
        let different: std::collections::HashSet<_> = different
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .collect();
        if changed
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .any(|path| different.contains(path))
        {
            return Ok(());
        }
    }
    retire_handoff_ref(stage, identity)
}

pub(super) fn retire_checkout_recovery(stage: &Path, identity: &Identity, candidate: &str) {
    let cleanup = || -> Result<(), AcpError> {
        let parent = stage
            .parent()
            .ok_or_else(|| git_error("Missing Git stage directory."))?;
        for previous in retained::stage_paths(parent)? {
            if let Ok(recorded) = retained::identity_at(&previous, None)
                && same_checkout(&recorded, identity)
                && let Err(error) = retire_integrated_handoff(&previous, &recorded, candidate)
                    .and_then(|()| checkpoint::retire_fingerprint(&previous, identity))
            {
                tracing::warn!(%error, "Could not retire earlier Git recovery state");
            }
        }
        Ok(())
    };
    if let Err(error) = cleanup() {
        tracing::warn!(%error, "Could not enumerate earlier Git recovery state");
    }
}

async fn save_handoff_ref(
    sealed: &SealedWorkerGit,
    scratch: &Path,
    session: &str,
    preserve_files: bool,
) -> Result<String, AcpError> {
    let stage = &sealed.stage;
    let reference = recovery_ref(session, &stage.root)?;
    if let Some((_, oid)) = handoff_ref(&stage.identity, &stage.root)? {
        scoped_file::replace(&stage.root.join(RECOVERY_FILE), oid.as_bytes())?;
        return Ok(reference);
    }
    if preserve_files && !retained::operation_pending(&sealed.git_dir)? {
        sealed
            .commit_staged("checkpoint: preserve failed handoff index")
            .await?;
        sealed
            .checkpoint_if_dirty("git-broker", "preserve failed handoff files")
            .await?;
    }
    let head = off_branch::read_head(&stage.identity, &sealed.git_dir)?.oid;
    scoped_file::replace(&stage.root.join(RECOVERY_FILE), head.as_bytes())?;
    retained::save_recovery_ref(
        &stage.identity,
        &sealed.git_dir,
        &scratch.join("handoff.pack"),
        &head,
        &reference,
    )
    .await?;
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[tokio::test]
    async fn reports_and_preserves_a_failed_handoffs_index_and_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let project = root.join("repo");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("tracked"), "base").unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "handoff")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_failed", None)
            .await
            .unwrap();
        let private = stage.root.join("private");
        std::fs::write(checkout.path.join("tracked"), "staged").unwrap();
        text(view_command(&stage.identity, &private, &["add", "tracked"]))
            .await
            .unwrap();
        std::fs::write(checkout.path.join("tracked"), "unstaged").unwrap();
        std::fs::write(checkout.path.join("other"), "untracked").unwrap();

        let report = stage
            .failed_handoff_report(Some(&verified), "handoff", true, true)
            .await;
        assert_eq!(report.reported_commit.as_deref(), Some(verified.head()));
        assert!(report.commit_exists);
        let changes = report.changes.unwrap();
        assert_eq!(changes.staged.paths, ["tracked"]);
        assert_eq!(changes.unstaged.paths, ["tracked"]);
        assert_eq!(changes.untracked.paths, ["other"]);
        let reference = report.recovery_ref.unwrap();
        let saved = retained::save_interrupted_branch(
            &verified,
            &root.join("data"),
            "turn_failed",
            "handoff",
        )
        .await
        .unwrap();
        assert_eq!(
            text(common_command(&stage.identity, &["rev-parse", &saved]))
                .await
                .unwrap(),
            text(common_command(&stage.identity, &["rev-parse", &reference]))
                .await
                .unwrap()
        );
        for (revision, contents) in [
            (format!("{reference}^:tracked"), "staged"),
            (format!("{reference}:tracked"), "unstaged"),
            (format!("{reference}:other"), "untracked"),
        ] {
            assert_eq!(
                text(common_command(&stage.identity, &["show", &revision]))
                    .await
                    .unwrap(),
                contents
            );
        }
        assert_eq!(
            text(common_command(
                &stage.identity,
                &["rev-parse", &stage.identity.managed_ref]
            ))
            .await
            .unwrap(),
            verified.head()
        );
    }
    #[tokio::test]
    async fn retires_handoff_refs_after_publication_recovery_or_export() {
        for action in [
            "changed",
            "publish",
            "unrelated",
            "apply",
            "discard",
            "delete",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(temp.path()).unwrap();
            let repo = root.join("repo");
            let data = root.join("data");
            std::fs::create_dir(&repo).unwrap();
            init_git_repo(&repo).await.unwrap();
            let checkout = create_session_integration_worktree(&repo, "handoff")
                .await
                .unwrap();
            let verified = verify_managed_checkout(&repo, &checkout.path)
                .await
                .unwrap();
            let stage = WorkerGitStage::prepare(&verified, &data, "turn_failed", None)
                .await
                .unwrap();
            std::fs::write(checkout.path.join("survived"), "recovery contents").unwrap();
            let reference = stage
                .failed_handoff_report(Some(&verified), "handoff", true, true)
                .await
                .recovery_ref
                .unwrap();
            let (_, recovered) = handoff_ref(&stage.identity, &stage.root).unwrap().unwrap();
            match action {
                "changed" => {
                    text(common_command(
                        &stage.identity,
                        &["update-ref", &reference, verified.head()],
                    ))
                    .await
                    .unwrap();
                    let _healthy = WorkerGitStage::prepare(&verified, &data, "turn_healthy", None)
                        .await
                        .unwrap();
                    let list = retained::interrupted_stages(&verified, &data, |_| true)
                        .await
                        .unwrap();
                    assert!(
                        list.iter()
                            .any(|entry| entry.turn_id == "turn_healthy" && entry.readable)
                    );
                    assert!(list.iter().any(|entry| {
                        entry
                            .error
                            .as_deref()
                            .is_some_and(|error| error.contains("ref changed"))
                    }));
                    assert!(
                        retained::save_interrupted_branch(
                            &verified,
                            &data,
                            "turn_failed",
                            "handoff"
                        )
                        .await
                        .is_err()
                    );
                    continue;
                }
                "publish" | "unrelated" => {
                    let later = WorkerGitStage::prepare(&verified, &data, "turn_later", None)
                        .await
                        .unwrap();
                    if action == "unrelated" {
                        std::fs::remove_file(checkout.path.join("survived")).unwrap();
                        std::fs::write(checkout.path.join("other"), "independent edit").unwrap();
                    }
                    let sealed = later.seal().await.unwrap();
                    sealed
                        .checkpoint_if_dirty("codex", "Finish the work")
                        .await
                        .unwrap();
                    sealed
                        .prepare_publication(&verified)
                        .await
                        .unwrap()
                        .publish(&verified)
                        .await
                        .unwrap();
                }
                "delete" => {
                    crate::worktree::cleanup_session_checkouts(
                        &repo,
                        "handoff",
                        &data,
                        crate::worktree::CleanupIntent::Delete,
                    )
                    .await
                    .unwrap();
                    let bundle = std::fs::read_dir(data.join("workspace-recovery"))
                        .unwrap()
                        .map(|entry| entry.unwrap().path())
                        .find(|path| path.join("objects.pack").exists())
                        .unwrap();
                    let unpacked = root.join("unpacked");
                    std::fs::create_dir(&unpacked).unwrap();
                    init_git_repo(&unpacked).await.unwrap();
                    index_pack(
                        crate::worktree::workspace_git(
                            &unpacked,
                            &["index-pack", "--stdin", "--strict"],
                        ),
                        &bundle.join("objects.pack"),
                    )
                    .await
                    .unwrap();
                    assert_eq!(
                        text(crate::worktree::workspace_git(
                            &unpacked,
                            &["show", &format!("{recovered}:survived")]
                        ))
                        .await
                        .unwrap(),
                        "recovery contents"
                    );
                }
                _ => retained::recover_interrupted_branch(
                    &verified,
                    &data,
                    "turn_failed",
                    action == "apply",
                )
                .await
                .unwrap(),
            }
            if action == "unrelated" {
                let current = verify_managed_checkout(&repo, &checkout.path)
                    .await
                    .unwrap();
                assert!(retained::has_interrupted_stage(&current, &data, "turn_failed").unwrap());
                assert_eq!(
                    handoff_ref(&stage.identity, &stage.root)
                        .unwrap()
                        .unwrap()
                        .1,
                    recovered
                );
                continue;
            }
            if action == "apply" {
                assert_eq!(
                    text(crate::worktree::workspace_git(
                        &checkout.path,
                        &["show", "HEAD:survived"]
                    ))
                    .await
                    .unwrap(),
                    "recovery contents",
                );
            }
            assert!(
                !crate::worktree::workspace_git(
                    &repo,
                    &["show-ref", "--verify", "--quiet", &reference]
                )
                .status()
                .await
                .unwrap()
                .success(),
                "{action} left {reference}"
            );
        }
    }
}
