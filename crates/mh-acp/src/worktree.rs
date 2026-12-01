use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use mh_core::{DiffStat, PromoteMode};

use crate::AcpError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoStatus {
    pub is_git_repo: bool,
    pub head_branch: Option<String>,
    pub head_sha: Option<String>,
    pub is_dirty: bool,
}

#[derive(Debug, Clone)]
pub struct IntegrationWorktree {
    pub branch: String,
    pub path: PathBuf,
    pub base_branch: Option<String>,
    pub base_commit_sha: String,
}

#[derive(Debug, Clone)]
pub struct MemberWorktree {
    pub branch: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub enum MergeOutcome {
    NoChanges,
    Clean {
        merged_sha: String,
        diff_stat: DiffStat,
        touched_files: Vec<String>,
    },
    Conflict {
        conflicting_files: Vec<String>,
        diff_preview: String,
        member_branch: String,
        member_commit: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDiffReport {
    pub integration_branch: String,
    pub base_branch: String,
    pub ahead_commits: u32,
    pub diff_stat: DiffStat,
    pub unified_diff: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromoteResult {
    pub mode: PromoteMode,
    pub target_branch: String,
    pub summary: String,
    pub new_head_sha: Option<String>,
}

pub fn sanitize_ref_component(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if s.is_empty() {
        "member".to_string()
    } else {
        s
    }
}

fn workspace_git(dir: &Path, args: &[&str]) -> tokio::process::Command {
    let mut command = crate::platform::background_command("git");
    // The desktop launcher holds the server's stdin open for shutdown signaling.
    command.stdin(std::process::Stdio::null());
    command.arg("-C").arg(dunce::simplified(dir)).args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        // Dirty checks protect files before worktree cleanup, regardless of the user's display preference.
        "-c",
        "status.showUntrackedFiles=normal",
    ]);
    if args.first() == Some(&"diff") {
        command
            .args(["diff", "--no-ext-diff", "--no-textconv"])
            .args(&args[1..]);
    } else {
        command.args(args);
    }
    command
}

async fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output, AcpError> {
    Ok(workspace_git(dir, args).output().await?)
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<(bool, String, String), AcpError> {
    let output = git_output(dir, args).await?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok((output.status.success(), stdout, stderr))
}

async fn run_git_with_author(
    dir: &Path,
    args: &[&str],
) -> Result<(bool, String, String), AcpError> {
    let mut cmd = workspace_git(dir, args);

    // Ensure automated commits succeed even if user hasn't set global git user.name/email in CI
    let has_name = run_git(dir, &["config", "user.name"])
        .await
        .map(|(ok, out, _)| ok && !out.is_empty())
        .unwrap_or(false);
    let has_email = run_git(dir, &["config", "user.email"])
        .await
        .map(|(ok, out, _)| ok && !out.is_empty())
        .unwrap_or(false);

    if !has_name {
        cmd.env("GIT_AUTHOR_NAME", "Meta-Harness")
            .env("GIT_COMMITTER_NAME", "Meta-Harness");
    }
    if !has_email {
        cmd.env("GIT_AUTHOR_EMAIL", "meta-harness@local")
            .env("GIT_COMMITTER_EMAIL", "meta-harness@local");
    }

    let output = cmd.output().await?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok((output.status.success(), stdout, stderr))
}

pub async fn inspect_repo(project_root: &Path) -> RepoStatus {
    let Ok((inside_ok, inside_out, _)) =
        run_git(project_root, &["rev-parse", "--is-inside-work-tree"]).await
    else {
        return RepoStatus {
            is_git_repo: false,
            head_branch: None,
            head_sha: None,
            is_dirty: false,
        };
    };

    if !inside_ok || inside_out != "true" {
        return RepoStatus {
            is_git_repo: false,
            head_branch: None,
            head_sha: None,
            is_dirty: false,
        };
    }

    let head_branch = run_git(
        project_root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await
    .ok()
    .filter(|(ok, s, _)| *ok && !s.is_empty() && s != "HEAD")
    .map(|(_, s, _)| s);

    let head_sha = run_git(project_root, &["rev-parse", "HEAD"])
        .await
        .ok()
        .filter(|(ok, s, _)| *ok && !s.is_empty())
        .map(|(_, s, _)| s);

    let is_dirty = run_git(project_root, &["status", "--porcelain"])
        .await
        .map(|(ok, s, _)| ok && !s.is_empty())
        .unwrap_or(false);

    RepoStatus {
        is_git_repo: true,
        head_branch,
        head_sha,
        is_dirty,
    }
}

/// Resolves the worktree containing a directory, including linked worktrees.
pub async fn repository_root(dir: &Path) -> Result<PathBuf, AcpError> {
    let output = git_output(dir, &["rev-parse", "--show-toplevel"]).await?;
    if !output.status.success() {
        return Err(AcpError::Git(format!(
            "Could not locate the repository root: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        )));
    }
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(path))
    };
    #[cfg(windows)]
    let path = Path::new(
        std::str::from_utf8(path.strip_suffix(b"\r").unwrap_or(path))
            .map_err(|error| AcpError::Git(format!("Invalid repository root: {error}")))?,
    );
    Ok(dunce::canonicalize(path)?)
}

pub async fn init_git_repo(project_root: &Path) -> Result<RepoStatus, AcpError> {
    let (ok, _, err) = run_git(project_root, &["init", "-b", "main"]).await?;
    if !ok {
        let (ok2, _, err2) = run_git(project_root, &["init"]).await?;
        if !ok2 {
            return Err(AcpError::Git(format!("git init failed: {err} / {err2}")));
        }
        let _ = run_git(project_root, &["checkout", "-b", "main"]).await;
    }

    // Ensure `.meta-harness/` is excluded before committing
    ensure_git_exclude(project_root).await?;

    let status = inspect_repo(project_root).await;
    if status.head_sha.is_none() {
        let (added, _, error) = run_git(project_root, &["add", "-A"]).await?;
        if !added {
            return Err(AcpError::Git(format!(
                "could not stage the initial files: {error}"
            )));
        }
        let (c_ok, _, c_err) = run_git_with_author(
            project_root,
            &[
                "commit",
                "--allow-empty",
                "-m",
                "chore: initialize repository",
            ],
        )
        .await?;
        if !c_ok {
            return Err(AcpError::Git(format!("initial commit failed: {c_err}")));
        }
    }

    Ok(inspect_repo(project_root).await)
}

async fn ensure_git_exclude(project_root: &Path) -> Result<(), AcpError> {
    let (ok, common_dir_str, err) =
        run_git(project_root, &["rev-parse", "--git-common-dir"]).await?;
    if !ok {
        return Err(AcpError::Git(format!("git-common-dir failed: {err}")));
    }
    let common_dir = if Path::new(&common_dir_str).is_absolute() {
        PathBuf::from(common_dir_str)
    } else {
        project_root.join(common_dir_str)
    };
    let info_dir = common_dir.join("info");
    tokio::fs::create_dir_all(&info_dir).await?;
    let exclude_path = info_dir.join("exclude");

    let existing = match tokio::fs::read(&exclude_path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if !existing
        .split(|byte| *byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == b".meta-harness/")
    {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exclude_path)
            .await?;
        let addition = if existing.is_empty() || existing.ends_with(b"\n") {
            b".meta-harness/\n".as_slice()
        } else {
            b"\n.meta-harness/\n"
        };
        file.write_all(addition).await?;
        file.flush().await?;
    }
    Ok(())
}

pub async fn ensure_session_integration_worktree(
    project_root: &Path,
    session_id: &str,
) -> Result<IntegrationWorktree, AcpError> {
    setup_integration_worktree(project_root, session_id, false).await
}

pub async fn create_session_integration_worktree(
    project_root: &Path,
    session_id: &str,
) -> Result<IntegrationWorktree, AcpError> {
    let dir = session_worktree_dir(project_root, session_id);
    tokio::fs::create_dir_all(project_root.join(".meta-harness/worktrees")).await?;
    // Reserve this session ID without adopting another session's files or archived branch.
    tokio::fs::create_dir(&dir).await?;
    let result = setup_integration_worktree(project_root, session_id, true).await;
    if result.is_err() {
        let _ = tokio::fs::remove_dir(&dir).await;
    }
    result
}

async fn setup_integration_worktree(
    project_root: &Path,
    session_id: &str,
    fresh: bool,
) -> Result<IntegrationWorktree, AcpError> {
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

    let sid = sanitize_ref_component(session_id);
    let branch = format!("mh/{sid}/integration");
    let wt_path = project_root
        .join(".meta-harness")
        .join("worktrees")
        .join(&sid)
        .join("_integration");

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
        if let Err(error) = git_change(project_root, &["worktree", "add", &wt_str, &branch]).await {
            if !branch_exists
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
        base_branch: status.head_branch,
        base_commit_sha: base_sha,
    })
}

/// Rolls back a checkout returned by create_session_integration_worktree before it became a session.
pub async fn discard_new_integration_worktree(
    project_root: &Path,
    checkout: &IntegrationWorktree,
) -> Result<(), AcpError> {
    let path = dunce::simplified(&checkout.path).to_string_lossy();
    git_change(project_root, &["worktree", "remove", &path]).await?;
    // Compare-and-delete leaves any concurrent commit on the branch recoverable.
    let branch_ref = format!("refs/heads/{}", checkout.branch);
    git_change(
        project_root,
        &["update-ref", "-d", &branch_ref, &checkout.base_commit_sha],
    )
    .await?;
    if let Some(parent) = checkout.path.parent() {
        tokio::fs::remove_dir(parent).await?;
    }
    Ok(())
}

async fn git_change(root: &Path, args: &[&str]) -> Result<(), AcpError> {
    let (ok, _, detail) = run_git(root, args).await?;
    if ok {
        Ok(())
    } else {
        Err(AcpError::Git(detail))
    }
}

fn session_worktree_dir(project_root: &Path, session_id: &str) -> PathBuf {
    project_root
        .join(".meta-harness")
        .join("worktrees")
        .join(sanitize_ref_component(session_id))
}

pub fn member_worktree_path(project_root: &Path, session_id: &str, handle: &str) -> PathBuf {
    session_worktree_dir(project_root, session_id)
        .join(format!("_exec_{}", sanitize_ref_component(handle)))
}

pub async fn ensure_member_worktree(
    project_root: &Path,
    session_id: &str,
    integration_branch: &str,
    handle: &str,
) -> Result<MemberWorktree, AcpError> {
    let sid = sanitize_ref_component(session_id);
    let h = sanitize_ref_component(handle);
    let branch = format!("mh/{sid}/exec-{h}");
    let wt_path = member_worktree_path(project_root, session_id, handle);

    if !wt_path.join(".git").exists() {
        if let Some(parent) = wt_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let wt_str = dunce::simplified(&wt_path).to_string_lossy().into_owned();
        let branch_ref = format!("refs/heads/{branch}");
        let (branch_exists, _, _) = run_git(
            project_root,
            &["show-ref", "--verify", "--quiet", &branch_ref],
        )
        .await?;
        let (ok, _, err) = if branch_exists {
            run_git(project_root, &["worktree", "add", &wt_str, &branch]).await?
        } else {
            run_git(
                project_root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &branch,
                    &wt_str,
                    integration_branch,
                ],
            )
            .await?
        };
        if !ok {
            return Err(AcpError::Git(format!(
                "failed to create member worktree for {handle}: {err}"
            )));
        }
    } else {
        let _ = sync_member_worktree(&wt_path, integration_branch).await;
    }

    Ok(MemberWorktree {
        branch,
        path: dunce::canonicalize(&wt_path).unwrap_or(wt_path),
    })
}

pub async fn sync_member_worktree(
    member_wt: &Path,
    integration_branch: &str,
) -> Result<(), AcpError> {
    let (ok, dirty, error) = run_git(member_wt, &["status", "--porcelain"]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "Could not inspect the member worktree: {error}"
        )));
    }
    if !dirty.is_empty() {
        return Ok(());
    }
    let (ff_ok, _, _) = run_git(member_wt, &["merge", "--ff-only", integration_branch]).await?;
    if !ff_ok {
        let (m_ok, _, error) =
            run_git_with_author(member_wt, &["merge", "--no-edit", integration_branch]).await?;
        if !m_ok {
            let _ = run_git(member_wt, &["merge", "--abort"]).await;
            return Err(AcpError::Git(format!(
                "Could not sync the member worktree: {error}"
            )));
        }
    }
    Ok(())
}

