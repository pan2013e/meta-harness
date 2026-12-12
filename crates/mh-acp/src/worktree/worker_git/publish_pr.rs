//! Prepare PRs in a private broker view without updating a managed ref or index.
use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishPrRequest {
    pub commit: Option<String>,
    pub paths: Option<Vec<PathBuf>>,
    pub base: String,
    pub branch: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Debug, Serialize)]
pub struct PublishedPr {
    pub url: String,
    pub commit: String,
    pub base: String,
    pub branch: String,
}

impl PublishPrRequest {
    async fn validate(&self) -> Result<(), AcpError> {
        let valid_paths = self.paths.as_ref().is_none_or(|paths| {
            !paths.is_empty()
                && paths.len() <= 1000
                && paths.iter().all(|path| {
                    let mut parts = path.components();
                    matches!(parts.next(), Some(std::path::Component::Normal(_)))
                        && path
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                        && !path.components().any(|part| part.as_os_str() == ".git")
                })
        });
        if (self.commit.is_some() && self.paths.is_some()) || !valid_paths {
            return Err(git_error(
                "Select one commit or a list of workspace-relative paths.",
            ));
        }
        if self.title.trim().is_empty()
            || self.title.len() > 256
            || self.body.len() > 65536
            || self.title.contains('\0')
            || self.body.contains('\0')
        {
            return Err(git_error(
                "Supply a PR title up to 256 bytes and a body up to 64 KiB.",
            ));
        }
        if self.base == self.branch {
            return Err(git_error("The PR base and head branches must differ."));
        }
        for branch in [&self.base, &self.branch] {
            if branch.starts_with('-') || branch.starts_with("refs/") || branch.len() > 255 {
                return Err(git_error(
                    "Use short Git branch names for the PR base and head.",
                ));
            }
            let mut command = trusted_git();
            command.args(["check-ref-format", &format!("refs/heads/{branch}")]);
            if !command.status().await?.success() {
                return Err(git_error(format!("Invalid Git branch name: {branch}")));
            }
        }
        Ok(())
    }
}

impl WorkerGitStage {
    pub async fn publish_pr(
        &self,
        checkout: &VerifiedCheckout,
        grant: &crate::AgentGitHubGrant,
        request: PublishPrRequest,
    ) -> Result<PublishedPr, AcpError> {
        request.validate().await?;
        check_public_base(&self.identity, checkout)?;
        let scratch = tempfile::Builder::new().prefix("publish-pr-").tempdir_in(
            self.root
                .parent()
                .ok_or_else(|| git_error("Missing Git stage directory."))?,
        )?;
        let git = scratch.path().join("git");
        let identity = &self.identity;
        init_repository(identity, &git).await?;
        seed_refs(identity, &git).await?;
        install_exclude(&git, self.original_exclude.clone()).await?;
        materialize_snapshot(identity, &self.root.join("private"), &git, false).await?;
        let source = select_change(self, &git, &request).await?;

        // Use the validated project origin. Worker config and ambient URL
        // rewrites cannot change the destination of the broker's push.
        seed_github_origin(identity, &git).await?;
        let remote = text(view_command(
            identity,
            &git,
            &["remote", "get-url", "--all", "origin"],
        ))
        .await
        .map_err(|_| git_error("PR publishing requires a verified HTTPS GitHub origin."))?;
        let push = text(view_command(
            identity,
            &git,
            &["remote", "get-url", "--push", "--all", "origin"],
        ))
        .await?;
        if push != remote || !valid_github_origin(&remote) {
            return Err(git_error(
                "The project's GitHub fetch and push origins must match.",
            ));
        }
        let repository = remote.trim_start_matches("https://github.com/");
        let repository = repository.strip_suffix(".git").unwrap_or(repository);
        let refspec = format!("refs/heads/{}:refs/mh-pr/base", request.base);
        let mut fetch = view_command(
            identity,
            &git,
            &[
                "-c",
                "http.followRedirects=false",
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--",
                &remote,
                &refspec,
            ],
        );
        github_environment(&mut fetch, grant, true);
        checked_output(network_output(fetch).await?)?;
        let remote_base = text(view_command(
            identity,
            &git,
            &["rev-parse", "refs/mh-pr/base"],
        ))
        .await?;
        let candidate = rebuild_change(self, &git, &remote_base, &source, &request.title).await?;
        publish_head(
            identity,
            &git,
            &remote,
            &request.branch,
            &candidate,
            |command| {
                github_environment(command, grant, true);
            },
        )
        .await?;

        let url = open_pull_request(repository, &request, grant, scratch.path(), &candidate)
            .await
            .map_err(|error| {
                git_error(format!(
                    "Pushed {candidate} to {}, but could not confirm the PR: {error}",
                    request.branch
                ))
            })?;
        Ok(PublishedPr {
            url,
            commit: candidate,
            base: request.base,
            branch: request.branch,
        })
    }
}

