use std::{path::Path, time::Duration};

use crate::AcpError;

use super::{git_value, review, workspace_git};

pub(crate) const SSH_BATCH: &str = "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no -o ClearAllForwardings=yes -o ForwardX11=no -o PermitLocalCommand=no";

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
