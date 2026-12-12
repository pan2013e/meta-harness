use std::path::Path;

use super::{
    AcpError, CowWorktreeOptions, IntegrationWorktree, WorkspaceBackend, add_worktree,
    can_rollback_new_worktree_branch, clean_worktree_head, ensure_git_exclude, git_change,
    git_value, inspect_repo, integration_worktree_path, recovery, require_files_ref_backend,
    restore_workspace_backend, run_git, run_git_with_author, sanitize_ref_component,
    session_worktree_dir,
};

pub async fn ensure_session_integration_worktree(
    project_root: &Path,
    session_id: &str,
) -> Result<IntegrationWorktree, AcpError> {
    ensure_integration_with_cow(project_root, session_id, CowWorktreeOptions::default()).await
}

pub async fn ensure_integration_with_cow(
    project_root: &Path,
    session_id: &str,
    cow: CowWorktreeOptions<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    ensure_integration_with_backend(project_root, session_id, WorkspaceBackend::Native(cow)).await
}

pub async fn ensure_integration_with_backend(
    project_root: &Path,
    session_id: &str,
    backend: WorkspaceBackend<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    setup_integration_worktree(project_root, session_id, false, None, backend).await
}

pub async fn create_session_integration_worktree(
    project_root: &Path,
    session_id: &str,
) -> Result<IntegrationWorktree, AcpError> {
    create_integration_with_cow(project_root, session_id, CowWorktreeOptions::default()).await
}

pub async fn create_integration_with_cow(
    project_root: &Path,
    session_id: &str,
    cow: CowWorktreeOptions<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    create_integration_with_backend(project_root, session_id, WorkspaceBackend::Native(cow)).await
}

pub async fn create_integration_with_backend(
    project_root: &Path,
    session_id: &str,
    backend: WorkspaceBackend<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    create_reserved_integration(project_root, session_id, None, backend).await
}

pub(super) async fn create_reserved_integration(
    project_root: &Path,
    session_id: &str,
    base: Option<(Option<String>, String)>,
    backend: WorkspaceBackend<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    require_files_ref_backend(project_root).await?;
    let dir = session_worktree_dir(project_root, session_id);
    tokio::fs::create_dir_all(project_root.join(".meta-harness/worktrees")).await?;
    // Reserve this session ID without adopting another session's files or archived branch.
    tokio::fs::create_dir(&dir).await?;
    let result = setup_integration_worktree(project_root, session_id, true, base, backend).await;
    if result.is_err() {
        let _ = tokio::fs::remove_dir(&dir).await;
    }
    result
}