pub async fn worktree_has_merge(path: &Path) -> Result<bool, AcpError> {
    Ok(
        run_git(path, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"])
            .await?
            .0,
    )
}

pub async fn abort_worktree_merge(path: &Path) -> Result<(), AcpError> {
    let (ok, _, error) = run_git(path, &["merge", "--abort"]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "Could not abort the unfinished merge: {error}"
        )));
    }
    Ok(())
}

/// Auto-commits uncommitted edits in `member_wt` onto `member_branch` and attempts a
/// zero-token Git merge into `integration_wt`.
pub async fn integrate_member_turn(
    integration_wt: &Path,
    integration_branch: &str,
    member_wt: &Path,
    member_branch: &str,
    handle: &str,
    summary: &str,
    keep_conflict_for_orchestrator: bool,
) -> Result<MergeOutcome, AcpError> {
    commit_worktree_if_dirty(member_wt, handle, summary).await?;

    let range = format!("{integration_branch}..{member_branch}");
    let (cnt_ok, cnt_out, err) = run_git(integration_wt, &["rev-list", "--count", &range]).await?;
    if !cnt_ok {
        return Err(AcpError::Git(format!(
            "could not compare integration and member branches: {err}"
        )));
    }
    let ahead = cnt_out
        .parse::<u64>()
        .map_err(|error| AcpError::Git(format!("invalid branch commit count: {error}")))?;
    if ahead == 0 {
        return Ok(MergeOutcome::NoChanges);
    }

    let (status_ok, dirty, error) = run_git(integration_wt, &["status", "--porcelain"]).await?;
    if !status_ok {
        return Err(AcpError::Git(format!(
            "Could not inspect the integration worktree: {error}"
        )));
    }
    if !dirty.is_empty() {
        return Err(AcpError::Git(
            "The integration worktree has unsaved edits. Commit or discard those edits before integrating the member branch.".into(),
        ));
    }
    let before_merge = get_head_sha(integration_wt).await.ok_or_else(|| {
        AcpError::Git("Could not read the integration commit before merging.".into())
    })?;
    let (merge_ok, _, merge_err) =
        run_git_with_author(integration_wt, &["merge", "--no-edit", member_branch]).await?;

    if merge_ok {
        let merged_sha = get_head_sha(integration_wt).await.ok_or_else(|| {
            AcpError::Git("Could not read the integration commit after merging.".into())
        })?;
        let (diff_stat, touched_files) =
            compute_numstat_between(integration_wt, &before_merge, &merged_sha).await;
        return Ok(MergeOutcome::Clean {
            merged_sha,
            diff_stat,
            touched_files,
        });
    }

    let conflict_out = checked_diff_git(
        integration_wt,
        None,
        &["diff", "--name-only", "--diff-filter=U", "-z"],
    )
    .await?;
    let conflicting_files: Vec<String> = conflict_out
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();

    if conflicting_files.is_empty() {
        // Non-conflict merge failure (e.g., dirty integration worktree)
        let _ = run_git(integration_wt, &["merge", "--abort"]).await;
        return Err(AcpError::Git(format!("merge failed: {merge_err}")));
    }

    let (_, diff_raw, _) = run_git(integration_wt, &["diff"]).await?;
    let diff_preview: String = diff_raw.chars().take(12_000).collect();

    let merge_head = run_git(integration_wt, &["rev-parse", "--verify", "MERGE_HEAD"]).await;
    if !keep_conflict_for_orchestrator {
        abort_worktree_merge(integration_wt).await?;
    }
    let (ok, member_commit, error) = merge_head?;
    if !ok {
        return Err(AcpError::Git(format!(
            "Could not identify the conflicting commit: {error}"
        )));
    }

    Ok(MergeOutcome::Conflict {
        conflicting_files,
        diff_preview,
        member_branch: member_branch.to_string(),
        member_commit,
    })
}