async fn publish_head(
    identity: &Identity,
    git: &Path,
    remote: &str,
    branch: &str,
    candidate: &str,
    configure_transport: impl Fn(&mut Command),
) -> Result<(), AcpError> {
    let reference = format!("refs/heads/{branch}");
    let mut lookup = view_command(
        identity,
        git,
        &[
            "-c",
            "http.followRedirects=false",
            "ls-remote",
            "--refs",
            "--",
            remote,
            &reference,
        ],
    );
    configure_transport(&mut lookup);
    let advertised = checked_output(network_output(lookup).await?)?;
    if advertised == format!("{candidate}\t{reference}\n").as_bytes() {
        return Ok(());
    }
    if !advertised.is_empty() {
        return Err(git_error(format!(
            "Remote branch {branch} already exists at a different commit. Choose a new PR head branch."
        )));
    }

    // Require creation even if a concurrent writer adds a branch we could fast-forward.
    let lease = format!("--force-with-lease={reference}:");
    let refspec = format!("{candidate}:{reference}");
    let mut push = view_command(
        identity,
        git,
        &[
            "-c",
            "http.followRedirects=false",
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            &lease,
            "--",
            remote,
            &refspec,
        ],
    );
    configure_transport(&mut push);
    checked_output(network_output(push).await?)?;
    Ok(())
}

struct Change {
    parent: String,
    commit: String,
}

