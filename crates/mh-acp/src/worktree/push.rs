use std::{path::Path, time::Duration};

use crate::AcpError;

use super::{git_value, review, workspace_git};

pub(crate) const SSH_BATCH: &str = "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no -o ClearAllForwardings=yes -o ForwardX11=no -o PermitLocalCommand=no";

/// Read the locally recorded difference between the primary checkout and its upstream.
pub async fn upstream_counts(root: &Path) -> Result<Option<(u32, u32)>, AcpError> {
    let (found, _, _) =
        super::run_git(root, &["rev-parse", "--verify", "--quiet", "@{upstream}"]).await?;
    if !found {
        return Ok(None);
    }
    let counts = super::git_value(
        root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            "HEAD...@{upstream}",
            "--",
        ],
    )
    .await?;
    let (ahead, behind) = counts
        .split_once('\t')
        .ok_or_else(|| AcpError::Git("Git returned invalid upstream counts.".into()))?;
    Ok(Some((
        ahead
            .parse()
            .map_err(|_| AcpError::Git("Git returned an invalid ahead count.".into()))?,
        behind
            .parse()
            .map_err(|_| AcpError::Git("Git returned an invalid behind count.".into()))?,
    )))
}

/// Refresh the single remote-tracking ref used by this checkout's current branch.
pub async fn fetch_project_upstream(root: &Path, remote_container: bool) -> Result<(), AcpError> {
    let branch = git_value(root, &["branch", "--show-current"]).await?;
    if branch.is_empty() {
        return Ok(());
    }
    let upstream = git_value(
        root,
        &[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await?;
    let Some((remote, refs)) = upstream.split_once('\0') else {
        return Ok(());
    };
    let Some((source, destination)) = refs.split_once('\0') else {
        return Ok(());
    };
    if remote.is_empty()
        || remote == "."
        || !source.starts_with("refs/heads/")
        || !destination.starts_with("refs/remotes/")
    {
        return Ok(());
    }
    let refspec = format!("+{source}:{destination}");
    let mut fetch = workspace_git(
        root,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-prune",
            "--no-write-fetch-head",
            "--refmap=",
            "--no-auto-maintenance",
            "--no-recurse-submodules",
            "--",
            remote,
            &refspec,
        ],
    );
    let protocols = if !remote_container {
        "https:http:ssh:file"
    } else if std::env::var_os("MH_ALLOW_REMOTE_SSH").as_deref() == Some("1".as_ref()) {
        "https:http:ssh"
    } else {
        "https:http"
    };
    fetch
        .env("GIT_ALLOW_PROTOCOL", protocols)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", SSH_BATCH);
    tokio::time::timeout(Duration::from_secs(10), review::git_prefix(fetch, 8192))
        .await
        .map_err(|_| AcpError::Timeout("Refreshing the project upstream.".into()))??;
    Ok(())
}

/// Publish one commit to the configured upstream of the primary checkout.
pub async fn push_project_checkout(
    root: &Path,
    remote_container: bool,
    expected_branch: Option<&str>,
    expected_head_sha: Option<&str>,
) -> Result<String, AcpError> {
    let branch = git_value(root, &["branch", "--show-current"]).await?;
    if branch.is_empty() {
        return Err(AcpError::Git("Check out a branch before pushing.".into()));
    }
    let head = git_value(root, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
    if expected_branch.is_some_and(|expected| expected != branch)
        || expected_head_sha.is_some_and(|expected| expected != head)
        || git_value(root, &["branch", "--show-current"]).await? != branch
    {
        return Err(AcpError::Git("The project branch or commit changed. Review its current state before pushing from Files.".into()));
    }

    let upstream = git_value(
        root,
        &[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await?;
    let (remote, destination) = upstream.split_once('\0').unwrap_or_default();
    let upstream_branch = destination
        .strip_prefix("refs/heads/")
        .filter(|branch| !branch.is_empty());
    let Some(upstream_branch) = upstream_branch.filter(|_| !remote.is_empty() && remote != ".")
    else {
        return Err(AcpError::Git(format!(
            "Configure a remote upstream for {branch} before pushing."
        )));
    };

    // An explicit object ID and one unforced refspec keep a moving checkout
    // and configured default push refspecs out of this operation.
    let refspec = format!("{head}:{destination}");
    let args = [
        "push",
        "--porcelain",
        "--no-verify",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "--",
        remote,
        &refspec,
    ];
    let (output, truncated) = tokio::time::timeout(Duration::from_secs(60), async {
        if let Some(result) = crate::ssh_worktrees::push_project(root, &args).await? {
            return Ok((result, false));
        }
        let mut command = workspace_git(root, &args);
        let protocols = if !remote_container {
            "https:http:ssh:file"
        } else if std::env::var_os("MH_ALLOW_REMOTE_SSH").as_deref() == Some("1".as_ref()) {
            command.env("GIT_SSH_COMMAND", SSH_BATCH);
            "https:http:ssh"
        } else {
            "https:http"
        };
        command
            .env("GIT_ALLOW_PROTOCOL", protocols)
            .env("GIT_TERMINAL_PROMPT", "0");
        review::git_prefix(command, 8192).await
    })
    .await
    .map_err(|_| {
        AcpError::Timeout(
            "Pushing to the project upstream. Check the remote before retrying.".into(),
        )
    })?
    .map_err(|error| match error {
        AcpError::Git(message) => push_error(&message),
        other => other,
    })?;

    if truncated {
        return Err(AcpError::Git(
            "Git returned an incomplete push result. Check the remote before retrying.".into(),
        ));
    }
    if output.lines().any(|line| line.starts_with("=\t")) {
        return Ok(format!(
            "{branch} is already up to date with {remote}/{upstream_branch}."
        ));
    }
    Ok(format!("Pushed {branch} to {remote}/{upstream_branch}."))
}

fn push_error(detail: &str) -> AcpError {
    let detail = detail.to_ascii_lowercase();
    let message = if detail.contains("non-fast-forward")
        || detail.contains("fetch first")
        || detail.contains("tip of your current branch is behind")
        || detail.contains("remote contains work")
    {
        "The upstream has changes that this commit does not include. Sync with the upstream before pushing."
    } else if detail.contains("authentication")
        || detail.contains("permission denied")
        || detail.contains("could not read username")
    {
        "The remote could not verify Git access. Check the credentials on the machine that hosts the project."
    } else {
        "Git could not push to the upstream. Check the remote configuration, access, and branch rules."
    };
    AcpError::Git(message.into())
}

#[cfg(test)]
mod upstream_tests {
    use super::*;
    use crate::worktree::{git_change, init_git_repo};

    #[tokio::test]
    async fn reads_primary_checkout_divergence_from_local_tracking_refs() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        init_git_repo(root).await.unwrap();
        assert_eq!(upstream_counts(root).await.unwrap(), None);
        let branch = git_value(root, &["branch", "--show-current"])
            .await
            .unwrap();
        let tracking = format!("refs/remotes/origin/{branch}");
        git_change(root, &["config", "remote.origin.url", "."])
            .await
            .unwrap();
        git_change(
            root,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
        )
        .await
        .unwrap();
        git_change(root, &["update-ref", &tracking, "HEAD"])
            .await
            .unwrap();
        git_change(
            root,
            &["branch", "--set-upstream-to", &format!("origin/{branch}")],
        )
        .await
        .unwrap();
        assert_eq!(upstream_counts(root).await.unwrap(), Some((0, 0)));
        git_change(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "--allow-empty",
                "-m",
                "Fixture commit",
            ],
        )
        .await
        .unwrap();
        assert_eq!(upstream_counts(root).await.unwrap(), Some((1, 0)));
    }
}