pub async fn worktree_contains_commit(path: &Path, commit: &str) -> Result<bool, AcpError> {
    let (ok, _, error) = run_git(path, &["merge-base", "--is-ancestor", commit, "HEAD"]).await?;
    if !ok && !error.is_empty() {
        return Err(AcpError::Git(format!(
            "Could not verify the merged commit: {error}"
        )));
    }
    Ok(ok)
}

pub async fn get_head_sha(wt_path: &Path) -> Option<String> {
    run_git(wt_path, &["rev-parse", "HEAD"])
        .await
        .ok()
        .filter(|(ok, s, _)| *ok && !s.is_empty())
        .map(|(_, s, _)| s)
}

pub async fn clean_worktree_head(path: &Path) -> Result<String, AcpError> {
    let (ok, status, detail) = run_git(path, &["status", "--porcelain"]).await?;
    if !ok {
        return Err(AcpError::Git(detail));
    }
    if !status.is_empty() || worktree_has_merge(path).await? {
        return Err(AcpError::Git(
            "Commit workspace changes and finish any merge before forking the session.".into(),
        ));
    }
    get_head_sha(path)
        .await
        .ok_or_else(|| AcpError::Git("The workspace has no committed HEAD.".into()))
}

pub async fn compute_numstat_between(
    repo_dir: &Path,
    from_ref: &str,
    to_ref: &str,
) -> (DiffStat, Vec<String>) {
    let range = format!("{from_ref}..{to_ref}");
    let Ok(out) = checked_diff_git(repo_dir, None, &["diff", "--numstat", "-z", &range]).await
    else {
        return (DiffStat::default(), Vec::new());
    };
    parse_numstat(&out)
}

