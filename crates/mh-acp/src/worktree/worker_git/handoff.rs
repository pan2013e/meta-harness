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

async fn save_handoff_ref(
    sealed: &SealedWorkerGit,
    scratch: &Path,
    session: &str,
    preserve_files: bool,
) -> Result<String, AcpError> {
    let stage = &sealed.stage;
    let reference = format!(
        "refs/mh-recovery/{}/{}",
        super::super::sanitize_ref_component(session),
        retained::stage_id(&stage.root)?,
    );
    if preserve_files && !retained::operation_pending(&sealed.git_dir)? {
        sealed
            .commit_staged("checkpoint: preserve failed handoff index")
            .await?;
        sealed
            .checkpoint_if_dirty("git-broker", "preserve failed handoff files")
            .await?;
    }
    let head = off_branch::read_head(&stage.identity, &sealed.git_dir)?.oid;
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
}