async fn setup_integration_worktree(
    project_root: &Path,
    session_id: &str,
    fresh: bool,
    base: Option<(Option<String>, String)>,
    backend: WorkspaceBackend<'_>,
) -> Result<IntegrationWorktree, AcpError> {
    if !fresh {
        require_files_ref_backend(project_root).await?;
    }
    let (base_branch, base_sha) = if let Some(base) = base {
        base
    } else {
        let status = inspect_repo(project_root).await;
        if !status.is_git_repo {
            return Err(AcpError::Git(
                "project is not a git repository; initialize git or use shared folder mode".into(),
            ));
        }
        let base_sha = match status.head_sha {
            Some(sha) => sha,
            None => {
                let (ok, _, err) = run_git_with_author(
                    project_root,
                    &[
                        "commit",
                        "--only",
                        "--allow-empty",
                        "-m",
                        "chore: initial empty base commit",
                    ],
                )
                .await?;
                if !ok {
                    return Err(AcpError::Git(format!("failed to create base HEAD: {err}")));
                }
                inspect_repo(project_root)
                    .await
                    .head_sha
                    .ok_or_else(|| AcpError::Git("repository still has no HEAD commit".into()))?
            }
        };

        ensure_git_exclude(project_root).await?;
        (status.head_branch, base_sha)
    };

    let sid = sanitize_ref_component(session_id);
    let branch = format!("mh/{sid}/integration");
    let wt_path = integration_worktree_path(project_root, session_id);

    if !fresh
        && !wt_path.join(".git").is_file()
        && crate::virtual_worktrees::workspace(&wt_path).is_none()
    {
        recovery::recover_checkouts(project_root, session_id, Some(&wt_path)).await?;
    }
    if !fresh && wt_path.join(".git").is_file() {
        restore_workspace_backend(project_root, &wt_path, &branch, backend).await?;
    }
    if fresh || !wt_path.join(".git").exists() {
        if let Some(parent) = wt_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let wt_str = dunce::simplified(&wt_path).to_string_lossy().into_owned();
        let branch_ref = format!("refs/heads/{branch}");
        let branch_exists = !fresh
            && run_git(project_root, &["rev-parse", "--verify", &branch_ref])
                .await
                .is_ok_and(|(ok, _, _)| ok);
        if !branch_exists {
            // The empty old value makes this an exclusive creation even across app processes.
            git_change(project_root, &["update-ref", &branch_ref, &base_sha, ""]).await?;
        }
        if let Err(error) = add_worktree(
            project_root,
            project_root,
            &wt_path,
            &wt_str,
            &branch,
            backend,
        )
        .await
        {
            if !branch_exists
                && can_rollback_new_worktree_branch(&wt_path).await
                && let Err(cleanup) =
                    git_change(project_root, &["update-ref", "-d", &branch_ref, &base_sha]).await
            {
                return Err(AcpError::Git(format!(
                    "{error}. Could not remove the new branch: {cleanup}"
                )));
            }
            return Err(error);
        }
    }

    Ok(IntegrationWorktree {
        branch,
        path: dunce::canonicalize(&wt_path).unwrap_or(wt_path),
        base_branch,
        base_commit_sha: base_sha,
    })
}

/// Rolls back a checkout returned by create_session_integration_worktree before it became a session.
pub async fn discard_new_integration_worktree(
    project_root: &Path,
    checkout: &IntegrationWorktree,
) -> Result<(), AcpError> {
    let virtual_backing = crate::virtual_worktrees::has_virtual_backing(&checkout.path);
    let changed = match crate::virtual_worktrees::workspace(&checkout.path) {
        Some(workspace) => {
            !workspace.dirty_paths().is_empty()
                || clean_worktree_head(&checkout.path).await? != checkout.base_commit_sha
        }
        None if virtual_backing => {
            crate::virtual_worktrees::has_dirty_backing(&checkout.path)?
                || git_value(&checkout.path, &["rev-parse", "--verify", "HEAD"]).await?
                    != checkout.base_commit_sha
        }
        _ => false,
    };
    if changed {
        return Err(AcpError::Git(
            "The virtual checkout has changes. Preserve or save them before removing it.".into(),
        ));
    }
    let unmounted = crate::virtual_worktrees::unmount(&checkout.path).await?;
    let path = dunce::simplified(&checkout.path).to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    if virtual_backing || unmounted {
        let mut backing = tokio::fs::read_dir(&checkout.path).await?;
        if let Some(entry) = backing.next_entry().await?
            && entry.file_name() == ".git"
            && entry.file_type().await?.is_file()
            && backing.next_entry().await?.is_none()
        {
            // The tracked files were visible through the mount. Git sees their
            // absence after unmount as deletions in this empty backing directory.
            args.push("--force");
        }
    }
    args.push(&path);
    git_change(project_root, &args).await?;
    // Compare-and-delete leaves any concurrent commit on the branch recoverable.
    let branch_ref = format!("refs/heads/{}", checkout.branch);
    git_change(
        project_root,
        &["update-ref", "-d", &branch_ref, &checkout.base_commit_sha],
    )
    .await?;
    if virtual_backing || unmounted {
        crate::virtual_worktrees::discard_new_backing(&checkout.path).await?;
    }
    if let Some(parent) = checkout.path.parent() {
        tokio::fs::remove_dir(parent).await?;
    }
    Ok(())
}