/// Auto-commits any uncommitted changes in `wt_path` and returns the resulting commit SHA,
/// cumulative diff stats against the prior HEAD, and list of touched files.
pub async fn commit_worktree_if_dirty(
    wt_path: &Path,
    handle: &str,
    summary: &str,
) -> Result<Option<(String, DiffStat, Vec<String>)>, AcpError> {
    if worktree_has_merge(wt_path).await? {
        return Err(AcpError::Git(
            "Finish or abort the in-progress merge before saving workspace changes.".into(),
        ));
    }
    let (ok, dirty, err) = run_git(wt_path, &["status", "--porcelain"]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "git status failed in {}: {err}",
            wt_path.display()
        )));
    }
    if dirty.is_empty() {
        return Ok(None);
    }

    ensure_git_exclude(wt_path).await?;
    let prev_sha = get_head_sha(wt_path).await;

    let (add_ok, _, add_err) = run_git(wt_path, &["add", "-A"]).await?;
    if !add_ok {
        return Err(AcpError::Git(format!("git add failed: {add_err}")));
    }

    let short_sum: String = summary
        .lines()
        .next()
        .unwrap_or("worktree updates")
        .chars()
        .take(64)
        .collect();
    let commit_msg = if short_sum.trim().is_empty() {
        format!("mh({handle}): turn updates")
    } else {
        format!("mh({handle}): {short_sum}")
    };

    let (commit_ok, _, commit_err) =
        run_git_with_author(wt_path, &["commit", "-m", &commit_msg]).await?;
    if !commit_ok {
        if commit_err.contains("nothing to commit") {
            return Ok(None);
        }
        return Err(AcpError::Git(format!("git commit failed: {commit_err}")));
    }

    let new_sha = get_head_sha(wt_path).await.unwrap_or_default();
    let (stat, files) = if let Some(prev) = prev_sha.as_deref()
        && !new_sha.is_empty()
    {
        compute_numstat_between(wt_path, prev, &new_sha).await
    } else {
        (DiffStat::default(), Vec::new())
    };

    Ok(Some((new_sha, stat, files)))
}

/// Saves every checkout before archiving, including shells opened without an ACP turn.
pub async fn checkpoint_session_worktrees(
    project_root: &Path,
    session_id: &str,
    title: &str,
) -> Result<(), AcpError> {
    let mut entries =
        match tokio::fs::read_dir(session_worktree_dir(project_root, session_id)).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await?.is_dir() && entry.path().join(".git").is_file() {
            commit_worktree_if_dirty(&entry.path(), "archive", title).await?;
        }
    }
    Ok(())
}

/// Resets an integration worktree to match a newly promoted commit SHA so subsequent
/// session diffs measure cleanly from the promoted state.
pub async fn reset_worktree_to_sha(wt_path: &Path, sha: &str) -> Result<(), AcpError> {
    let (ok, _, err) = run_git(wt_path, &["reset", "--hard", sha]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "failed to reset worktree to {sha}: {err}"
        )));
    }
    Ok(())
}

pub async fn get_session_diff(
    project_root: &Path,
    integration_wt: &Path,
    base_branch: Option<&str>,
    base_commit_sha: Option<&str>,
    integration_branch: &str,
) -> Result<SessionDiffReport, AcpError> {
    // Keep the review aligned with the session's recorded baseline and patch promotion.
    let resolved_base_sha = if let Some(sha) = base_commit_sha {
        sha.to_string()
    } else if let Some(br) = base_branch {
        match run_git(project_root, &["rev-parse", "--verify", br]).await {
            Ok((true, sha, _)) if !sha.is_empty() => sha,
            _ => "HEAD".to_string(),
        }
    } else {
        "HEAD".to_string()
    };

    let range = format!("{resolved_base_sha}..{integration_branch}");
    let (cnt_ok, cnt_out, _) = run_git(integration_wt, &["rev-list", "--count", &range]).await?;
    let ahead_commits: u32 = if cnt_ok {
        cnt_out.parse().unwrap_or(0)
    } else {
        0
    };

    let (raw_diff, diff_stat) = diff_worktree_snapshot(integration_wt, &resolved_base_sha).await?;

    const MAX_DIFF_BYTES: usize = 256 * 1024;
    let truncated = raw_diff.len() > MAX_DIFF_BYTES;
    let unified_diff = if truncated {
        raw_diff[..raw_diff.floor_char_boundary(MAX_DIFF_BYTES)].to_string()
    } else {
        raw_diff
    };

    Ok(SessionDiffReport {
        integration_branch: integration_branch.to_string(),
        base_branch: base_branch.unwrap_or(&resolved_base_sha).to_string(),
        ahead_commits,
        diff_stat,
        unified_diff,
        truncated,
    })
}

async fn diff_worktree_snapshot(
    worktree: &Path,
    base: &str,
) -> Result<(String, DiffStat), AcpError> {
    let untracked = checked_diff_git(
        worktree,
        None,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )
    .await?;
    let alternate = if untracked.is_empty() {
        None
    } else {
        Some(tempfile::tempdir()?)
    };
    let snapshot = alternate.as_ref().map(tempfile::TempDir::path);
    let mut args = vec!["diff"];
    if let Some(path) = snapshot {
        let source_objects = checked_diff_git(
            worktree,
            None,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
        )
        .await?;
        let info = path.join("objects/info");
        tokio::fs::create_dir_all(&info).await?;
        tokio::fs::write(info.join("alternates"), source_objects).await?;
        // Borrow existing Git objects and keep the snapshot's new objects in the temporary directory.
        checked_diff_git(worktree, Some(path), &["read-tree", "HEAD"]).await?;
        checked_diff_git(worktree, Some(path), &["add", "-A", "--"]).await?;
        args.push("--cached");
    }
    let mut stat_args = args.clone();
    args.extend([base, "--"]);
    stat_args.extend(["--numstat", "-z", base, "--"]);
    let (patch, stat) = tokio::try_join!(
        checked_diff_git(worktree, snapshot, &args),
        checked_diff_git(worktree, snapshot, &stat_args),
    )?;
    Ok((patch, parse_numstat(&stat).0))
}

async fn checked_diff_git(
    worktree: &Path,
    snapshot: Option<&Path>,
    args: &[&str],
) -> Result<String, AcpError> {
    let mut command = workspace_git(worktree, args);
    command.env("GIT_OPTIONAL_LOCKS", "0");
    if let Some(path) = snapshot {
        command.env("GIT_INDEX_FILE", dunce::simplified(&path.join("index")));
        command.env(
            "GIT_OBJECT_DIRECTORY",
            dunce::simplified(&path.join("objects")),
        );
    }
    let out = command.output().await?;
    if !out.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_numstat(out: &str) -> (DiffStat, Vec<String>) {
    let mut stat = DiffStat::default();
    let mut files = Vec::new();
    let mut records = out.split_terminator('\0');
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(insertions), Some(deletions), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if path.is_empty() {
            // With -z, renames and copies supply the old and new paths as separate records.
            let (Some(old), Some(new)) = (records.next(), records.next()) else {
                break;
            };
            files.extend([old.to_owned(), new.to_owned()]);
        } else {
            files.push(path.to_owned());
        }
        stat.files_changed += 1;
        stat.insertions += insertions.parse::<u32>().unwrap_or(0);
        stat.deletions += deletions.parse::<u32>().unwrap_or(0);
    }
    (stat, files)
}