async fn select_change(
    stage: &WorkerGitStage,
    git: &Path,
    request: &PublishPrRequest,
) -> Result<Change, AcpError> {
    let identity = &stage.identity;
    if let Some(paths) = &request.paths {
        // Keep files tracked by HEAD even if they match ignore rules. Skip
        // only already-committed deletions when refreshing the selected paths.
        text(view_command(identity, git, &["read-tree", "HEAD"])).await?;
        let mut refresh = Vec::new();
        for path in paths {
            if std::fs::symlink_metadata(identity.checkout.join(path))
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                let listed = async |revision: &str| -> Result<bool, AcpError> {
                    let mut command =
                        view_command(identity, git, &["ls-tree", "-z", revision, "--"]);
                    command.env("GIT_LITERAL_PATHSPECS", "1").arg(path);
                    Ok(!checked_output(command.output().await?)?.is_empty())
                };
                if !listed("HEAD").await? && listed(&identity.base).await? {
                    continue;
                }
            }
            refresh.push(path);
        }
        if !refresh.is_empty() {
            let mut add = view_command(identity, git, &["add", "-A", "--"]);
            add.env("GIT_LITERAL_PATHSPECS", "1").args(refresh);
            text(add).await?;
        }
        let selected = text(view_command(identity, git, &["write-tree"])).await?;
        let mut reset = view_command(identity, git, &["read-tree", &identity.base]);
        text(reset).await?;
        // The base tree supplies every unselected path, excluding unrelated
        // changes committed elsewhere on the worker branch.
        reset = view_command(
            identity,
            git,
            &[
                "diff",
                "--binary",
                "--full-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                &identity.base,
                &selected,
                "--",
            ],
        );
        reset.env("GIT_LITERAL_PATHSPECS", "1").args(paths);
        let patch = checked_output(reset.output().await?)?;
        if patch.is_empty() {
            return Err(git_error("There are no changes in the selected paths."));
        }
        checked_output(
            git_command_with_stdin(
                view_command(identity, git, &["apply", "--cached", "--whitespace=nowarn"]),
                &patch,
            )
            .await?,
        )?;
        let tree = text(view_command(identity, git, &["write-tree"])).await?;
        let commit = commit_tree(
            stage,
            git,
            &tree,
            &identity.base,
            "Selected workspace changes",
        )
        .await?;
        return Ok(Change {
            parent: identity.base.clone(),
            commit,
        });
    }
    let requested = request.commit.as_deref().unwrap_or("HEAD");
    if requested != "HEAD" && !identity.is_oid(requested) {
        return Err(git_error(
            "Select HEAD or a full commit ID from the managed checkout.",
        ));
    }
    let commit = text(view_command(
        identity,
        git,
        &["rev-parse", "--verify", &format!("{requested}^{{commit}}")],
    ))
    .await?;
    let parents = text(view_command(
        identity,
        git,
        &["show", "-s", "--format=%P", &commit],
    ))
    .await?;
    let parent = match parents.split_ascii_whitespace().next() {
        Some(parent) => parent.to_owned(),
        None => text(view_command(identity, git, &["mktree"])).await?,
    };
    Ok(Change { parent, commit })
}

async fn rebuild_change(
    stage: &WorkerGitStage,
    git: &Path,
    base: &str,
    change: &Change,
    title: &str,
) -> Result<String, AcpError> {
    let identity = &stage.identity;
    let output = view_command(
        identity,
        git,
        &[
            "merge-tree",
            "--write-tree",
            "--no-messages",
            "--name-only",
            &format!("--merge-base={}", change.parent),
            base,
            &change.commit,
        ],
    )
    .output()
    .await?;
    if output.status.code() == Some(1) {
        let detail: String = String::from_utf8_lossy(&output.stdout)
            .chars()
            .take(4096)
            .collect();
        return Err(git_error(format!(
            "The selected change conflicts with the remote base. Reconcile the conflicting paths before publishing.\n{detail}"
        )));
    }
    let tree = String::from_utf8(checked_output(output)?).map_err(io::Error::other)?;
    let tree = tree.trim();
    if !identity.is_oid(tree) {
        return Err(git_error("Git did not return a valid PR tree."));
    }
    let base_tree = text(view_command(
        identity,
        git,
        &["rev-parse", &format!("{base}^{{tree}}")],
    ))
    .await?;
    if tree == base_tree {
        return Err(git_error(
            "The selected change is already present in the remote base.",
        ));
    }
    commit_tree(stage, git, tree, base, title).await
}

async fn commit_tree(
    stage: &WorkerGitStage,
    git: &Path,
    tree: &str,
    parent: &str,
    title: &str,
) -> Result<String, AcpError> {
    let mut command = view_command(
        &stage.identity,
        git,
        &[
            "-c",
            "commit.gpgSign=false",
            "commit-tree",
            tree,
            "-p",
            parent,
            "-m",
            title,
        ],
    );
    let date = text(view_command(
        &stage.identity,
        git,
        &["show", "-s", "--format=%cI", parent],
    ))
    .await?;
    command
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date);
    command
        .env("GIT_COMMITTER_NAME", "Meta-Harness")
        .env("GIT_COMMITTER_EMAIL", "meta-harness@localhost")
        .env("GIT_AUTHOR_NAME", "Meta-Harness")
        .env("GIT_AUTHOR_EMAIL", "meta-harness@localhost");
    if let Some(author) = author::GitAuthor::recorded(&stage.root)? {
        author.apply(&mut command);
    }
    text(command).await
}

