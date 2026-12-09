use super::{
    AcpError, Path, clean_target, git_output, git_value, promotion_commit, update_checkout,
};

#[derive(Debug, Clone)]
pub struct BaseUpdateStatus {
    pub base_head_sha: String,
    pub integration_head_sha: String,
    pub behind: u32,
    pub ahead: u32,
    pub can_fast_forward: bool,
    pub commit_subjects: Vec<String>,
    pub blocked_reason: Option<String>,
}

pub async fn base_update_status(
    root: &Path,
    base_branch: &str,
    baseline: &str,
    integration_branch: &str,
) -> Result<BaseUpdateStatus, AcpError> {
    let base_ref = format!("refs/heads/{base_branch}");
    let integration_ref = format!("refs/heads/{integration_branch}");
    let read_base = ["rev-parse", "--verify", "--end-of-options", &base_ref];
    let read_integration = [
        "rev-parse",
        "--verify",
        "--end-of-options",
        &integration_ref,
    ];
    let (base_head, integration_head) = tokio::try_join!(
        git_value(root, &read_base),
        git_value(root, &read_integration),
    )?;
    let on_base = format!("{baseline}..{base_head}");
    let on_integration = format!("{base_head}..{integration_head}");
    let log = ["log", "--format=%s", "-n", "25", &on_base, "--"];
    let (behind, ahead, subjects, baseline_is_ancestor, can_fast_forward) = tokio::try_join!(
        count(root, &on_base),
        count(root, &on_integration),
        git_value(root, &log),
        ancestor(root, baseline, &base_head),
        ancestor(root, &integration_head, &base_head),
    )?;
    Ok(BaseUpdateStatus {
        base_head_sha: base_head,
        integration_head_sha: integration_head,
        behind,
        ahead,
        can_fast_forward,
        commit_subjects: subjects.lines().map(str::to_owned).collect(),
        blocked_reason: (!baseline_is_ancestor).then(|| {
            "The base branch has been rewritten since this chat started. Reconcile its history before updating.".into()
        }),
    })
}

async fn count(root: &Path, range: &str) -> Result<u32, AcpError> {
    git_value(root, &["rev-list", "--count", range, "--"])
        .await?
        .parse()
        .map_err(|error| AcpError::Git(format!("Could not count commits: {error}")))
}

async fn ancestor(root: &Path, old: &str, new: &str) -> Result<bool, AcpError> {
    let output = git_output(root, &["merge-base", "--is-ancestor", old, new]).await?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        )),
    }
}

pub async fn apply_base_update(
    worktree: &Path,
    integration_branch: &str,
    base_branch: &str,
    status: &BaseUpdateStatus,
) -> Result<String, AcpError> {
    let old = &status.integration_head_sha;
    let base = &status.base_head_sha;
    if let Some(reason) = &status.blocked_reason {
        return Err(AcpError::Git(reason.clone()));
    }
    let remote = crate::ssh_worktrees::lookup(worktree);
    let _command = if let Some(remote) = &remote {
        let guard = remote.try_lock()?;
        if remote.has_local_edits() {
            return Err(AcpError::Git(
                "Commit the SSH integration edits before updating.".into(),
            ));
        }
        Some(guard)
    } else {
        None
    };
    if remote.is_some() {
        super::verify_managed_head_if_owned(worktree).await?;
        if super::worktree_has_merge(worktree).await? {
            return Err(AcpError::Git(
                "Finish the SSH checkout's current merge first.".into(),
            ));
        }
    } else {
        clean_target(worktree, integration_branch, old, Some(old)).await?;
    }
    let next = if status.can_fast_forward {
        base.clone()
    } else if ancestor(worktree, base, old).await? {
        old.clone()
    } else {
        let tree = merge_base_tree(worktree, old, base, base_branch).await?;
        promotion_commit(
            worktree,
            &tree,
            old,
            Some(base),
            &format!("Update session from {base_branch}"),
        )
        .await?
    };
    let current_base = git_value(
        worktree,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("refs/heads/{base_branch}"),
        ],
    )
    .await?;
    if current_base != *base {
        return Err(AcpError::Git(
            "The base branch has changed. Review the new commits before updating.".into(),
        ));
    }
    if next != *old {
        update_checkout(worktree, integration_branch, old, &next, Some(&next)).await?;
        if let Some(remote) = remote.as_ref() {
            if let Err(error) = remote.refresh_after_base_update(&next).await {
                tracing::warn!(%error, "The SSH branch advanced but refreshing the overlay failed");
            }
        } else if crate::virtual_worktrees::workspace(worktree).is_some() {
            crate::virtual_worktrees::advance_current(worktree, &next).await?;
        }
    }
    Ok(next)
}

async fn merge_base_tree(
    root: &Path,
    integration: &str,
    base: &str,
    branch: &str,
) -> Result<String, AcpError> {
    let output = git_output(
        root,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            integration,
            base,
        ],
    )
    .await?;
    let report = String::from_utf8_lossy(&output.stdout);
    if output.status.code() == Some(1) {
        return Err(AcpError::GitConflict {
            conflicting_files: report
                .lines()
                .skip(1)
                .take_while(|line| !line.is_empty())
                .take(20)
                .map(str::to_owned)
                .collect(),
            diff_preview: String::new(),
        });
    }
    if output.status.success() {
        return report
            .lines()
            .next()
            .map(str::to_owned)
            .ok_or_else(|| AcpError::Git("Git returned no merged tree.".into()));
    }
    if output.status.code() == Some(129) {
        return super::merged_session_tree(root, integration, base, branch).await;
    }
    Err(AcpError::Git(
        String::from_utf8_lossy(&output.stderr).trim().into(),
    ))
}

pub async fn clean_base_update_member(
    path: &Path,
    integration_head: &str,
) -> Result<bool, AcpError> {
    if crate::ssh_worktrees::lookup(path).is_some_and(|remote| remote.has_local_edits()) {
        return Ok(false);
    }
    let head = super::get_head_sha(path)
        .await
        .ok_or_else(|| AcpError::Git("The agent worktree head is unavailable.".into()))?;
    Ok(
        git_value(path, &["status", "--porcelain", "--untracked-files=normal"])
            .await?
            .is_empty()
            && !super::worktree_has_merge(path).await?
            && ancestor(path, &head, integration_head).await?,
    )
}