pub async fn promote_session(
    project_root: &Path,
    base_branch: &str,
    base_commit_sha: &str,
    integration_branch: &str,
    mode: PromoteMode,
) -> Result<PromoteResult, AcpError> {
    // Older projects could be registered from a subdirectory. Git apply skips paths
    // outside its working directory, while the session branch represents the full tree.
    let root = repository_root(project_root).await?;
    let project_root = root.as_path();
    let (ok, dirty, error) = run_git(project_root, &["status", "--porcelain"]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "Could not inspect the project checkout: {error}"
        )));
    }
    if !dirty.is_empty() {
        return Err(AcpError::Git(
            "The project checkout has uncommitted changes. Commit or stash them before promoting session changes.".into(),
        ));
    }

    let (attached, branch, error) = run_git(
        project_root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await?;
    if !attached && !error.is_empty() {
        return Err(AcpError::Git(format!(
            "Could not read the project branch: {error}"
        )));
    }
    let current = if attached {
        branch.as_str()
    } else {
        "detached HEAD"
    };
    if current != base_branch {
        return Err(AcpError::Git(format!(
            "check out the session base branch '{base_branch}' before promoting (currently on '{current}')"
        )));
    }
    let target_branch = base_branch.to_string();

    match mode {
        PromoteMode::Merge => {
            let (ok, _, err) =
                run_git_with_author(project_root, &["merge", "--no-edit", integration_branch])
                    .await?;
            if !ok {
                let _ = run_git(project_root, &["merge", "--abort"]).await;
                return Err(AcpError::Git(format!("merge promotion failed: {err}")));
            }
            let sha = get_head_sha(project_root).await;
            Ok(PromoteResult {
                mode,
                target_branch: target_branch.clone(),
                summary: format!("Merged {integration_branch} into {target_branch}"),
                new_head_sha: sha,
            })
        }
        PromoteMode::Squash => {
            let (ok, _, err) =
                run_git(project_root, &["merge", "--squash", integration_branch]).await?;
            if !ok {
                let _ = run_git(project_root, &["reset", "--merge"]).await;
                return Err(AcpError::Git(format!("squash merge failed: {err}")));
            }
            let (unchanged, _, _) = run_git(project_root, &["diff", "--cached", "--quiet"]).await?;
            if unchanged {
                return Ok(PromoteResult {
                    mode,
                    target_branch,
                    summary: "No changes to squash".into(),
                    new_head_sha: get_head_sha(project_root).await,
                });
            }
            let msg = format!("feat(meta-harness): squash session {integration_branch}");
            let (c_ok, _, c_err) =
                run_git_with_author(project_root, &["commit", "-m", &msg]).await?;
            if !c_ok {
                let _ = run_git(project_root, &["reset", "--merge"]).await;
                return Err(AcpError::Git(format!("squash commit failed: {c_err}")));
            }
            let sha = get_head_sha(project_root).await;
            Ok(PromoteResult {
                mode,
                target_branch: target_branch.clone(),
                summary: format!("Squash-merged {integration_branch} into {target_branch}"),
                new_head_sha: sha,
            })
        }
        PromoteMode::Patch => {
            let range = format!("{base_commit_sha}..{integration_branch}");
            let diff_out = git_output(project_root, &["diff", "--binary", &range, "--"]).await?;
            if !diff_out.status.success() {
                return Err(AcpError::Git(
                    String::from_utf8_lossy(&diff_out.stderr).into_owned(),
                ));
            }
            if diff_out.stdout.is_empty() {
                return Ok(PromoteResult {
                    mode,
                    target_branch,
                    summary: "No patch changes to apply".into(),
                    new_head_sha: get_head_sha(project_root).await,
                });
            }

            let mut apply = workspace_git(project_root, &["apply", "-"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            let mut stdin = apply
                .stdin
                .take()
                .ok_or_else(|| AcpError::Git("git apply is missing stdin".into()))?;
            let (written, apply_res) = tokio::join!(
                async move {
                    use tokio::io::AsyncWriteExt;
                    stdin.write_all(&diff_out.stdout).await
                },
                apply.wait_with_output()
            );
            let apply_res = apply_res?;
            if !apply_res.status.success() {
                return Err(AcpError::Git(format!(
                    "git apply failed: {}",
                    String::from_utf8_lossy(&apply_res.stderr)
                )));
            }
            written?;
            Ok(PromoteResult {
                mode,
                target_branch,
                summary: format!("Applied uncommitted patch from {integration_branch}"),
                new_head_sha: None,
            })
        }
    }
}

/// Removes `.meta-harness/worktrees/<sid>` checkouts on disk while preserving
/// session Git branches (`refs/heads/mh/<sid>/*`) so archived sessions can be restored.
pub async fn prune_session_worktree_checkouts(
    project_root: &Path,
    session_id: &str,
) -> Result<(), AcpError> {
    let status = inspect_repo(project_root).await;
    if !status.is_git_repo {
        return Ok(());
    }

    let session_wt_dir = session_worktree_dir(project_root, session_id);

    if session_wt_dir.exists() {
        for attempt in 0..6 {
            if let Ok(mut rd) = tokio::fs::read_dir(&session_wt_dir).await {
                while let Ok(Some(entry)) = rd.next_entry().await {
                    let p = entry.path();
                    let kind = entry.file_type().await?;
                    if kind.is_dir() && p.join(".git").is_file() {
                        let p_str = dunce::simplified(&p).to_string_lossy().into_owned();
                        let _ =
                            run_git(project_root, &["worktree", "remove", "--force", &p_str]).await;
                    } else if kind.is_file()
                        && matches!(entry.file_name().to_str(), Some(".DS_Store" | "Thumbs.db"))
                    {
                        tokio::fs::remove_file(p).await?;
                    }
                }
            }
            if tokio::fs::remove_dir(&session_wt_dir).await.is_ok() || !session_wt_dir.exists() {
                break;
            }
            if attempt < 5 {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }

    if session_wt_dir.exists() {
        return Err(AcpError::Git(format!(
            "could not remove all session worktrees under {}",
            session_wt_dir.display()
        )));
    }

    git_change(project_root, &["worktree", "prune"]).await
}

pub async fn prune_session_worktrees(
    project_root: &Path,
    session_id: &str,
) -> Result<(), AcpError> {
    prune_session_worktree_checkouts(project_root, session_id).await?;
    let status = inspect_repo(project_root).await;
    if !status.is_git_repo {
        return Ok(());
    }

    let sid = sanitize_ref_component(session_id);
    let ref_prefix = format!("refs/heads/mh/{sid}/");
    let (ok, branches, detail) = run_git(
        project_root,
        &["for-each-ref", "--format=%(refname)", &ref_prefix],
    )
    .await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "Could not list session branches: {detail}"
        )));
    }
    let mut failures = Vec::new();
    for branch in branches
        .lines()
        .filter_map(|name| name.strip_prefix("refs/heads/"))
    {
        // Git refuses deletion when another checkout still has the branch open.
        if let Err(error) = git_change(project_root, &["branch", "-D", "--", branch]).await {
            failures.push(format!("{branch}: {error}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(AcpError::Git(format!(
            "Could not remove all session branches: {}",
            failures.join("\n")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cleanup_reports_a_branch_in_an_external_checkout_and_preserves_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        init_git_repo(&root).await.unwrap();
        let integration = create_session_integration_worktree(&root, "held")
            .await
            .unwrap();
        let member = ensure_member_worktree(&root, "held", &integration.branch, "codex")
            .await
            .unwrap();
        prune_session_worktree_checkouts(&root, "held")
            .await
            .unwrap();
        let external = tmp.path().join("my-checkout");
        git_change(
            &root,
            &[
                "worktree",
                "add",
                external.to_str().unwrap(),
                &member.branch,
            ],
        )
        .await
        .unwrap();
        let file = external.join("draft.txt");
        std::fs::write(&file, "ongoing work").unwrap();

        let error = prune_session_worktrees(&root, "held").await.unwrap_err();
        assert!(error.to_string().contains(&member.branch));
        assert_eq!(std::fs::read_to_string(file).unwrap(), "ongoing work");
        assert_eq!(
            run_git(&external, &["symbolic-ref", "--short", "HEAD"])
                .await
                .unwrap()
                .1,
            member.branch
        );
        assert!(
            !run_git(
                &root,
                &[
                    "show-ref",
                    "--verify",
                    &format!("refs/heads/{}", integration.branch)
                ]
            )
            .await
            .unwrap()
            .0
        );
    }

    #[tokio::test]
    async fn new_checkout_cannot_adopt_an_archived_branch_or_discard_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let old = create_session_integration_worktree(root, "archived")
            .await
            .unwrap();
        prune_session_worktree_checkouts(root, "archived")
            .await
            .unwrap();
        assert!(
            create_session_integration_worktree(root, "archived")
                .await
                .is_err()
        );
        assert!(!session_worktree_dir(root, "archived").exists());
        assert_eq!(
            run_git(root, &["rev-parse", &old.branch]).await.unwrap().1,
            old.base_commit_sha
        );

        let occupied = session_worktree_dir(root, "occupied").join("_integration");
        std::fs::create_dir_all(&occupied).unwrap();
        let user_file = occupied.join("keep");
        std::fs::write(&user_file, "existing").unwrap();
        assert!(
            ensure_session_integration_worktree(root, "occupied")
                .await
                .is_err()
        );
        assert!(
            !run_git(
                root,
                &["show-ref", "--verify", "refs/heads/mh/occupied/integration"]
            )
            .await
            .unwrap()
            .0
        );
        assert_eq!(std::fs::read_to_string(user_file).unwrap(), "existing");
    }

    #[test]
    fn numstat_preserves_git_paths_and_counts_a_rename_once() {
        let (stat, files) = parse_numstat("0\t0\t\0旧名.txt\0new\tname.txt\0-\t-\ta\nb.bin\0");
        assert_eq!(stat.files_changed, 2);
        assert_eq!((stat.insertions, stat.deletions), (0, 0));
        assert_eq!(files, ["旧名.txt", "new\tname.txt", "a\nb.bin"]);
    }

    #[tokio::test]
    async fn worktree_setup_preserves_existing_git_exclude_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(run_git(root, &["init"]).await.unwrap().0);
        let exclude = root.join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(&exclude, b"private/\r\nlegacy-\xff").unwrap();
        ensure_git_exclude(root).await.unwrap();
        ensure_git_exclude(root).await.unwrap();
        assert_eq!(
            std::fs::read(exclude).unwrap(),
            b"private/\r\nlegacy-\xff\n.meta-harness/\n"
        );
    }

    #[tokio::test]
    async fn archive_checkpoints_new_files_hidden_by_git_status_preferences() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let checkout = ensure_session_integration_worktree(root, "hidden")
            .await
            .unwrap();
        assert!(
            run_git(root, &["config", "status.showUntrackedFiles", "no"])
                .await
                .unwrap()
                .0
        );
        std::fs::write(checkout.path.join("未提交.txt"), "keep this work").unwrap();
        checkpoint_session_worktrees(root, "hidden", "Archive")
            .await
            .unwrap();
        prune_session_worktree_checkouts(root, "hidden")
            .await
            .unwrap();
        let restored = ensure_session_integration_worktree(root, "hidden")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(restored.path.join("未提交.txt")).unwrap(),
            "keep this work"
        );
    }

    #[tokio::test]
    async fn worktree_cleanup_removes_only_harmless_stray_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let checkout = ensure_session_integration_worktree(root, "stray")
            .await
            .unwrap();
        let session_dir = session_worktree_dir(root, "stray");
        std::fs::write(session_dir.join(".DS_Store"), "metadata").unwrap();
        std::fs::write(session_dir.join("Thumbs.db"), "metadata").unwrap();
        std::fs::write(session_dir.join("empty"), []).unwrap();
        let retained = session_dir.join("notes.txt");
        std::fs::write(&retained, "Keep this file").unwrap();

        assert!(
            prune_session_worktree_checkouts(root, "stray")
                .await
                .is_err()
        );
        assert!(!checkout.path.exists());
        assert_eq!(std::fs::read_dir(&session_dir).unwrap().count(), 2);
        assert!(session_dir.join("empty").exists());
        assert_eq!(
            std::fs::read_to_string(&retained).unwrap(),
            "Keep this file"
        );

        std::fs::remove_file(retained).unwrap();
        std::fs::remove_file(session_dir.join("empty")).unwrap();
        prune_session_worktree_checkouts(root, "stray")
            .await
            .unwrap();
        assert!(!session_dir.exists());
    }

    #[tokio::test]
    async fn integration_preserves_unsaved_edits_and_the_member_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let integration = ensure_session_integration_worktree(root, "dirty")
            .await
            .unwrap();
        let member = ensure_member_worktree(root, "dirty", &integration.branch, "codex")
            .await
            .unwrap();
        let original = get_head_sha(&integration.path).await.unwrap();
        let draft = integration.path.join("orchestrator-draft.txt");
        std::fs::write(&draft, "Partial work").unwrap();
        let member_file = member.path.join("finished.txt");
        std::fs::write(&member_file, "Finished work").unwrap();

        let error = integrate_member_turn(
            &integration.path,
            &integration.branch,
            &member.path,
            &member.branch,
            "codex",
            "Finished work",
            false,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("unsaved edits"));
        assert_eq!(std::fs::read_to_string(draft).unwrap(), "Partial work");
        assert_eq!(
            get_head_sha(&integration.path).await.as_deref(),
            Some(original.as_str())
        );
        assert_ne!(
            get_head_sha(&member.path).await.as_deref(),
            Some(original.as_str())
        );
        assert!(!worktree_has_merge(&integration.path).await.unwrap());
    }

    #[tokio::test]
    async fn automated_worktree_commits_skip_repository_hooks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let integration = ensure_session_integration_worktree(root, "hook-check")
            .await
            .unwrap();
        let hooks = root.join(".git/test-hooks");
        std::fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nexit 45\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(
            run_git(
                root,
                &[
                    "config",
                    "--local",
                    "core.hooksPath",
                    &hooks.to_string_lossy()
                ]
            )
            .await
            .unwrap()
            .0
        );
        std::fs::write(integration.path.join("change.txt"), "Fixture change\n").unwrap();
        assert!(
            commit_worktree_if_dirty(&integration.path, "mock", "Automatic commit")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn first_worktree_preserves_staged_files_and_the_unborn_branch_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(
            run_git(root, &["init", "-b", "development"])
                .await
                .unwrap()
                .0
        );
        std::fs::write(root.join("staged.txt"), "my staged change\n").unwrap();
        assert!(run_git(root, &["add", "staged.txt"]).await.unwrap().0);

        let worktree = ensure_session_integration_worktree(root, "unborn")
            .await
            .unwrap();
        assert_eq!(worktree.base_branch.as_deref(), Some("development"));
        assert!(!worktree.path.join("staged.txt").exists());
        assert_eq!(
            run_git(root, &["diff", "--cached", "--name-only"])
                .await
                .unwrap()
                .1,
            "staged.txt"
        );
    }

    #[tokio::test]
    async fn diff_includes_untracked_work_and_excludes_later_main_commits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let int = ensure_session_integration_worktree(root, "review")
            .await
            .unwrap();
        std::fs::write(root.join("upstream.txt"), "base advanced\n").unwrap();
        commit_worktree_if_dirty(root, "test", "Advance main")
            .await
            .unwrap();
        std::fs::write(int.path.join("draft.txt"), "session work\n").unwrap();
        let objects_before = run_git(root, &["count-objects"]).await.unwrap().1;

        let diff = get_session_diff(
            root,
            &int.path,
            int.base_branch.as_deref(),
            Some(&int.base_commit_sha),
            &int.branch,
        )
        .await
        .unwrap();
        assert_eq!(diff.diff_stat.files_changed, 1);
        assert!(diff.unified_diff.contains("+++ b/draft.txt"));
        assert!(!diff.unified_diff.contains("upstream.txt"));
        assert_eq!(
            run_git(root, &["count-objects"]).await.unwrap().1,
            objects_before
        );
        assert_eq!(
            run_git(&int.path, &["status", "--porcelain"])
                .await
                .unwrap()
                .1,
            "?? draft.txt"
        );
    }

    #[tokio::test]
    async fn legacy_nested_project_promotes_the_full_patch_and_checks_the_whole_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let subproject = root.join("sub");
        std::fs::create_dir(&subproject).unwrap();
        std::fs::write(subproject.join("inside.txt"), "base\n").unwrap();
        std::fs::write(root.join("outside.txt"), "base\n").unwrap();
        init_git_repo(root).await.unwrap();
        let checkout = ensure_session_integration_worktree(&subproject, "legacy")
            .await
            .unwrap();
        assert_eq!(
            repository_root(&subproject).await.unwrap(),
            dunce::canonicalize(root).unwrap()
        );
        assert_eq!(
            repository_root(&checkout.path).await.unwrap(),
            checkout.path
        );
        std::fs::write(checkout.path.join("sub/inside.txt"), "session\n").unwrap();
        std::fs::write(checkout.path.join("outside.txt"), "session\n").unwrap();
        commit_worktree_if_dirty(&checkout.path, "codex", "Change both files")
            .await
            .unwrap();
        assert!(
            run_git(root, &["config", "diff.relative", "true"])
                .await
                .unwrap()
                .0
        );
        assert!(
            run_git(root, &["config", "status.showUntrackedFiles", "no"])
                .await
                .unwrap()
                .0
        );
        let promote = || {
            promote_session(
                &subproject,
                checkout.base_branch.as_deref().unwrap(),
                &checkout.base_commit_sha,
                &checkout.branch,
                PromoteMode::Patch,
            )
        };
        let draft = root.join("draft.txt");
        std::fs::write(&draft, "uncommitted").unwrap();
        assert!(
            promote()
                .await
                .unwrap_err()
                .to_string()
                .contains("uncommitted")
        );
        std::fs::remove_file(draft).unwrap();
        promote().await.unwrap();
        assert_eq!(
            std::fs::read_to_string(subproject.join("inside.txt"))
                .unwrap()
                .trim_end(),
            "session"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("outside.txt"))
                .unwrap()
                .trim_end(),
            "session"
        );
        assert!(
            run_git(root, &["diff", "--cached", "--quiet"])
                .await
                .unwrap()
                .0
        );
    }

    #[tokio::test]
    async fn promotion_checks_the_base_branch_and_patch_leaves_index_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("source.txt"), "old value\n").unwrap();
        init_git_repo(root).await.unwrap();
        let int = ensure_session_integration_worktree(root, "promotion")
            .await
            .unwrap();
        let base = int.base_branch.as_deref().unwrap();
        std::fs::write(int.path.join("source.txt"), "new value \n").unwrap();
        assert!(
            run_git_with_author(&int.path, &["commit", "-am", "Edit source"])
                .await
                .unwrap()
                .0
        );

        let diff = get_session_diff(
            root,
            &int.path,
            Some(base),
            Some(&int.base_commit_sha),
            &int.branch,
        )
        .await
        .unwrap();
        assert!(diff.unified_diff.ends_with("+new value \n"));

        assert!(run_git(root, &["checkout", "-b", "other"]).await.unwrap().0);
        let result = promote_session(
            root,
            base,
            &int.base_commit_sha,
            &int.branch,
            PromoteMode::Merge,
        )
        .await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("currently on 'other'")
        );
        assert_eq!(
            get_head_sha(root).await.as_deref(),
            Some(int.base_commit_sha.as_str())
        );

        assert!(run_git(root, &["checkout", base]).await.unwrap().0);
        promote_session(
            root,
            base,
            &int.base_commit_sha,
            &int.branch,
            PromoteMode::Patch,
        )
        .await
        .unwrap();
        assert!(
            run_git(root, &["diff", "--cached", "--quiet"])
                .await
                .unwrap()
                .0
        );
        assert!(
            run_git(root, &["diff", "--quiet"])
                .await
                .is_ok_and(|(ok, _, _)| !ok)
        );
        assert_eq!(
            get_head_sha(root).await.as_deref(),
            Some(int.base_commit_sha.as_str())
        );
    }

    #[tokio::test]
    async fn worktree_isolation_clean_merge_and_conflict_detection() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("shared.txt"), "line1\nline2\nline3\n").unwrap();

        let status = init_git_repo(root).await.unwrap();
        assert!(status.is_git_repo);
        let base_sha = status.head_sha.unwrap();

        let int = ensure_session_integration_worktree(root, "s_test1")
            .await
            .unwrap();
        let wt_a = ensure_member_worktree(root, "s_test1", &int.branch, "codex")
            .await
            .unwrap();
        let wt_b = ensure_member_worktree(root, "s_test1", &int.branch, "claude")
            .await
            .unwrap();

        // Parallel disjoint edits auto-merge cleanly
        std::fs::write(wt_a.path.join("a.txt"), "from codex\n").unwrap();
        std::fs::write(wt_b.path.join("b.txt"), "from claude\n").unwrap();

        let res_a = integrate_member_turn(
            &int.path,
            &int.branch,
            &wt_a.path,
            &wt_a.branch,
            "codex",
            "add a.txt",
            true,
        )
        .await
        .unwrap();
        assert!(matches!(res_a, MergeOutcome::Clean { .. }));

        let res_b = integrate_member_turn(
            &int.path,
            &int.branch,
            &wt_b.path,
            &wt_b.branch,
            "claude",
            "add b.txt",
            true,
        )
        .await
        .unwrap();
        let MergeOutcome::Clean {
            diff_stat,
            touched_files,
            ..
        } = res_b
        else {
            panic!("expected the second executor's disjoint change to merge cleanly");
        };
        assert_eq!(touched_files, ["b.txt"]);
        assert_eq!(diff_stat.files_changed, 1);
        assert_eq!(diff_stat.insertions, 1);
        assert_eq!(diff_stat.deletions, 0);
        assert!(int.path.join("a.txt").exists());
        assert!(int.path.join("b.txt").exists());

        // Main checkout remains untouched until promote
        assert!(!root.join("a.txt").exists());

        // Overlapping edits produce MergeOutcome::Conflict
        sync_member_worktree(&wt_a.path, &int.branch).await.unwrap();
        sync_member_worktree(&wt_b.path, &int.branch).await.unwrap();
        std::fs::write(wt_a.path.join("shared.txt"), "codex-line1\nline2\nline3\n").unwrap();
        std::fs::write(wt_b.path.join("shared.txt"), "claude-line1\nline2\nline3\n").unwrap();

        let _ = integrate_member_turn(
            &int.path,
            &int.branch,
            &wt_a.path,
            &wt_a.branch,
            "codex",
            "edit shared",
            true,
        )
        .await
        .unwrap();
        let conflict = integrate_member_turn(
            &int.path,
            &int.branch,
            &wt_b.path,
            &wt_b.branch,
            "claude",
            "conflicting shared",
            false,
        )
        .await
        .unwrap();
        assert!(matches!(conflict, MergeOutcome::Conflict { .. }));

        // Promote clean state via Squash
        let promoted = promote_session(
            root,
            int.base_branch.as_deref().unwrap_or("main"),
            &base_sha,
            &int.branch,
            PromoteMode::Squash,
        )
        .await
        .unwrap();
        assert!(promoted.new_head_sha.is_some());
        assert!(root.join("a.txt").exists());
        assert!(root.join("b.txt").exists());

        prune_session_worktrees(root, "s_test1").await.unwrap();
        assert!(!root.join(".meta-harness/worktrees/s_test1").exists());
    }

    #[tokio::test]
    async fn dirty_commit_and_squash_promote_reset_clears_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("README.md"), "# Init\n").unwrap();
        init_git_repo(root).await.unwrap();

        let int = ensure_session_integration_worktree(root, "s_orch")
            .await
            .unwrap();
        let base = int.base_branch.as_deref().unwrap_or("main");

        // Orchestrator writes directly inside `_integration`
        std::fs::write(int.path.join("index.html"), "<h1>Hi</h1>\n").unwrap();
        let committed = commit_worktree_if_dirty(&int.path, "codex", "Build index page")
            .await
            .unwrap();
        assert!(committed.is_some());

        let before = get_session_diff(
            root,
            &int.path,
            Some(base),
            Some(&int.base_commit_sha),
            &int.branch,
        )
        .await
        .unwrap();
        assert_eq!(before.ahead_commits, 1);
        assert_eq!(before.diff_stat.files_changed, 1);
        assert!(before.unified_diff.contains("index.html"));

        let promoted = promote_session(
            root,
            base,
            &int.base_commit_sha,
            &int.branch,
            PromoteMode::Squash,
        )
        .await
        .unwrap();
        let new_sha = promoted.new_head_sha.unwrap();
        reset_worktree_to_sha(&int.path, &new_sha).await.unwrap();

        let after = get_session_diff(root, &int.path, Some(base), Some(&new_sha), &int.branch)
            .await
            .unwrap();
        assert_eq!(after.ahead_commits, 0);
        assert_eq!(after.diff_stat.files_changed, 0);
        assert!(after.unified_diff.trim().is_empty());
    }
}
