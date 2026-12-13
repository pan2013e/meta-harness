use std::{collections::HashSet, path::Path};

use serde::Serialize;

use super::{
    AcpError, IntegrationWorktree, VerifiedCheckout, WorkspaceBackend, create_reserved_integration,
    git_change, git_command_with_stdin, git_output, git_value, git_with_stdin, review::git_prefix,
    sanitize_ref_component, verify_managed_checkout, wait_for_git, workspace_git,
};

const HISTORY_LIMIT: usize = 100;
const MAX_UNDO_COMMITS: usize = 500;
const MAX_UNDO_PATCH: usize = 256 * 1024;

#[derive(Serialize)]
pub struct SavedRevision {
    pub sha: String,
    pub subject: String,
    pub committed_at: i64,
    #[serde(skip)]
    pub first_parent: Option<String>,
}

pub async fn integration_tip(repo: &Path, branch: &str) -> Result<String, AcpError> {
    git_value(
        repo,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
    .await
}

fn history_range(tip: &str, base: Option<&str>) -> String {
    base.map_or_else(|| tip.to_owned(), |base| format!("{base}..{tip}"))
}

pub async fn saved_revisions(
    repo: &Path,
    tip: &str,
    base: Option<&str>,
) -> Result<Vec<SavedRevision>, AcpError> {
    let range = history_range(tip, base);
    let revisions = git_value(
        repo,
        &[
            "log",
            "--first-parent",
            "--no-notes",
            "--no-show-signature",
            "--format=%H%x00%ct%x00%P%x00%s",
            &format!("--max-count={HISTORY_LIMIT}"),
            &range,
            "--",
        ],
    )
    .await?;
    let mut versions: Vec<_> = parse_revisions(&revisions)
        .filter(|revision| !revision.subject.starts_with("mh(archive):"))
        .collect();
    if let Some(base) = base {
        versions.extend(describe_revisions(repo, [base]).await?);
    }
    Ok(versions)
}

pub async fn in_recent_history(
    repo: &Path,
    tip: &str,
    base: Option<&str>,
    revision: &str,
) -> Result<bool, AcpError> {
    if Some(revision) == base {
        return Ok(true);
    }
    let history = first_parent_history(repo, &history_range(tip, base), HISTORY_LIMIT).await?;
    Ok(history.lines().any(|sha| sha == revision))
}

async fn first_parent_history(repo: &Path, range: &str, limit: usize) -> Result<String, AcpError> {
    git_value(
        repo,
        &[
            "rev-list",
            "--first-parent",
            &format!("--max-count={limit}"),
            range,
            "--",
        ],
    )
    .await
}

fn parse_revisions(output: &str) -> impl Iterator<Item = SavedRevision> {
    output.lines().filter_map(|line| {
        let mut fields = line.splitn(4, '\0');
        Some(SavedRevision {
            sha: fields.next()?.to_owned(),
            committed_at: fields.next()?.parse().ok()?,
            first_parent: fields.next()?.split_whitespace().next().map(str::to_owned),
            subject: fields.next()?.to_owned(),
        })
    })
}

pub async fn describe_revisions<'a>(
    repo: &Path,
    revisions: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<SavedRevision>, AcpError> {
    let mut input = revisions.into_iter().collect::<Vec<_>>().join("\n");
    if input.is_empty() {
        return Ok(Vec::new());
    }
    input.push('\n');
    let output = git_with_stdin(
        repo,
        &[
            "log",
            "--no-walk=unsorted",
            "--no-notes",
            "--no-show-signature",
            "--format=%H%x00%ct%x00%P%x00%s",
            "--stdin",
        ],
        input.as_bytes(),
    )
    .await?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(parse_revisions(&String::from_utf8_lossy(&output.stdout)).collect())
}

pub async fn retain_revision(repo: &Path, session: &str, sha: &str) -> Result<(), AcpError> {
    let session = sanitize_ref_component(session);
    git_change(
        repo,
        &[
            "update-ref",
            &format!("refs/mh-versions/{session}/{sha}"),
            sha,
        ],
    )
    .await
}

pub async fn drop_retained_revisions(repo: &Path, session: &str) -> Result<(), AcpError> {
    let prefix = format!("refs/mh-versions/{}/", sanitize_ref_component(session));
    let refs = git_value(repo, &["for-each-ref", "--format=%(refname)", &prefix]).await?;
    for reference in refs.lines() {
        git_change(repo, &["update-ref", "-d", reference]).await?;
    }
    Ok(())
}

pub async fn create_historical_checkout(
    source: &Path,
    destination: &Path,
    session: &str,
    sha: &str,
) -> Result<IntegrationWorktree, AcpError> {
    let standalone = source != destination;
    if standalone {
        tokio::fs::create_dir_all(destination.parent().ok_or_else(|| {
            AcpError::Git("The Quick Session has no workspace directory.".into())
        })?)
        .await?;
        tokio::fs::create_dir(destination).await?;
    }
    let result = async {
        if standalone {
            git_change(destination, &["init", "-b", "main"]).await?;
            let path = dunce::simplified(source)
                .to_str()
                .ok_or_else(|| AcpError::Git("Invalid Quick Session repository path.".into()))?;
            git_change(
                destination,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--no-write-fetch-head",
                    "--",
                    path,
                    sha,
                ],
            )
            .await?;
            // The fresh Quick Session owns its objects and has no remote or alternates.
            git_change(destination, &["reset", "--hard", sha]).await?;
        }
        if standalone {
            super::ensure_git_exclude(destination).await?;
        }
        create_reserved_integration(
            destination,
            session,
            Some((standalone.then(|| "main".into()), sha.to_owned())),
            WorkspaceBackend::Native(Default::default()),
        )
        .await
    }
    .await;
    if standalone
        && result.is_err()
        && let Err(error) = tokio::fs::remove_dir_all(destination).await
    {
        tracing::warn!(%error, "Could not remove the discarded historical Quick Session");
    }
    result
}