fn github_environment(command: &mut Command, grant: &crate::AgentGitHubGrant, git: bool) {
    if !git {
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
    }

    for name in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_REPO",
        "GH_BROWSER",
        "BROWSER",
        "GH_DEBUG",
        "GH_FORCE_TTY",
        "NETRC",
    ] {
        command.env_remove(name);
    }
    command
        .env("GH_CONFIG_DIR", &grant.config)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if git {
        command
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", "credential.https://github.com.helper")
            .env("GIT_CONFIG_VALUE_0", "")
            .env("GIT_CONFIG_KEY_1", "credential.https://github.com.helper")
            .env("GIT_CONFIG_VALUE_1", "!/usr/bin/gh auth git-credential");
    }
}

async fn open_pull_request(
    repository: &str,
    request: &PublishPrRequest,
    grant: &crate::AgentGitHubGrant,
    scratch: &Path,
    candidate: &str,
) -> Result<String, AcpError> {
    let executable = which::which_in("gh", Some("/usr/bin:/bin"), "/")
        .map_err(|error| git_error(format!("GitHub CLI is unavailable: {error}")))?;
    let executable = executable
        .to_str()
        .ok_or_else(|| git_error("The GitHub CLI path is not UTF-8."))?;
    let gh = || {
        let mut command = crate::platform::background_command(executable);
        command.current_dir(scratch).stdin(Stdio::null());
        crate::platform::prepare_isolated_command(&mut command);
        github_environment(&mut command, grant, false);
        command
    };
    let mut create = gh();
    create.args([
        "pr",
        "create",
        "--repo",
        repository,
        "--base",
        &request.base,
        "--head",
        &request.branch,
        &format!("--title={}", request.title),
        &format!("--body={}", request.body),
    ]);
    if request.draft {
        create.arg("--draft");
    }
    let output = network_output(create).await?;
    let expected = format!("https://github.com/{repository}/pull/");
    let checked = |url: &str| {
        url.split_at_checked(expected.len())
            .is_some_and(|(prefix, number)| {
                prefix.eq_ignore_ascii_case(&expected)
                    && !number.is_empty()
                    && number.bytes().all(|byte| byte.is_ascii_digit())
            })
    };
    let created = String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|line| checked(line))
        .map(str::to_owned);
    // Filter by both refs, even for numeric branch names. Verify the observed
    // head and draft state for a new PR and for an idempotent retry.
    let mut view = gh();
    view.args([
        "pr",
        "list",
        "--repo",
        repository,
        "--state",
        "open",
        "--head",
        &request.branch,
        "--base",
        &request.base,
        "--json",
        "url,baseRefName,headRefName,headRefOid,isDraft,isCrossRepository",
    ]);
    if let Ok(reply) = network_output(view).await
        && let Ok(bytes) = checked_output(reply)
        && let Ok(values) = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
    {
        for value in values {
            if value["baseRefName"] == request.base
                && value["headRefName"] == request.branch
                && value["isCrossRepository"] == false
                && let Some(url) = value["url"].as_str().filter(|url| checked(url))
                && created.as_deref().is_none_or(|expected| url == expected)
            {
                if value["headRefOid"] != candidate || value["isDraft"] != request.draft {
                    return Err(git_error(format!(
                        "PR {url} has a different commit or draft state. Review it before retrying."
                    )));
                }
                return Ok(url.to_owned());
            }
        }
    }
    if let Some(url) = created {
        return Err(git_error(format!(
            "Could not verify the head of {url}. Check the PR before retrying."
        )));
    }
    Err(git_error(format!(
        "Check the remote branch before retrying. {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

async fn network_output(mut command: Command) -> Result<Output, AcpError> {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let _tree = crate::platform::ProcessTreeGuard::attach(&child);
    Ok(child.wait_with_output().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[tokio::test]
    async fn rebuilds_only_the_selected_change_and_reports_conflicts() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("repo");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("shared"), "Original content\n").unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "publish")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_publish", None)
            .await
            .unwrap();
        stage.configure_author("codex", false).await.unwrap();
        let private = stage.root.join("private");
        let identity = &stage.identity;

        std::fs::write(checkout.path.join("unrelated"), "keep out of PR").unwrap();
        text(view_command(identity, &private, &["add", "-A"]))
            .await
            .unwrap();
        text(view_command(
            identity,
            &private,
            &["commit", "-m", "An unrelated local commit"],
        ))
        .await
        .unwrap();
        std::fs::write(checkout.path.join("shared"), "Selected edit\n").unwrap();

        let broker = stage.root.join("pr-test");
        init_repository(identity, &broker).await.unwrap();
        seed_refs(identity, &broker).await.unwrap();
        materialize_snapshot(identity, &private, &broker, false)
            .await
            .unwrap();
        let request = PublishPrRequest {
            commit: None,
            paths: Some(vec![PathBuf::from("shared")]),
            base: "main".into(),
            branch: "review".into(),
            title: "Publish selected edit".into(),
            body: String::new(),
            draft: false,
        };
        request.validate().await.unwrap();
        let change = select_change(&stage, &broker, &request).await.unwrap();
        let candidate = rebuild_change(&stage, &broker, verified.head(), &change, &request.title)
            .await
            .unwrap();
        assert_eq!(
            rebuild_change(&stage, &broker, verified.head(), &change, &request.title)
                .await
                .unwrap(),
            candidate
        );
        assert_eq!(
            text(view_command(
                identity,
                &broker,
                &["show", &format!("{candidate}:shared")]
            ))
            .await
            .unwrap(),
            "Selected edit"
        );
        assert!(
            text(view_command(
                identity,
                &broker,
                &["show", &format!("{candidate}:unrelated")]
            ))
            .await
            .is_err()
        );
        assert_eq!(
            text(view_command(
                identity,
                &broker,
                &["show", "-s", "--format=%an <%ae> | %cn", &candidate]
            ))
            .await
            .unwrap(),
            "codex (Meta-Harness) <codex@meta-harness.local> | Meta-Harness"
        );
        assert!(
            rebuild_change(&stage, &broker, &candidate, &change, &request.title)
                .await
                .unwrap_err()
                .to_string()
                .contains("already present")
        );

        let remote = root.join("remote.git");
        let remote = remote.to_str().unwrap();
        let mut init = trusted_git();
        init.args(["init", "--bare", remote]);
        text(init).await.unwrap();
        publish_head(identity, &broker, remote, "main", verified.head(), |_| {})
            .await
            .unwrap();
        let error = publish_head(identity, &broker, remote, "main", &candidate, |_| {})
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("already exists at a different commit")
        );
        let mut remote_head = trusted_git();
        remote_head.args(["--git-dir", remote, "rev-parse", "refs/heads/main"]);
        assert_eq!(text(remote_head).await.unwrap(), verified.head());
        for _ in 0..2 {
            publish_head(identity, &broker, remote, "review", &candidate, |_| {})
                .await
                .unwrap();
        }

        std::fs::write(checkout.path.join("shared"), "Conflicting remote edit\n").unwrap();
        let conflict = select_change(&stage, &broker, &request).await.unwrap();
        assert!(
            rebuild_change(&stage, &broker, &conflict.commit, &change, &request.title)
                .await
                .unwrap_err()
                .to_string()
                .contains("conflicts with the remote base")
        );
        assert_eq!(
            text(view_command(
                identity,
                &private,
                &["show", "-s", "--format=%s", "HEAD"]
            ))
            .await
            .unwrap(),
            "An unrelated local commit"
        );
        assert_eq!(
            text(common_command(
                identity,
                &["rev-parse", &identity.managed_ref]
            ))
            .await
            .unwrap(),
            verified.head()
        );
    }
}