#[derive(Serialize)]
pub struct UndoPreview {
    pub expected_head: String,
    pub unified_diff: String,
}

#[derive(Clone, Copy)]
pub enum UndoBoundary<'a> {
    Integration { previous_head: &'a str },
    Commit { session_base: &'a str },
}

pub async fn preview_undo(
    repo: &Path,
    checkout: &Path,
    sha: &str,
    boundary: UndoBoundary<'_>,
) -> Result<UndoPreview, AcpError> {
    let verified = checked_undo_checkout(repo, checkout).await?;
    let (_, diff) = undo_tree(checkout, verified.head(), sha, boundary).await?;
    Ok(UndoPreview {
        expected_head: verified.head().to_owned(),
        unified_diff: diff,
    })
}

pub async fn apply_undo(
    repo: &Path,
    checkout: &Path,
    sha: &str,
    boundary: UndoBoundary<'_>,
    expected_head: &str,
) -> Result<String, AcpError> {
    let verified = checked_undo_checkout(repo, checkout).await?;
    let head = verified.head();
    if head != expected_head {
        return Err(AcpError::Git(
            "The workspace changed. Open a new undo preview.".into(),
        ));
    }
    let (tree, _) = undo_tree(checkout, head, sha, boundary).await?;
    let commit = super::promotion_commit(
        checkout,
        &tree,
        head,
        None,
        &format!("Undo change {}", &sha[..12]),
    )
    .await?;
    let branch = verified
        .managed_ref()
        .strip_prefix("refs/heads/")
        .ok_or_else(|| AcpError::Git("The workspace has no managed branch.".into()))?;
    // Lock the expected HEAD and its index through checkout and publication.
    // The same Git transaction used by base updates protects ignored files.
    super::update_checkout(checkout, branch, head, &commit, Some(&commit)).await?;
    Ok(commit)
}

async fn checked_undo_checkout(repo: &Path, checkout: &Path) -> Result<VerifiedCheckout, AcpError> {
    let verified = verify_managed_checkout(repo, checkout).await?;
    verified.require_managed_head()?;
    let branch = verified
        .managed_ref()
        .strip_prefix("refs/heads/")
        .ok_or_else(|| AcpError::Git("The workspace has no managed branch.".into()))?;
    if super::archive::unfinished_operation(&verified).await?
        || super::project_checkout(checkout, Some(branch), verified.head())
            .await?
            .blocked_reason
            .is_some()
    {
        return Err(AcpError::Git(
            "Save workspace changes and finish any Git operation before undoing a change.".into(),
        ));
    }
    Ok(verified)
}

async fn undo_tree(
    checkout: &Path,
    head: &str,
    sha: &str,
    boundary: UndoBoundary<'_>,
) -> Result<(String, String), AcpError> {
    let blocked = || {
        AcpError::Git(
        "This change cannot be isolated in the current history. Try this version in a new chat.".into()
    )
    };
    let too_old = || {
        AcpError::Git(
            "This change is too far back to undo here. Try this version in a new chat.".into(),
        )
    };
    let inferred_base = match boundary {
        UndoBoundary::Commit { session_base } => Some(session_base),
        UndoBoundary::Integration { .. } => None,
    };
    let log = first_parent_history(
        checkout,
        &history_range(head, inferred_base),
        MAX_UNDO_COMMITS + 1,
    )
    .await?;
    let commits: Vec<_> = log.lines().collect();
    let position = commits.iter().position(|id| *id == sha).ok_or_else(|| {
        if commits.len() > MAX_UNDO_COMMITS {
            too_old()
        } else {
            blocked()
        }
    })?;
    let parent = match boundary {
        UndoBoundary::Integration { previous_head } => {
            let span = first_parent_history(
                checkout,
                &history_range(sha, Some(previous_head)),
                MAX_UNDO_COMMITS + 1,
            )
            .await?;
            verify_first_parent_boundary(checkout, &span, previous_head).await?;
            previous_head.to_owned()
        }
        UndoBoundary::Commit { session_base } => {
            verify_first_parent_boundary(checkout, &log, session_base).await?;
            git_value(checkout, &["rev-parse", &format!("{sha}^1")])
                .await
                .map_err(|_| blocked())?
        }
    };
    let changes = git_value(
        checkout,
        &[
            "diff",
            "--raw",
            "--ignore-submodules=none",
            "--no-renames",
            "-z",
            &parent,
            sha,
            "--",
        ],
    )
    .await?;
    if changes.split_terminator('\0').step_by(2).any(|record| {
        record
            .trim_start_matches(':')
            .split_whitespace()
            .take(2)
            .any(|mode| mode == "160000")
    }) {
        return Err(blocked());
    }
    let affected = diff_paths(checkout, &parent, sha).await?;
    if affected.is_empty() {
        return Err(AcpError::Git(
            "This revision did not change tracked files.".into(),
        ));
    }
    // --no-renames reports both sides of a move. Check all later first-parent
    // deltas, including edits that were subsequently reverted.
    for pair in commits[..=position].windows(2) {
        let later = diff_paths(checkout, pair[1], pair[0]).await?;
        if later.iter().any(|path| {
            affected.iter().any(|original| {
                let path = path.to_lowercase();
                let original = original.to_lowercase();
                path == original
                    || path
                        .strip_prefix(&original)
                        .is_some_and(|tail| tail.starts_with('/'))
                    || original
                        .strip_prefix(&path)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
        }) {
            return Err(AcpError::Git(
                "A later change touched the same files. Try this version in a new chat.".into(),
            ));
        }
    }

    // With no later touches to these paths, restoring their exact first-parent
    // entries into a scratch index is the selective inverse. This preserves
    // binary objects and file modes without round-tripping through a text patch.
    let scratch = tempfile::tempdir()?;
    let index = scratch.path().join("index");
    let run = |args: &[&str]| {
        let mut command = workspace_git(checkout, args);
        command.env("GIT_INDEX_FILE", dunce::simplified(&index));
        command.env("GIT_LITERAL_PATHSPECS", "1");
        command
    };
    let loaded = wait_for_git(run(&["read-tree", head]), false).await?;
    if !loaded.status.success() {
        return Err(blocked());
    }
    let paths: Vec<_> = affected
        .iter()
        .flat_map(|path| path.as_bytes().iter().copied().chain(std::iter::once(0)))
        .collect();
    let restored = git_command_with_stdin(
        run(&[
            "restore",
            "--staged",
            "--ignore-skip-worktree-bits",
            &format!("--source={parent}"),
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ]),
        &paths,
    )
    .await?;
    if !restored.status.success() {
        return Err(blocked());
    }
    let written = wait_for_git(run(&["write-tree"]), false).await?;
    if !written.status.success() {
        return Err(blocked());
    }
    let tree = String::from_utf8_lossy(&written.stdout).trim().to_owned();
    let (diff, truncated) = git_prefix(
        workspace_git(
            checkout,
            &[
                "diff",
                "--no-color",
                "--no-renames",
                "--no-relative",
                "--ignore-submodules=none",
                "--submodule=short",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                head,
                &tree,
                "--",
            ],
        ),
        MAX_UNDO_PATCH,
    )
    .await?;
    if truncated {
        return Err(AcpError::Git(
            "This reversal is too large to preview. Try this version in a new chat.".into(),
        ));
    }
    if diff.is_empty() {
        return Err(blocked());
    }
    Ok((tree, diff))
}

async fn verify_first_parent_boundary(
    checkout: &Path,
    history: &str,
    boundary: &str,
) -> Result<(), AcpError> {
    let last = history.lines().last();
    if let Some(last) = last
        && git_value(checkout, &["rev-parse", &format!("{last}^1")])
            .await
            .is_ok_and(|parent| parent == boundary)
    {
        return Ok(());
    }
    let message = if history.lines().count() > MAX_UNDO_COMMITS {
        "This change is too far back to undo here. Try this version in a new chat."
    } else {
        "This change cannot be isolated in the current history. Try this version in a new chat."
    };
    Err(AcpError::Git(message.into()))
}

async fn diff_paths(checkout: &Path, base: &str, head: &str) -> Result<HashSet<String>, AcpError> {
    let output = git_output(
        checkout,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "--ignore-submodules=none",
            "-z",
            base,
            head,
            "--",
        ],
    )
    .await?;
    let paths = String::from_utf8(output.stdout).map_err(|_| {
        AcpError::Git("The history contains a path that cannot be previewed safely.".into())
    })?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(paths.split_terminator('\0').map(str::to_owned).collect())
}
