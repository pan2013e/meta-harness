mod base_update;
mod build_outputs;
mod integration;
mod push;
pub mod versions;
pub use base_update::{
    BaseUpdateStatus, apply_base_update, base_update_status, clean_base_update_member,
};
pub use build_outputs::{BuildOutput, clean_build_outputs, list_build_outputs};
use integration::create_reserved_integration;
pub use integration::{
    create_integration_with_backend, create_integration_with_cow,
    create_session_integration_worktree, discard_new_integration_worktree,
    ensure_integration_with_backend, ensure_integration_with_cow,
    ensure_session_integration_worktree,
};
pub(crate) use push::SSH_BATCH as PROJECT_PUSH_SSH_BATCH;
pub use push::{fetch_project_upstream, push_project_checkout, upstream_counts};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use mh_core::{DiffStat, PromoteMode};

use crate::{
    AcpError,
    cow::{self, CowCloneResult},
};

#[derive(Debug, Clone, Copy, Default)]
pub struct CowWorktreeOptions<'a> {
    pub enabled: bool,
    pub seed_dirs: &'a [String],
}

#[derive(Debug, Clone, Copy)]
pub enum WorkspaceBackend<'a> {
    Native(CowWorktreeOptions<'a>),
    Vfs(&'a crate::virtual_worktrees::VfsWorktreeOptions),
}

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
        previous_head: String,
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
    pub base_commit_sha: String,
    pub project_checkout: ProjectCheckout,
    pub ahead_commits: u32,
    pub diff_stat: DiffStat,
    pub unified_diff: String,
    pub truncated: bool,
    pub files: Vec<review::ChangedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCheckout {
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub blocked_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromoteResult {
    pub mode: PromoteMode,
    pub target_branch: String,
    pub summary: String,
    pub new_head_sha: Option<String>,
    #[serde(skip)]
    pub integration_commit_sha: String,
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
    workspace_git_with_config(dir, &[], args)
}

tokio::task_local! {
    static WORKER_GIT_VIEW: (PathBuf, Vec<(std::ffi::OsString, std::ffi::OsString)>);
}

fn workspace_git_with_config(
    dir: &Path,
    config: &[&str],
    args: &[&str],
) -> tokio::process::Command {
    checkout_git(dir, None, config, args)
}

fn checkout_git(
    dir: &Path,
    verified: Option<&VerifiedCheckout>,
    config: &[&str],
    args: &[&str],
) -> tokio::process::Command {
    let mut command = crate::platform::background_command("git");
    // The desktop launcher holds the server's stdin open for shutdown signaling.
    command.stdin(std::process::Stdio::null());
    command.arg("-C").arg(dunce::simplified(dir));
    if let Some(verified) = verified {
        command
            .arg("--git-dir")
            .arg(dunce::simplified(verified.git_dir()))
            .arg("--work-tree")
            .arg(dunce::simplified(verified.checkout()))
            .env("GIT_COMMON_DIR", dunce::simplified(verified.common_dir()));
    }
    command.args([
        "-c",
        "core.hooksPath=/dev/null",
        // Dirty checks protect files before worktree cleanup, regardless of the user's display preference.
        "-c",
        "status.showUntrackedFiles=normal",
    ]);
    if let Some((hook, token)) = crate::virtual_worktrees::monitor_hook(dir) {
        command
            .args(["-c", &format!("core.fsmonitor={hook}")])
            .env("MH_VFS_MONITOR_TOKEN", token);
    } else {
        command.args(["-c", "core.fsmonitor=false"]);
    }
    let _ = WORKER_GIT_VIEW.try_with(|(checkout, environment)| {
        if checkout == dir {
            command.envs(environment.iter().map(|(key, value)| (key, value)));
        }
    });
    for setting in config {
        command.args(["-c", setting]);
    }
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
    if let Some(output) = crate::ssh_worktrees::git_output(dir, args, false).await? {
        return Ok(output);
    }
    let metadata_only = matches!(args, ["rev-parse", "HEAD" | "--absolute-git-dir"]);
    wait_for_git(workspace_git(dir, args), metadata_only).await
}

async fn wait_for_git(
    mut command: tokio::process::Command,
    #[cfg_attr(windows, allow(unused_variables))] metadata_only: bool,
) -> Result<std::process::Output, AcpError> {
    use std::process::Stdio;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::platform::prepare_process_tree(&mut command);
    let child = command.spawn()?;
    let _tree = crate::platform::ProcessTreeGuard::attach(&child);
    let output = child.wait_with_output().await?;
    #[cfg(unix)]
    if metadata_only && output.status.success() {
        let mut tree = _tree;
        tree.disarm();
    }
    Ok(output)
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<(bool, String, String), AcpError> {
    let output = git_output(dir, args).await?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok((output.status.success(), stdout, stderr))
}

pub struct CloneOptions<'a> {
    pub branch: Option<&'a str>,
    pub shallow: bool,
    pub allow_local: bool,
    pub allow_ssh: bool,
    pub timeout: std::time::Duration,
    pub github_cli: Option<&'a Path>,
}

pub fn isolate_github_cli_environment(command: &mut tokio::process::Command) {
    for name in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_HOST",
        "GH_REPO",
        "GH_FORCE_TTY",
        "CLICOLOR_FORCE",
        "GH_DEBUG",
        "DEBUG",
    ] {
        command.env_remove(name);
    }
    command
        .env("NO_COLOR", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1");
}

fn github_clone_helper(cli: &Path) -> Result<String, AcpError> {
    let path = dunce::simplified(cli);
    #[cfg(windows)]
    let path = path.to_str().map(|path| path.replace('\\', "/"));
    #[cfg(not(windows))]
    let path = path.to_str().map(str::to_owned);
    let path =
        path.ok_or_else(|| AcpError::Git("The GitHub CLI path is unavailable to Git.".into()))?;
    Ok(format!(
        "credential.https://github.com.helper=!'{}' auth git-credential",
        path.replace('\'', "'\\''")
    ))
}

/// Push the verified integration ref to a new branch on the local project's
/// GitHub HTTPS origin. Used by a job that explicitly opts into a draft PR.
pub async fn push_scheduled_job_branch(
    root: &Path,
    integration: &str,
    destination: &str,
    gh: &Path,
) -> Result<String, AcpError> {
    if crate::ssh_worktrees::is_remote(root)
        || !integration.starts_with("mh/")
        || !destination.starts_with("meta-harness/job-")
        || !integration
            .bytes()
            .chain(destination.bytes())
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'/'))
    {
        return Err(AcpError::Git(
            "Draft jobs need a local GitHub checkout and a managed branch.".into(),
        ));
    }
    let origin = git_value(root, &["remote", "get-url", "origin"]).await?;
    let name = origin
        .strip_prefix("https://github.com/")
        .and_then(|path| {
            let name = path.strip_suffix(".git").unwrap_or(path);
            let (owner, repo) = name.split_once('/')?;
            let valid = |part: &str| {
                !part.is_empty()
                    && !part.starts_with('-')
                    && part.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            };
            (valid(owner) && valid(repo)).then_some(name)
        })
        .ok_or_else(|| {
            AcpError::Git(
                "Set the project's HTTPS GitHub origin before opening job pull requests.".into(),
            )
        })?;
    let canonical = format!("https://github.com/{name}.git");
    let refspec = format!("refs/heads/{integration}:refs/heads/{destination}");
    let helper = github_clone_helper(gh)?;
    let mut command = workspace_git_with_config(
        root,
        &[
            "credential.helper=",
            "credential.https://github.com.helper=",
            &helper,
            "http.followRedirects=false",
        ],
        &["push", "--", &canonical, &refspec],
    );
    isolate_github_cli_environment(&mut command);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("GIT_ALLOW_PROTOCOL", "https");
    for key in [
        "GIT_TRACE",
        "GIT_TRACE_CURL",
        "GIT_TRACE_PACKET",
        "GIT_TRACE2",
        "GIT_TRACE2_EVENT",
        "GIT_TRACE2_PERF",
        "GIT_CURL_VERBOSE",
    ] {
        command.env_remove(key);
    }
    let pushed = tokio::time::timeout(
        std::time::Duration::from_secs(45),
        wait_for_git(command, false),
    )
    .await
    .map_err(|_| AcpError::Timeout("pushing the scheduled job branch".into()))??;
    if !pushed.status.success() {
        return Err(AcpError::Git(
            "GitHub rejected the scheduled job branch. Check GitHub sign-in and repository access."
                .into(),
        ));
    }
    Ok(name.to_owned())
}

pub async fn clone_repository(
    source: &str,
    destination: &Path,
    options: CloneOptions<'_>,
) -> Result<(), AcpError> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    let (executable, launcher_args) = crate::platform::resolve_command("git", &[])?;
    let mut command = tokio::process::Command::new(executable);
    command.args(launcher_args).args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ]);
    if let Some(cli) = options.github_cli {
        if !source.starts_with("https://github.com/") || options.allow_local {
            return Err(AcpError::Git(
                "The GitHub credential helper requires a GitHub HTTPS clone.".into(),
            ));
        }
        command.args([
            "-c",
            "credential.helper=",
            "-c",
            "credential.https://github.com.helper=",
            "-c",
            &github_clone_helper(cli)?,
            "-c",
            "http.followRedirects=false",
        ]);
        isolate_github_cli_environment(&mut command);
        command.env("GIT_ASKPASS", "");
        // Keep the user's CA and proxy settings while dropping inherited tracing.
        for name in [
            "GIT_TRACE",
            "GIT_TRACE_CURL",
            "GIT_TRACE_PACKET",
            "GIT_TRACE2",
            "GIT_TRACE2_EVENT",
            "GIT_TRACE2_PERF",
            "GIT_CURL_VERBOSE",
        ] {
            command.env_remove(name);
        }
    }
    let mut protocols = String::from(if options.github_cli.is_some() {
        "https"
    } else {
        "https:http"
    });
    if options.allow_ssh && options.github_cli.is_none() {
        protocols.push_str(":ssh");
        command
            .env(
                "GIT_SSH_COMMAND",
                "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no -o ClearAllForwardings=yes -o ForwardX11=no -o PermitLocalCommand=no",
            )
            .env("GIT_SSH_VARIANT", "ssh");
    }
    if options.allow_local {
        protocols.push_str(":file");
    }
    command.args(["clone", "--no-local", "--no-recurse-submodules"]);
    if options.shallow {
        command.args(["--depth", "1"]);
    }
    if let Some(branch) = options.branch.filter(|branch| !branch.is_empty()) {
        command.args(["--branch", branch]);
    }
    command
        .args(["--", source])
        .arg(dunce::simplified(destination))
        .env("GIT_ALLOW_PROTOCOL", protocols)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if options.github_cli.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .kill_on_drop(true);
    crate::platform::prepare_isolated_command(&mut command);
    let mut child = command.spawn()?;
    let mut guard = crate::platform::ProcessTreeGuard::attach(&child);
    let child_stderr = child.stderr.take();
    let read_error = async {
        let mut error = Vec::new();
        if let Some(mut stderr) = child_stderr {
            (&mut stderr).take(8192).read_to_end(&mut error).await?;
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
        }
        Ok::<_, std::io::Error>(error)
    };
    let (status, stderr) = match tokio::time::timeout(options.timeout, async {
        tokio::try_join!(child.wait(), read_error)
    })
    .await
    {
        Ok(result) => result?,
        Err(_) => {
            guard.kill_tree();
            let _ = child.kill().await;
            return Err(AcpError::Timeout("Cloning the repository".into()));
        }
    };
    if status.success() {
        return Ok(());
    }
    if options.github_cli.is_some() {
        return Err(AcpError::Git("GitHub could not clone this repository. Check the connected account and its repository access.".into()));
    }
    let error = String::from_utf8_lossy(&stderr);
    let error = error.trim();
    Err(AcpError::Git(if error.is_empty() {
        "Could not clone the repository.".into()
    } else {
        error.to_owned()
    }))
}

pub(crate) async fn run_git_with_author(
    dir: &Path,
    args: &[&str],
) -> Result<(bool, String, String), AcpError> {
    if let Some(output) = crate::ssh_worktrees::git_output(dir, args, true).await? {
        return Ok((
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).trim().into(),
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ));
    }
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

/// Decide whether deleting a Quick Session's root would discard user work.
pub async fn quick_workspace_needs_preservation(
    root: &Path,
    session: &str,
    baseline_branch: Option<&str>,
) -> Result<bool, AcpError> {
    match tokio::fs::symlink_metadata(root.join(".git")).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return match tokio::fs::read_dir(root).await {
                Ok(mut entries) => Ok(entries.next_entry().await?.is_some()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error.into()),
            };
        }
        Err(error) => return Err(error.into()),
    }
    let status = git_value(
        root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored=traditional",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    if !status.is_empty() {
        return Ok(true);
    }
    let head = git_output(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
    if head.status.code() == Some(1) {
        return Ok(true);
    }
    if !head.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&head.stderr).trim().into(),
        ));
    }
    if baseline_branch.is_none_or(|branch| branch.as_bytes() != head.stdout.trim_ascii_end()) {
        return Ok(true);
    }
    has_session_recovery_refs(root, session).await
}

/// Resolves the worktree containing a directory, including linked worktrees.
pub async fn repository_root(dir: &Path) -> Result<PathBuf, AcpError> {
    if crate::ssh_worktrees::is_remote(dir) {
        return Ok(dunce::canonicalize(dir)?);
    }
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

async fn init_git_directory(project_root: &Path) -> Result<bool, AcpError> {
    let (ok, _, err) = run_git(project_root, &["init", "-b", "main"]).await?;
    if !ok {
        let (ok2, _, err2) = run_git(project_root, &["init"]).await?;
        if !ok2 {
            return Err(AcpError::Git(format!("git init failed: {err} / {err2}")));
        }
        return Ok(run_git(project_root, &["checkout", "-b", "main"])
            .await
            .is_ok_and(|(ok, _, _)| ok));
    }
    Ok(true)
}

async fn commit_initial_repository(project_root: &Path) -> Result<(), AcpError> {
    let (ok, _, error) = run_git_with_author(
        project_root,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "chore: initialize repository",
        ],
    )
    .await?;
    if !ok {
        return Err(AcpError::Git(format!("initial commit failed: {error}")));
    }
    Ok(())
}

pub async fn init_git_repo(project_root: &Path) -> Result<RepoStatus, AcpError> {
    init_git_directory(project_root).await?;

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
        commit_initial_repository(project_root).await?;
    }

    Ok(inspect_repo(project_root).await)
}

/// Initialize a freshly allocated, empty Quick Session directory.
pub async fn initialize_quick_session(
    project_root: &Path,
    session_id: &str,
    isolated: bool,
) -> Result<Option<IntegrationWorktree>, AcpError> {
    initialize_quick_session_with_backend(
        project_root,
        session_id,
        isolated,
        WorkspaceBackend::Native(CowWorktreeOptions::default()),
    )
    .await
}

pub async fn initialize_quick_session_with_backend(
    project_root: &Path,
    session_id: &str,
    isolated: bool,
    backend: WorkspaceBackend<'_>,
) -> Result<Option<IntegrationWorktree>, AcpError> {
    let main = init_git_directory(project_root).await?;
    ensure_git_exclude(project_root).await?;
    commit_initial_repository(project_root).await?;
    if !isolated {
        return Ok(None);
    }
    let status = if main {
        let (ok, sha, error) = run_git(project_root, &["rev-parse", "HEAD"]).await?;
        if !ok || sha.is_empty() {
            return Err(AcpError::Git(format!(
                "could not read the initialized HEAD: {error}"
            )));
        }
        (Some("main".into()), sha)
    } else {
        let status = inspect_repo(project_root).await;
        let sha = status
            .head_sha
            .ok_or_else(|| AcpError::Git("repository still has no HEAD commit".into()))?;
        (status.head_branch, sha)
    };
    create_reserved_integration(project_root, session_id, Some(status), backend)
        .await
        .map(Some)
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

/// Managed checkouts verify direct refs and require Git's files ref backend.
pub async fn require_files_ref_backend(project_root: &Path) -> Result<(), AcpError> {
    let config = workspace_git(
        project_root,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get-all",
            "extensions.refStorage",
        ],
    )
    .output()
    .await?;
    if config.status.code() == Some(1)
        || (config.status.success()
            && matches!(config.stdout.as_slice(), b"files\n" | b"files\r\n"))
    {
        return Ok(());
    }
    Err(AcpError::Git("Meta-Harness managed worktrees require Git's files ref backend. Use a repository with files refs (git init --ref-format=files) or Shared Folder mode.".into()))
}

pub(crate) async fn git_change(root: &Path, args: &[&str]) -> Result<(), AcpError> {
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

pub fn integration_worktree_path(project_root: &Path, session_id: &str) -> PathBuf {
    session_worktree_dir(project_root, session_id).join("_integration")
}

pub async fn ensure_member_worktree(
    project_root: &Path,
    session_id: &str,
    integration_branch: &str,
    handle: &str,
) -> Result<MemberWorktree, AcpError> {
    ensure_member_with_cow(
        project_root,
        session_id,
        integration_branch,
        handle,
        CowWorktreeOptions::default(),
    )
    .await
}

pub async fn ensure_member_with_cow(
    project_root: &Path,
    session_id: &str,
    integration_branch: &str,
    handle: &str,
    cow: CowWorktreeOptions<'_>,
) -> Result<MemberWorktree, AcpError> {
    ensure_member_with_backend(
        project_root,
        session_id,
        integration_branch,
        handle,
        WorkspaceBackend::Native(cow),
    )
    .await
}

pub async fn ensure_member_with_backend(
    project_root: &Path,
    session_id: &str,
    integration_branch: &str,
    handle: &str,
    backend: WorkspaceBackend<'_>,
) -> Result<MemberWorktree, AcpError> {
    require_files_ref_backend(project_root).await?;
    let sid = sanitize_ref_component(session_id);
    let h = sanitize_ref_component(handle);
    let branch = format!("mh/{sid}/exec-{h}");
    let wt_path = member_worktree_path(project_root, session_id, handle);

    if !wt_path.join(".git").is_file() && crate::virtual_worktrees::workspace(&wt_path).is_none() {
        recovery::recover_checkouts(project_root, session_id, Some(&wt_path)).await?;
    }
    if wt_path.join(".git").is_file() {
        restore_workspace_backend(project_root, &wt_path, &branch, backend).await?;
    }
    if !wt_path.join(".git").exists() {
        if let Some(parent) = wt_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let wt_str = dunce::simplified(&wt_path).to_string_lossy().into_owned();
        let branch_ref = format!("refs/heads/{branch}");
        let (exists, _, _) = run_git(
            project_root,
            &["show-ref", "--verify", "--quiet", &branch_ref],
        )
        .await?;
        let branch_base = if exists {
            None
        } else {
            let base =
                git_value(project_root, &["rev-parse", "--verify", integration_branch]).await?;
            git_change(project_root, &["update-ref", &branch_ref, &base, ""]).await?;
            Some(base)
        };
        let integration = integration_worktree_path(project_root, session_id);
        if let Err(error) = add_worktree(
            project_root,
            &integration,
            &wt_path,
            &wt_str,
            &branch,
            backend,
        )
        .await
        {
            if let Some(base) = branch_base
                && can_rollback_new_worktree_branch(&wt_path).await
                && let Err(cleanup) =
                    git_change(project_root, &["update-ref", "-d", &branch_ref, &base]).await
            {
                return Err(AcpError::Git(format!(
                    "{error}. Could not remove the new branch: {cleanup}"
                )));
            }
            return Err(error);
        }
        if exists && let Err(error) = sync_member_worktree(&wt_path, integration_branch).await {
            tracing::warn!(%error, path = %wt_path.display(), "failed to sync member worktree");
        }
    } else if let Err(error) = sync_member_worktree(&wt_path, integration_branch).await {
        tracing::warn!(%error, path = %wt_path.display(), "failed to sync member worktree");
    }

    Ok(MemberWorktree {
        branch,
        path: dunce::canonicalize(&wt_path).unwrap_or(wt_path),
    })
}

async fn can_rollback_new_worktree_branch(path: &Path) -> bool {
    crate::virtual_worktrees::ensure_native_mount_idle(path).is_ok()
        && !crate::virtual_worktrees::any_mounted_under(path)
        && !crate::virtual_worktrees::has_virtual_backing(path)
        && tokio::fs::symlink_metadata(path.join(".git"))
            .await
            .is_err_and(|error| {
                matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                )
            })
}

async fn rollback_new_virtual_worktree(
    root: &Path,
    path: &Path,
    path_arg: &str,
) -> Result<(), AcpError> {
    crate::virtual_worktrees::unmount(path).await?;
    git_change(root, &["worktree", "remove", "--force", path_arg]).await?;
    crate::virtual_worktrees::discard_new_backing(path).await
}

async fn add_worktree(
    root: &Path,
    clone_source: &Path,
    path: &Path,
    path_arg: &str,
    branch: &str,
    backend: WorkspaceBackend<'_>,
) -> Result<(), AcpError> {
    let options = match backend {
        WorkspaceBackend::Native(options) => {
            crate::virtual_worktrees::forget_backing(path)?;
            options
        }
        WorkspaceBackend::Vfs(options) => {
            let status = mh_vfs::probe_vfs_driver();
            if !status.available {
                return Err(crate::virtual_worktrees::vfs_error(
                    mh_vfs::VfsError::Unavailable(status.detail.into()),
                ));
            }
            git_change(
                root,
                &["worktree", "add", "--no-checkout", path_arg, branch],
            )
            .await?;
            if let Err(error) =
                crate::virtual_worktrees::mount_existing(root, path, branch, options, true).await
            {
                if let Err(rollback) = rollback_new_virtual_worktree(root, path, path_arg).await {
                    tracing::warn!(error = %rollback, path = %path.display(), "failed to roll back new virtual worktree");
                }
                return Err(error);
            }
            return Ok(());
        }
    };
    if !options.enabled || !cow::available_on(root) {
        return git_change(root, &["worktree", "add", path_arg, branch]).await;
    }
    let seeds = mh_core::normalize_cow_seed_dirs(options.seed_dirs)
        .map_err(|error| AcpError::Git(error.to_string()))?;
    let source = dunce::canonicalize(clone_source).ok();
    let mut tracked = None;
    if let Some(source) = source.as_ref()
        && let Ok(expected) = git_value(root, &["rev-parse", "--verify", branch]).await
        && clean_worktree_head(source)
            .await
            .is_ok_and(|head| head == expected)
        && let Ok(entries) = git_output(source, &["ls-files", "--cached", "-z"]).await
        && entries.status.success()
        && let Ok(entries) = std::str::from_utf8(&entries.stdout)
    {
        tracked = Some(
            entries
                .split_terminator('\0')
                .map(PathBuf::from)
                .collect::<Vec<_>>(),
        );
    }
    if let (Some(paths), Some(source)) = (tracked, source.as_ref()) {
        git_change(
            root,
            &["worktree", "add", "--no-checkout", path_arg, branch],
        )
        .await?;
        let target = dunce::canonicalize(path)?;
        let source = source.clone();
        let clone =
            tokio::task::spawn_blocking(move || cow::try_cow_clone_paths(&source, &target, &paths))
                .await;
        let cloned = matches!(clone, Ok(CowCloneResult::Cloned))
            && git_change(path, &["reset", "--quiet", "HEAD"])
                .await
                .is_ok()
            && git_change(path, &["update-index", "--refresh", "-q"])
                .await
                .is_ok()
            && clean_worktree_head(path).await.is_ok();
        if !cloned && let Err(error) = git_change(path, &["reset", "--hard", "HEAD"]).await {
            git_change(root, &["worktree", "remove", "--force", path_arg]).await?;
            return Err(error);
        }
    } else {
        git_change(root, &["worktree", "add", path_arg, branch]).await?;
    }

    if !seeds.is_empty() {
        let root = dunce::canonicalize(root)?;
        let target = dunce::canonicalize(path)?;
        let _ = tokio::task::spawn_blocking(move || {
            seed_worktree(&root, source.as_deref(), &target, &seeds)
        })
        .await;
    }
    Ok(())
}

async fn restore_workspace_backend(
    root: &Path,
    path: &Path,
    branch: &str,
    backend: WorkspaceBackend<'_>,
) -> Result<(), AcpError> {
    let marker = crate::virtual_worktrees::marker(path).is_some_and(|marker| marker.is_file());
    let mount = crate::virtual_worktrees::workspace(path).is_some();
    if !mount {
        crate::virtual_worktrees::ensure_native_mount_idle(path)?;
    }
    let path_arg = dunce::simplified(path).to_string_lossy();
    match backend {
        WorkspaceBackend::Vfs(_) if mount => {}
        WorkspaceBackend::Vfs(options) if marker => {
            crate::virtual_worktrees::mount_existing(root, path, branch, options, false).await?;
        }
        WorkspaceBackend::Vfs(_) => {
            let status = mh_vfs::probe_vfs_driver();
            if !status.available {
                return Err(crate::virtual_worktrees::vfs_error(
                    mh_vfs::VfsError::Unavailable(status.detail.into()),
                ));
            }
            clean_worktree_head(path).await?;
            git_change(root, &["worktree", "remove", &path_arg]).await?;
        }
        WorkspaceBackend::Native(_) if mount => {
            clean_worktree_head(path).await?;
            crate::virtual_worktrees::unmount(path).await?;
            git_change(root, &["worktree", "remove", "--force", &path_arg]).await?;
        }
        WorkspaceBackend::Native(_) if marker => {
            // A stopped virtual mount leaves an otherwise empty backing checkout.
            // Refuse to discard work written directly into that backing directory.
            let mut entries = tokio::fs::read_dir(path).await?;
            while let Some(entry) = entries.next_entry().await? {
                if entry.file_name() != ".git" {
                    return Err(AcpError::Git("The backing checkout contains changes. Restore the virtual backend before switching.".into()));
                }
            }
            git_change(root, &["worktree", "remove", "--force", &path_arg]).await?;
        }
        WorkspaceBackend::Native(_) => {}
    }
    Ok(())
}
fn seed_worktree(root: &Path, preferred: Option<&Path>, target: &Path, seeds: &[String]) {
    for relative in seeds {
        let dest = target.join(relative);
        if dest.exists() {
            continue;
        }
        let source = preferred.into_iter().chain([root]).find_map(|base| {
            let path = base.join(relative);
            dunce::canonicalize(&path).ok().filter(|resolved| {
                resolved == &path && resolved.starts_with(root) && resolved.is_dir()
            })
        });
        if let (Some(source), Some(parent)) = (source, dest.parent())
            && mh_core::scoped_file::create_dir_all(parent).is_ok()
            && let Ok(temp) = tempfile::tempdir_in(parent)
            && matches!(
                cow::try_cow_clone_tree(&source, temp.path(), &[]),
                CowCloneResult::Cloned
            )
            && !dest.exists()
            && let Err(error) = std::fs::rename(temp.path(), &dest)
        {
            tracing::debug!(%error, "Could not publish a CoW seed directory");
        }
    }
}

pub async fn dehydrate_merged_worktree(
    root: &Path,
    path: &Path,
    integration_ref: &str,
) -> Result<bool, AcpError> {
    dehydrate_worktree_with_storage(root, path, integration_ref, None).await
}

pub async fn dehydrate_worktree_with_storage(
    root: &Path,
    path: &Path,
    integration_ref: &str,
    data_dir: Option<&Path>,
) -> Result<bool, AcpError> {
    if !tokio::fs::symlink_metadata(path.join(".git"))
        .await
        .is_ok_and(|info| info.is_file())
    {
        return Ok(false);
    }
    let _lock = crate::virtual_worktrees::lock_checkout(path).await?;
    let verified = verify_managed_checkout(root, path).await?;
    if !verified.is_managed_head()
        || crate::virtual_worktrees::workspace(path)
            .is_some_and(|workspace| !workspace.dirty_paths().is_empty())
        || clean_worktree_head(path).await.is_err()
    {
        return Ok(false);
    }
    if let Some(data) = data_dir
        && pending_worker_stage(&verified, data).await?
    {
        tracing::debug!(checkout = %path.display(), "Retaining checkout with interrupted Git work");
        return Ok(false);
    }
    let check = git_output(
        path,
        &["merge-base", "--is-ancestor", "HEAD", integration_ref],
    )
    .await?;
    match check.status.code() {
        Some(0) => {}
        Some(1) => return Ok(false),
        _ => {
            return Err(AcpError::Git(
                String::from_utf8_lossy(&check.stderr).into_owned(),
            ));
        }
    }
    let path_arg = dunce::simplified(path).to_string_lossy();
    if crate::virtual_worktrees::unmount(path).await? {
        git_change(root, &["worktree", "remove", "--force", &path_arg]).await?;
    } else {
        git_change(root, &["worktree", "remove", &path_arg]).await?;
    }
    Ok(true)
}

/// Check that the executor branch's committed work has reached integration.
pub async fn integration_contains_member(
    root: &Path,
    integration_branch: &str,
    member_branch: &str,
) -> Result<bool, AcpError> {
    let (merged, _, _) = run_git(
        root,
        &[
            "merge-base",
            "--is-ancestor",
            &format!("refs/heads/{member_branch}"),
            &format!("refs/heads/{integration_branch}"),
        ],
    )
    .await?;
    Ok(merged)
}

pub async fn sync_member_worktree(
    member_wt: &Path,
    integration_branch: &str,
) -> Result<(), AcpError> {
    verify_managed_head_if_owned(member_wt).await?;
    let remote = crate::ssh_worktrees::lookup(member_wt);
    let _remote = if let Some(remote) = &remote {
        let Ok(guard) = remote.try_lock() else {
            return Ok(());
        };
        if remote.has_local_edits() {
            return Ok(());
        }
        Some(guard)
    } else {
        None
    };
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
    if crate::virtual_worktrees::workspace(member_wt).is_some()
        && let Some(head) = get_head_sha(member_wt).await
    {
        crate::virtual_worktrees::advance_current(member_wt, &head).await?;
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
    merge_published_member(
        integration_wt,
        integration_branch,
        member_branch,
        keep_conflict_for_orchestrator,
    )
    .await
}

/// Integrate an already accepted member commit without checkpointing live files.
pub async fn merge_published_member(
    integration_wt: &Path,
    integration_branch: &str,
    member_branch: &str,
    keep_conflict_for_orchestrator: bool,
) -> Result<MergeOutcome, AcpError> {
    verify_managed_head_if_owned(integration_wt).await?;
    let remote = crate::ssh_worktrees::lookup(integration_wt);
    let _remote = if let Some(remote) = &remote {
        let guard = remote.try_lock()?;
        if remote.has_local_edits() {
            return Err(AcpError::Git("The integration worktree has unsaved edits. Commit or discard them before integrating.".into()));
        }
        Some(guard)
    } else {
        None
    };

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
        crate::virtual_worktrees::advance_current(integration_wt, &merged_sha).await?;
        let (diff_stat, touched_files) =
            compute_numstat_between(integration_wt, &before_merge, &merged_sha).await;
        return Ok(MergeOutcome::Clean {
            merged_sha,
            previous_head: before_merge,
            diff_stat,
            touched_files,
        });
    }

    let conflict_out = git_output(
        integration_wt,
        &["diff", "--name-only", "--diff-filter=U", "-z"],
    )
    .await?;
    if !conflict_out.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&conflict_out.stderr).into_owned(),
        ));
    }
    let conflicting_files: Vec<String> = String::from_utf8_lossy(&conflict_out.stdout)
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();

    if conflicting_files.is_empty() {
        // Non-conflict merge failure (e.g., dirty integration worktree)
        let _ = run_git(integration_wt, &["merge", "--abort"]).await;
        return Err(AcpError::Git(format!("merge failed: {merge_err}")));
    }

    let (diff_preview, _) = if remote.is_some() {
        crate::ssh_worktrees::diff_prefix(integration_wt, &["diff", "--no-color"], 12_000).await?
    } else {
        review::git_prefix(
            workspace_git(integration_wt, &["diff", "--no-color"]),
            12_000,
        )
        .await?
    };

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

pub async fn head_subject_since(worktree: &Path, previous_head: &str) -> Result<String, AcpError> {
    git_value(
        worktree,
        &[
            "log",
            "-1",
            "--format=%s",
            &format!("{previous_head}..HEAD"),
            "--",
        ],
    )
    .await
}

pub async fn get_head_sha(wt_path: &Path) -> Option<String> {
    verify_managed_head_if_owned(wt_path).await.ok()?;
    run_git(wt_path, &["rev-parse", "HEAD"])
        .await
        .ok()
        .filter(|(ok, s, _)| *ok && !s.is_empty())
        .map(|(_, s, _)| s)
}

pub async fn scoped_git_directories(path: &Path) -> Result<(PathBuf, PathBuf), AcpError> {
    let common = git_value(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let git = git_value(path, &["rev-parse", "--absolute-git-dir"]).await?;
    Ok((dunce::canonicalize(common)?, dunce::canonicalize(git)?))
}

pub async fn scoped_git_branch(path: &Path) -> Result<PathBuf, AcpError> {
    git_value(path, &["symbolic-ref", "--no-recurse", "HEAD"])
        .await
        .map(PathBuf::from)
}

/// Give this checkout a dedicated ref-lock directory while leaving the original
/// flat branch name available to the store and callers through a symbolic ref.
pub async fn isolate_worker_git_branch(path: &Path, session_id: &str) -> Result<PathBuf, AcpError> {
    if git_value(path, &["rev-parse", "--show-ref-format"]).await? != "files" {
        return Err(AcpError::Git(
            "Scoped worker checkouts require Git's files ref backend.".into(),
        ));
    }
    let role = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .and_then(|name| {
            if name == "_integration" {
                Some("integration".to_owned())
            } else {
                name.strip_prefix("_exec_")
                    .filter(|handle| {
                        !handle.is_empty() && sanitize_ref_component(handle) == *handle
                    })
                    .map(|handle| format!("exec-{handle}"))
            }
        })
        .ok_or_else(|| AcpError::Git("The worker checkout has no managed branch role.".into()))?;
    let session = sanitize_ref_component(session_id);
    let flat = format!("refs/heads/mh/{session}/{role}");
    let nested = format!("refs/heads/mh/{session}/worktrees/{role}/head");
    let active = scoped_git_branch(path).await?;
    if active != Path::new(&flat) && active != Path::new(&nested) {
        return Err(AcpError::Git(
            "The worker checkout is not on its managed branch.".into(),
        ));
    }
    let (symbolic, alias, _) =
        run_git(path, &["symbolic-ref", "--quiet", "--no-recurse", &flat]).await?;
    if run_git(path, &["symbolic-ref", "--quiet", "--no-recurse", &nested])
        .await?
        .0
    {
        return Err(AcpError::Git(
            "The worker backing ref must refer directly to a commit.".into(),
        ));
    }
    let (has_nested, revision, _) = run_git(path, &["rev-parse", "--verify", &nested]).await?;
    if symbolic {
        if alias != nested || !has_nested {
            return Err(AcpError::Git(
                "The worker's flat branch points at a different ref.".into(),
            ));
        }
    } else {
        let mut transaction = String::from("start\n");
        let baseline = git_value(path, &["rev-parse", "--verify", &flat]).await?;
        if has_nested {
            if revision != baseline {
                return Err(AcpError::Git(
                    "The worker branch and compatibility ref have diverged.".into(),
                ));
            }
            transaction.push_str(&format!("option no-deref\nverify {nested} {baseline}\n"));
        } else {
            transaction.push_str(&format!("option no-deref\ncreate {nested} {baseline}\n"));
        }
        transaction.push_str(&format!("symref-update {flat} {nested} oid {baseline}\n"));
        apply_worker_ref_transaction(path, transaction).await?;
    }
    if active != Path::new(&nested) {
        // The files backend updates HEAD's reflog implicitly when its referent
        // changes, so these two CAS operations cannot be batched together.
        // Both names initially resolve to the same commit; a retry can finish
        // repointing HEAD if stopped between the two transactions.
        apply_worker_ref_transaction(
            path,
            format!("start\noption no-deref\nsymref-update HEAD {nested} ref {flat}\n"),
        )
        .await?;
    }
    Ok(PathBuf::from(nested))
}

async fn apply_worker_ref_transaction(
    path: &Path,
    mut transaction: String,
) -> Result<(), AcpError> {
    transaction.push_str("commit\n");
    let output = git_with_stdin(path, &["update-ref", "--stdin"], transaction.as_bytes()).await?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ));
    }
    Ok(())
}

mod archive;
pub(crate) mod files;
pub use files::{
    WorkspaceFileEntry, WorkspaceFileOperation, add_workspace_tree_status, commit_file_edit,
    mutate_workspace_tree, open_workspace_file, prepare_file_edit, replace_workspace_file,
    workspace_directory, workspace_file_index,
};
mod discard;
pub use discard::{DiscardOutcome, DiscardWarning, revert_workspace_file_to_base};
mod recovery;
pub(crate) use archive::preserve_upper;
pub use archive::{
    CleanupIntent, cleanup_member_checkout, cleanup_session_checkouts, pending_worker_stage,
};
mod metadata;
pub use metadata::{VerifiedCheckout, verify_managed_checkout};
pub mod worker_git;

pub async fn verify_managed_head_if_owned(path: &Path) -> Result<(), AcpError> {
    if let Some(remote) = crate::ssh_worktrees::lookup(path) {
        return remote.verify_managed_head().await;
    }
    if let Some(repo) = metadata::managed_root(path) {
        verify_managed_checkout(repo, path)
            .await?
            .require_managed_head()?;
    }
    Ok(())
}
mod scope;
pub use scope::{
    ScopedWorkspaceBaseline, capture_scoped_workspace, revert_out_of_scope,
    revert_out_of_scope_in_view,
};

fn raw_git_path(input: &[u8]) -> Result<PathBuf, AcpError> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(input))
    };
    #[cfg(not(unix))]
    let path = PathBuf::from(
        std::str::from_utf8(input).map_err(|error| AcpError::Git(error.to_string()))?,
    );
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Err(AcpError::Git(
            "Git reported a nonrelative worktree path.".into(),
        ));
    }
    Ok(path)
}

pub async fn clean_worktree_head(path: &Path) -> Result<String, AcpError> {
    verify_managed_head_if_owned(path).await?;
    if crate::ssh_worktrees::lookup(path).is_some_and(|checkout| checkout.has_local_edits()) {
        return Err(AcpError::Git(
            "Commit SSH workspace changes before forking the session.".into(),
        ));
    }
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
    match git_output(repo_dir, &["diff", "--numstat", "-z", &range]).await {
        Ok(out) if out.status.success() => parse_numstat(&String::from_utf8_lossy(&out.stdout)),
        _ => (DiffStat::default(), Vec::new()),
    }
}

/// Auto-commits any uncommitted changes in `wt_path` and returns the resulting commit SHA,
/// cumulative diff stats against the prior HEAD, and list of touched files.
pub async fn commit_worktree_if_dirty(
    wt_path: &Path,
    handle: &str,
    summary: &str,
) -> Result<Option<(String, DiffStat, Vec<String>)>, AcpError> {
    commit_dirty_worktree(wt_path, &turn_commit_message(handle, summary)).await
}

/// Commits uncommitted changes with the message exactly as the user wrote it.
/// [`commit_worktree_if_dirty`] shortens agent task briefs instead.
pub async fn commit_worktree_with_message(
    wt_path: &Path,
    message: &str,
) -> Result<Option<(String, DiffStat, Vec<String>)>, AcpError> {
    commit_dirty_worktree(wt_path, message).await
}

async fn commit_dirty_worktree(
    wt_path: &Path,
    message: &str,
) -> Result<Option<(String, DiffStat, Vec<String>)>, AcpError> {
    verify_managed_head_if_owned(wt_path).await?;
    if let Some(remote) = crate::ssh_worktrees::lookup(wt_path) {
        return remote.commit(wt_path, message).await;
    }
    if worktree_has_merge(wt_path).await? {
        return Err(AcpError::Git(
            "Finish or abort the in-progress merge before saving workspace changes.".into(),
        ));
    }
    let virtual_workspace = crate::virtual_worktrees::workspace(wt_path);
    let (ok, dirty, err) = if virtual_workspace.is_some() {
        (
            true,
            "virtual filesystem tracks edits".to_owned(),
            String::new(),
        )
    } else {
        run_git(wt_path, &["status", "--porcelain"]).await?
    };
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

    let staged = if let Some(workspace) = &virtual_workspace {
        stage_virtual_changes(wt_path, workspace).await?
    } else {
        // Recovery files stay visible to status and cleanup checks. Never pick
        // them up as new content in a bulk workspace commit.
        let exclude = format!(":(exclude,glob)**/.mh-discard-{}", "[0-9a-f]".repeat(32));
        git_change(wt_path, &["add", "-A", "--", ".", &exclude]).await?;
        Vec::new()
    };
    if git_output(wt_path, &["diff", "--cached", "--quiet"])
        .await?
        .status
        .success()
    {
        return Ok(None);
    }

    let (commit_ok, _, commit_err) =
        run_git_with_author(wt_path, &["commit", "-m", message]).await?;
    if !commit_ok {
        if commit_err.contains("nothing to commit") {
            return Ok(None);
        }
        return Err(AcpError::Git(format!("git commit failed: {commit_err}")));
    }

    let new_sha = get_head_sha(wt_path).await.unwrap_or_default();
    if let Some(workspace) = &virtual_workspace
        && !new_sha.is_empty()
    {
        crate::virtual_worktrees::advance_workspace(wt_path, workspace, &new_sha, &staged).await?;
    }
    let (stat, files) = if let Some(prev) = prev_sha.as_deref()
        && !new_sha.is_empty()
    {
        compute_numstat_between(wt_path, prev, &new_sha).await
    } else {
        (DiffStat::default(), Vec::new())
    };

    Ok(Some((new_sha, stat, files)))
}

pub(crate) fn turn_commit_message(handle: &str, summary: &str) -> String {
    let line = summary
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("worktree updates");
    let description = mh_core::first_sentence(line)
        .chars()
        .take(64)
        .collect::<String>();
    format!("mh({handle}): {description}")
}

async fn stage_virtual_changes(
    path: &Path,
    workspace: &mh_vfs::VirtualWorkspace,
) -> Result<Vec<mh_vfs::RelPath>, AcpError> {
    let paths = workspace
        .dirty_paths()
        .into_iter()
        .filter(|path| !discard::is_recovery_path(path.as_str()))
        .filter(|path| {
            !workspace
                .lookup(path)
                .is_ok_and(|entry| entry.kind == mh_vfs::EntryKind::Directory)
        })
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Ok(paths);
    }
    let encode = |paths: &[mh_vfs::RelPath]| {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_str().as_bytes());
            input.push(0);
        }
        input
    };
    let input = encode(&paths);
    let ignored = git_with_stdin(path, &["check-ignore", "-z", "--stdin"], &input).await?;
    if !matches!(ignored.status.code(), Some(0 | 1)) {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&ignored.stderr).into_owned(),
        ));
    }
    let ignored = ignored
        .stdout
        .split(|&byte| byte == 0)
        .collect::<std::collections::HashSet<_>>();
    let paths = paths
        .into_iter()
        .filter(|path| !ignored.contains(path.as_str().as_bytes()))
        .collect::<Vec<_>>();
    if !paths.is_empty() {
        let output = git_with_stdin(
            path,
            &["update-index", "-z", "--add", "--remove", "--stdin"],
            &encode(&paths),
        )
        .await?;
        if !output.status.success() {
            return Err(AcpError::Git(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
    }
    Ok(paths)
}

async fn git_with_stdin(
    path: &Path,
    args: &[&str],
    input: &[u8],
) -> Result<std::process::Output, AcpError> {
    git_command_with_stdin(workspace_git(path, args), input).await
}

async fn git_command_with_stdin(
    mut command: tokio::process::Command,
    input: &[u8],
) -> Result<std::process::Output, AcpError> {
    use tokio::io::AsyncWriteExt;
    crate::platform::prepare_isolated_command(&mut command);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;
    let _tree = crate::platform::ProcessTreeGuard::attach(&child);
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AcpError::Git("Git did not open stdin.".into()))?;
    let (output, ()) = tokio::try_join!(child.wait_with_output(), async move {
        stdin.write_all(input).await?;
        stdin.shutdown().await
    })?;
    Ok(output)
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
        let path = entry.path();
        if crate::virtual_worktrees::workspace(&path).is_some()
            || (entry.file_type().await?.is_dir()
                && (path.join(".git").is_file() || crate::ssh_worktrees::lookup(&path).is_some()))
        {
            commit_worktree_if_dirty(&path, "archive", title).await?;
        }
    }
    Ok(())
}

/// Resets an integration worktree to match a newly promoted commit SHA so subsequent
/// session diffs measure cleanly from the promoted state.
pub async fn reset_worktree_to_sha(wt_path: &Path, sha: &str) -> Result<(), AcpError> {
    verify_managed_head_if_owned(wt_path).await?;
    let (ok, _, err) = run_git(wt_path, &["reset", "--hard", sha]).await?;
    if !ok {
        return Err(AcpError::Git(format!(
            "failed to reset worktree to {sha}: {err}"
        )));
    }
    if crate::ssh_worktrees::lookup(wt_path).is_some() {
        crate::virtual_worktrees::advance_current(wt_path, sha).await?;
    }
    Ok(())
}

pub(crate) mod review;
pub use review::{
    ChangedFile, FileDiff, SessionDiffSummary, get_committed_file_diff, get_committed_session_diff,
    get_file_diff, get_session_diff, get_session_diff_summary,
};

pub(crate) fn parse_numstat(out: &str) -> (DiffStat, Vec<String>) {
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

pub(crate) async fn git_value(root: &Path, args: &[&str]) -> Result<String, AcpError> {
    let (ok, value, error) = run_git(root, args).await?;
    if ok {
        Ok(value)
    } else {
        Err(AcpError::Git(error))
    }
}

/// Scoped worker checkouts keep the stored flat session branch as a symbolic
/// alias of the checked-out backing ref (see `isolate_worker_git_branch`).
async fn branch_alias_of(root: &Path, alias: &str, branch: &str) -> Result<bool, AcpError> {
    let (symbolic, target, _) = run_git(
        root,
        &[
            "symbolic-ref",
            "--quiet",
            "--no-recurse",
            &format!("refs/heads/{alias}"),
        ],
    )
    .await?;
    Ok(symbolic && target == format!("refs/heads/{branch}"))
}

async fn project_checkout(
    root: &Path,
    expected_branch: Option<&str>,
    baseline: &str,
) -> Result<ProjectCheckout, AcpError> {
    if crate::ssh_worktrees::is_remote(root) {
        return crate::ssh_worktrees::project_checkout(root, expected_branch, baseline).await;
    }
    let mut status_cmd = workspace_git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--no-ahead-behind",
            "--ignore-submodules=none",
        ],
    );
    status_cmd.env("GIT_OPTIONAL_LOCKS", "0");
    // Branch headers precede changed paths. A heavily modified external checkout
    // only needs to yield a blocked state, regardless of its number of paths.
    let ((status, truncated), git_dir) = tokio::try_join!(
        review::git_prefix(status_cmd, 64 * 1024),
        review::git_path(workspace_git(root, &["rev-parse", "--absolute-git-dir"])),
    )?;
    let mut branch = None;
    let mut head_sha = None;
    let mut dirty = truncated;
    for record in status.split('\0') {
        if let Some(value) = record.strip_prefix("# branch.head ") {
            branch = (value != "(detached)").then(|| value.to_owned());
        } else if let Some(value) = record.strip_prefix("# branch.oid ") {
            head_sha = (value != "(initial)").then(|| value.to_owned());
        } else if !record.is_empty() && !record.starts_with("# ") {
            dirty = true;
            break;
        }
    }
    let on_expected_branch = match (expected_branch, branch.as_deref()) {
        (Some(expected), Some(actual)) => {
            expected == actual || branch_alias_of(root, expected, actual).await?
        }
        _ => false,
    };
    let blocked_reason = if expected_branch.is_none() {
        Some("This session started on a detached HEAD and has no target branch.".into())
    } else if !on_expected_branch {
        Some(format!(
            "Check out the session base branch '{}' before promoting (currently on '{}').",
            expected_branch.unwrap_or_default(),
            branch.as_deref().unwrap_or("detached HEAD")
        ))
    } else if [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ]
    .iter()
    .any(|name| git_dir.join(name).exists())
    {
        Some("Finish the Git operation already in progress in this checkout.".into())
    } else if dirty {
        Some("The checkout has uncommitted changes. Commit or stash them before continuing.".into())
    } else if let Some(head) = &head_sha {
        if head == baseline {
            None
        } else {
            let output = git_output(root, &["merge-base", "--is-ancestor", baseline, head]).await?;
            match output.status.code() {
                Some(0) => None,
                Some(1) => Some("The target branch no longer contains the session baseline. Reconcile its rewritten history before promoting.".into()),
                _ => return Err(AcpError::Git(String::from_utf8_lossy(&output.stderr).into_owned())),
            }
        }
    } else {
        Some("The project checkout has no committed HEAD.".into())
    };
    Ok(ProjectCheckout {
        branch,
        head_sha,
        blocked_reason,
    })
}

async fn clean_target(
    root: &Path,
    branch: &str,
    baseline: &str,
    expected: Option<&str>,
) -> Result<String, AcpError> {
    let checkout = project_checkout(root, Some(branch), baseline).await?;
    if let Some(reason) = checkout.blocked_reason {
        return Err(AcpError::Git(reason));
    }
    let head = checkout
        .head_sha
        .ok_or_else(|| AcpError::Git("Missing checkout HEAD".into()))?;
    if expected.is_some_and(|sha| sha != head) {
        return Err(AcpError::Git("The target branch changed after review. Refresh the diff and review the new target before promoting.".into()));
    }
    Ok(head)
}

/// Fetch the checked-out branch's upstream and advance only the primary checkout.
pub async fn pull_project_checkout(
    root: &Path,
    remote_container: bool,
) -> Result<String, AcpError> {
    let branch = git_value(root, &["branch", "--show-current"]).await?;
    if branch.is_empty() {
        return Err(AcpError::Git("Check out a branch before pulling.".into()));
    }
    let head = git_value(root, &["rev-parse", "--verify", "HEAD"]).await?;
    clean_target(root, &branch, &head, Some(&head)).await?;

    let upstream_fields = git_value(
        root,
        &[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await?;
    let fields: Vec<_> = upstream_fields.split('\0').collect();
    let [remote, source, upstream] = fields.as_slice() else {
        return Err(AcpError::Git(
            "Could not resolve the configured upstream.".into(),
        ));
    };
    if remote.is_empty() || source.is_empty() || upstream.is_empty() {
        return Err(AcpError::Git(format!(
            "Set an upstream for {branch} before pulling."
        )));
    }
    if *remote != "." {
        if !upstream.starts_with("refs/remotes/") || !source.starts_with("refs/heads/") {
            return Err(AcpError::Git(
                "Pull requires an upstream remote-tracking branch.".into(),
            ));
        }
        let refspec = format!("+{source}:{upstream}");
        let mut fetch = workspace_git(
            root,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-prune",
                "--no-recurse-submodules",
                "--no-auto-gc",
                "--no-write-fetch-head",
                "--refmap=",
                "--",
                remote,
                &refspec,
            ],
        );
        let protocols = if !remote_container {
            "https:http:ssh:file"
        } else if std::env::var_os("MH_ALLOW_REMOTE_SSH").as_deref() == Some("1".as_ref()) {
            fetch.env(
                "GIT_SSH_COMMAND",
                "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no -o ClearAllForwardings=yes -o ForwardX11=no -o PermitLocalCommand=no",
            );
            "https:http:ssh"
        } else {
            "https:http"
        };
        fetch
            .env("GIT_ALLOW_PROTOCOL", protocols)
            .env("GIT_TERMINAL_PROMPT", "0");
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            review::git_prefix(fetch, 8192),
        )
        .await
        .map_err(|_| AcpError::Timeout("Fetching the project upstream".into()))??;
    }
    let target = git_value(
        root,
        &["rev-parse", "--verify", &format!("{upstream}^{{commit}}")],
    )
    .await?;
    let output = git_output(root, &["merge-base", &head, &target]).await?;
    let base = String::from_utf8_lossy(&output.stdout);
    let ancestor = match output.status.code() {
        Some(0) => base.trim(),
        Some(1) => "",
        _ => {
            return Err(AcpError::Git(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
    };
    if ancestor == target {
        clean_target(root, &branch, &head, Some(&head)).await?;
        return Ok(if head == target {
            format!("{branch} is up to date.")
        } else {
            format!("{branch} is ahead of its upstream. No update needed.")
        });
    }
    if ancestor != head {
        return Err(AcpError::Git(format!(
            "{branch} and its upstream have diverged. Pull requires a fast-forward."
        )));
    }
    update_checkout(root, &branch, &head, &target, Some(&target)).await?;
    Ok(format!("Updated {branch} to its upstream."))
}

/// Hold Git's actual index.lock across both checkout and ref publication. A
/// competing git switch must fail before it changes either files or staged data.
struct PromotionIndex {
    _lock: tempfile::NamedTempFile,
    directory: PathBuf,
    split: bool,
}

impl PromotionIndex {
    async fn lock(root: &Path, verified: Option<&VerifiedCheckout>) -> Result<Self, AcpError> {
        let directory = review::git_path(checkout_git(
            root,
            verified,
            &[],
            &["rev-parse", "--absolute-git-dir"],
        ))
        .await?;
        let lock = tempfile::Builder::new().prefix("index.lock").rand_bytes(0).tempfile_in(&directory)
            .map_err(|error| AcpError::Git(format!("Could not lock the Git index. Wait for any active Git operation, then retry: {error}")))?;
        let (shared, _) = review::git_prefix(
            checkout_git(root, verified, &[], &["rev-parse", "--shared-index-path"]),
            64 * 1024,
        )
        .await?;
        Ok(Self {
            _lock: lock,
            directory,
            split: !shared.trim().is_empty(),
        })
    }

    async fn copy(&self) -> Result<tempfile::TempPath, AcpError> {
        let candidate = tempfile::NamedTempFile::new_in(&self.directory)?.into_temp_path();
        tokio::fs::copy(self.directory.join("index"), &candidate).await?;
        Ok(candidate)
    }

    async fn publish(
        &self,
        root: &Path,
        verified: Option<&VerifiedCheckout>,
        index: tempfile::TempPath,
    ) -> Result<(), AcpError> {
        if self.split {
            let res = checkout_git(root, verified, &[], &["update-index", "--split-index"])
                .env("GIT_INDEX_FILE", dunce::simplified(&index))
                .output()
                .await?;
            if !res.status.success() {
                return Err(AcpError::Git(format!(
                    "Could not prepare the split index after updating working files. Inspect git status before retrying: {}",
                    String::from_utf8_lossy(&res.stderr).trim()
                )));
            }
        }
        index.persist(self.directory.join("index")).map_err(|error|
            AcpError::Git(format!("Working files were updated but Git's index could not be replaced. Inspect git status before retrying: {error}")))
    }
}

/// Install a prepared fast-forward through Git's checkout machinery. The private
/// detached HEAD lets Git update files while our transaction owns the real HEAD.
async fn checkout_candidate(
    root: &Path,
    old: &str,
    candidate: &str,
    index: &Path,
) -> Result<(), AcpError> {
    // Git creates only the detached HEAD and its metadata, including any sparse
    // checkout settings. The worktree files and index checked below are the user's.
    let admin = tempfile::tempdir()?;
    let temp = dunce::simplified(admin.path()).to_string_lossy();
    git_change(
        root,
        &["worktree", "add", "--detach", "--no-checkout", &temp, old],
    )
    .await?;
    let result = workspace_git(
        root,
        &[
            // A split index written by this temporary worktree would reference
            // sharedindex.* in its private admin directory after cleanup.
            "-c",
            "core.splitIndex=false",
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            candidate,
        ],
    )
    .env("GIT_DIR", dunce::simplified(&admin.path().join(".git")))
    .env("GIT_WORK_TREE", dunce::simplified(root))
    .env("GIT_INDEX_FILE", dunce::simplified(index))
    .output()
    .await;
    if let Err(error) = git_change(root, &["worktree", "remove", "--force", &temp]).await {
        tracing::warn!(%error, "Could not remove the temporary promotion worktree metadata");
    }
    let result = result?;
    if !result.status.success() {
        let status = git_value(root, &["status", "--porcelain"]).await;
        let recovery = if status.is_ok_and(|status| status.is_empty()) {
            ""
        } else {
            " The branch did not advance. Inspect git status, git diff and git diff --cached before retrying. An interrupted checkout can leave individual files changed."
        };
        return Err(AcpError::Git(format!(
            "Could not update the checkout: {}{recovery}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}

/// Git holds the real HEAD and branch locks from prepare through commit. The
/// checkout refuses to overwrite conflicting local edits, including ignored files.
async fn update_checkout(
    root: &Path,
    branch: &str,
    old: &str,
    candidate: &str,
    new_head: Option<&str>,
) -> Result<(), AcpError> {
    if crate::ssh_worktrees::is_remote(root) {
        return crate::ssh_worktrees::update_checkout(root, branch, old, candidate, new_head).await;
    }
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let index = PromotionIndex::lock(root, None).await?;
    let mut transaction = workspace_git(
        root,
        &[
            "update-ref",
            "-m",
            "Meta-Harness checkout update",
            "--stdin",
        ],
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    // On cancellation, closing stdin lets Git abort and clean up its lock files.
    .kill_on_drop(false)
    .spawn()?;
    let mut input = transaction
        .stdin
        .take()
        .ok_or_else(|| AcpError::Git("Missing Git transaction input".into()))?;
    let output = transaction
        .stdout
        .take()
        .ok_or_else(|| AcpError::Git("Missing Git transaction output".into()))?;
    let mut replies = BufReader::new(output).lines();
    let change = match new_head {
        Some(new) => format!("update HEAD {new} {old}"),
        None => format!("verify HEAD {old}"),
    };
    let result: Result<(), AcpError> = async {
        input.write_all(format!("start\n{change}\nprepare\n").as_bytes()).await?;
        for expected in ["start: ok", "prepare: ok"] {
            if replies.next_line().await?.as_deref() != Some(expected) {
                return Err(AcpError::Git("The checkout changed or is locked. Refresh the review and try again.".into()));
            }
        }
        clean_target(root, branch, old, Some(old)).await?;
        if old != candidate {
            let staged = index.copy().await?;
            checkout_candidate(root, old, candidate, &staged).await?;
            if new_head.is_some() {
                index.publish(root, None, staged).await?;
            }
        }
        input.write_all(b"commit\n").await?;
        if replies.next_line().await?.as_deref() != Some("commit: ok") {
            return Err(AcpError::Git("Git updated the working files but could not finalize the branch transaction. Inspect git status before retrying.".into()));
        }
        Ok(())
    }.await;
    drop(input);
    let finished = transaction.wait_with_output().await?;
    if let Err(error) = result {
        let detail = String::from_utf8_lossy(&finished.stderr);
        return if detail.trim().is_empty() {
            Err(error)
        } else {
            Err(AcpError::Git(format!("{error} {}", detail.trim())))
        };
    }
    Ok(())
}

pub async fn sync_promoted_integration(
    worktree: &Path,
    branch: &str,
    old: &str,
    new: &str,
) -> Result<(), AcpError> {
    if crate::ssh_worktrees::lookup(worktree).is_some() {
        return reset_worktree_to_sha(worktree, new).await;
    }
    if old != new {
        let ancestor = git_value(worktree, &["merge-base", old, new]).await?;
        let candidate = if ancestor == old {
            new.to_owned()
        } else {
            // Squashing rewrites ancestry. Install its tree as a fast-forward from
            // the integration commit, then publish the actual squash commit.
            let tree = git_value(worktree, &["rev-parse", &format!("{new}^{{tree}}")]).await?;
            promotion_commit(
                worktree,
                &tree,
                old,
                None,
                "Update session after squash promotion",
            )
            .await?
        };
        update_checkout(worktree, branch, old, &candidate, Some(new)).await?;
    }
    Ok(())
}

async fn promotion_commit(
    root: &Path,
    tree: &str,
    parent: &str,
    second_parent: Option<&str>,
    message: &str,
) -> Result<String, AcpError> {
    let mut args = vec!["commit-tree", tree, "-p", parent];
    if let Some(parent) = second_parent {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", message]);
    let (ok, commit, error) = run_git_with_author(root, &args).await?;
    if ok {
        Ok(commit)
    } else {
        Err(AcpError::Git(error))
    }
}

pub async fn promote_session(
    project_root: &Path,
    base_branch: &str,
    base_commit_sha: &str,
    integration_branch: &str,
    mode: PromoteMode,
) -> Result<PromoteResult, AcpError> {
    promote_reviewed_session(
        project_root,
        base_branch,
        base_commit_sha,
        integration_branch,
        mode,
        None,
    )
    .await
}

fn promotion_conflict(base_branch: &str, paths: &str) -> AcpError {
    AcpError::Git(format!(
        "The target and session have conflicting edits ({paths}). Merge {base_branch} into the session worktree, resolve the conflicts there, then refresh the review."
    ))
}

async fn merged_session_tree(
    root: &Path,
    target: &str,
    source: &str,
    base_branch: &str,
) -> Result<String, AcpError> {
    let output = git_output(
        root,
        &["merge-tree", "--write-tree", "--name-only", target, source],
    )
    .await?;
    let report = String::from_utf8_lossy(&output.stdout);
    match output.status.code() {
        Some(0) => report
            .lines()
            .next()
            .map(str::to_owned)
            .ok_or_else(|| AcpError::Git("Git returned no merged tree".into())),
        Some(1) => {
            let paths = report
                .lines()
                .skip(1)
                .take_while(|line| !line.is_empty())
                .take(8)
                .collect::<Vec<_>>()
                .join(", ");
            Err(promotion_conflict(base_branch, &paths))
        }
        Some(129) if crate::ssh_worktrees::is_remote(root) => {
            crate::ssh_worktrees::merge_in_scratch_worktree(root, target, source).await
        }
        Some(129) => merge_in_scratch_worktree(root, target, source, base_branch).await,
        _ => Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )),
    }
}

// Git before 2.38 lacks merge-tree --write-tree. Compute the same three-way
// result in a temporary checkout without starting a merge in either user's tree.
async fn merge_in_scratch_worktree(
    root: &Path,
    target: &str,
    source: &str,
    base_branch: &str,
) -> Result<String, AcpError> {
    let scratch = tempfile::tempdir()?;
    let temp = dunce::simplified(scratch.path()).to_string_lossy();
    git_change(root, &["worktree", "add", "--detach", &temp, target]).await?;
    let result = async {
        let (ok, _, detail) = run_git_with_author(
            scratch.path(),
            &["merge", "--no-commit", "--no-ff", "--no-autostash", source],
        )
        .await?;
        if ok {
            return git_value(scratch.path(), &["write-tree"]).await;
        }
        let paths = git_value(scratch.path(), &["diff", "--name-only", "--diff-filter=U"]).await?;
        if paths.is_empty() {
            Err(AcpError::Git(detail))
        } else {
            Err(promotion_conflict(
                base_branch,
                &paths.lines().take(8).collect::<Vec<_>>().join(", "),
            ))
        }
    }
    .await;
    git_change(root, &["worktree", "remove", "--force", &temp]).await?;
    result
}

pub async fn promote_reviewed_session(
    project_root: &Path,
    base_branch: &str,
    base_commit_sha: &str,
    integration_branch: &str,
    mode: PromoteMode,
    expected_target: Option<&str>,
) -> Result<PromoteResult, AcpError> {
    let root = repository_root(project_root).await?;
    let root = root.as_path();
    let target = clean_target(root, base_branch, base_commit_sha, expected_target).await?;
    let source = git_value(
        root,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{integration_branch}^{{commit}}"),
        ],
    )
    .await?;
    let ancestor = git_value(root, &["merge-base", &target, &source]).await?;
    let fast_forward = ancestor == target;
    let target_tree = git_value(root, &["rev-parse", &format!("{target}^{{tree}}")]).await?;
    let tree = if fast_forward {
        git_value(root, &["rev-parse", &format!("{source}^{{tree}}")]).await?
    } else if ancestor == source {
        target_tree.clone()
    } else {
        merged_session_tree(root, &target, &source, base_branch).await?
    };
    let candidate = match mode {
        PromoteMode::Merge | PromoteMode::Patch if fast_forward => source.clone(),
        PromoteMode::Merge if ancestor == source => target.clone(),
        PromoteMode::Patch | PromoteMode::Squash if tree == target_tree => target.clone(),
        _ => {
            let msg = format!("Promote session {integration_branch} into {base_branch}");
            let second_parent = (mode == PromoteMode::Merge).then_some(source.as_str());
            promotion_commit(root, &tree, &target, second_parent, &msg).await?
        }
    };
    let new_head = (mode != PromoteMode::Patch).then(|| candidate.clone());
    update_checkout(root, base_branch, &target, &candidate, new_head.as_deref()).await?;
    let summary = match mode {
        PromoteMode::Merge => format!("Merged {integration_branch} into {base_branch}"),
        PromoteMode::Squash => format!("Squash-merged {integration_branch} into {base_branch}"),
        PromoteMode::Patch => format!("Applied session changes to {base_branch} as unstaged edits"),
    };
    Ok(PromoteResult {
        mode,
        target_branch: base_branch.into(),
        summary,
        new_head_sha: new_head,
        integration_commit_sha: source,
    })
}

/// Removes `.meta-harness/worktrees/<sid>` checkouts on disk while preserving
/// session Git branches (`refs/heads/mh/<sid>/*`) so archived sessions can be restored.
pub async fn prune_session_worktree_checkouts(
    project_root: &Path,
    session_id: &str,
) -> Result<(), AcpError> {
    if crate::ssh_worktrees::is_remote(project_root) {
        return crate::ssh_worktrees::prune_checkouts(project_root, session_id).await;
    }
    let status = inspect_repo(project_root).await;
    if !status.is_git_repo {
        return Ok(());
    }

    let root = dunce::canonicalize(project_root)?;
    let session_wt_dir = session_worktree_dir(&root, session_id);
    let managed = recovery::recover_checkouts(&root, session_id, None).await?;
    // This rollback-only entry point has no recovery storage. Require the
    // regular lifecycle to preserve changed or off-branch checkouts first.
    for path in &managed {
        if crate::virtual_worktrees::workspace(path).is_none()
            && tokio::fs::symlink_metadata(path)
                .await
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        verify_managed_checkout(&root, path)
            .await?
            .require_managed_head()?;
        if crate::virtual_worktrees::workspace(path)
            .is_some_and(|workspace| !workspace.dirty_paths().is_empty())
        {
            return Err(AcpError::Git(
                "Preserve the virtual worktree before pruning it.".into(),
            ));
        }
        if !crate::virtual_worktrees::has_virtual_backing(path)
            || crate::virtual_worktrees::workspace(path).is_some()
        {
            clean_worktree_head(path).await?;
        } else if crate::virtual_worktrees::has_dirty_backing(path)? {
            return Err(AcpError::Git(
                "Preserve the unmounted virtual worktree before pruning it.".into(),
            ));
        }
    }

    if session_wt_dir.exists() {
        for attempt in 0..6 {
            if let Ok(mut rd) = tokio::fs::read_dir(&session_wt_dir).await {
                while let Ok(Some(entry)) = rd.next_entry().await {
                    let p = entry.path();
                    let kind = entry.file_type().await?;
                    if managed.contains(&p)
                        && (crate::virtual_worktrees::workspace(&p).is_some()
                            || (kind.is_dir() && p.join(".git").is_file()))
                    {
                        crate::virtual_worktrees::unmount(&p).await?;
                        let p_str = dunce::simplified(&p).to_string_lossy().into_owned();
                        git_change(project_root, &["worktree", "remove", "--force", &p_str])
                            .await?;
                        crate::virtual_worktrees::discard_new_backing(&p).await?;
                    } else if kind.is_file()
                        && matches!(entry.file_name().to_str(), Some(".DS_Store" | "Thumbs.db"))
                    {
                        tokio::fs::remove_file(p).await?;
                    } else if kind.is_dir()
                        && entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.starts_with(".mh-vfs-checkout-"))
                    {
                        match mh_core::scoped_file::remove_empty_dir(&p) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
            }
            crate::virtual_worktrees::ensure_native_mount_idle(&session_wt_dir)?;
            if crate::virtual_worktrees::any_mounted_under(&session_wt_dir) {
                return Err(AcpError::Git(
                    "A virtual checkout is still mounted in the session directory.".into(),
                ));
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

    Ok(())
}

pub async fn prune_session_worktrees(
    project_root: &Path,
    session_id: &str,
) -> Result<(), AcpError> {
    prune_session_worktree_checkouts(project_root, session_id).await?;
    remove_session_git_refs(project_root, session_id).await
}

pub async fn remove_session_git_refs(
    project_root: &Path,
    session_id: &str,
) -> Result<(), AcpError> {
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
        .filter(|branch| {
            let prefix = format!("mh/{sid}/");
            let Some(role) = branch.strip_prefix(&prefix) else {
                return false;
            };
            let role = role
                .strip_prefix("worktrees/")
                .and_then(|role| role.strip_suffix("/head"))
                .unwrap_or(role);
            role == "integration"
                || role.strip_prefix("exec-").is_some_and(|handle| {
                    !handle.is_empty() && sanitize_ref_component(handle) == handle
                })
        })
    {
        // Git refuses deletion when another checkout still has the branch open.
        if let Err(error) = git_change(project_root, &["branch", "-D", "--", branch]).await {
            failures.push(format!("{branch}: {error}"));
        }
    }
    if !crate::ssh_worktrees::is_remote(project_root)
        && let Err(error) = versions::drop_retained_revisions(project_root, session_id).await
    {
        failures.push(error.to_string());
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

pub async fn has_session_recovery_refs(
    project_root: &Path,
    session_id: &str,
) -> Result<bool, AcpError> {
    let prefix = format!(
        "refs/heads/mh-recovered/{}/",
        sanitize_ref_component(session_id)
    );
    Ok(!git_value(
        project_root,
        &["for-each-ref", "--count=1", "--format=%(refname)", &prefix],
    )
    .await?
    .is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    mod cargo_seed;

    #[tokio::test]
    async fn virtual_rollback_keeps_backing_when_git_cannot_remove_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        init_git_repo(&root).await.unwrap();
        let checkout = create_session_integration_worktree(&root, "rollback")
            .await
            .unwrap();
        let path_arg = dunce::simplified(&checkout.path).to_str().unwrap();
        let upper = checkout
            .path
            .parent()
            .unwrap()
            .join(".vfs-upper")
            .join("_integration");
        std::fs::create_dir_all(&upper).unwrap();
        let draft = upper.join("draft");
        std::fs::write(&draft, "recoverable").unwrap();

        git_change(&root, &["worktree", "lock", path_arg])
            .await
            .unwrap();
        assert!(
            rollback_new_virtual_worktree(&root, &checkout.path, path_arg)
                .await
                .is_err()
        );
        assert!(checkout.path.join(".git").is_file());
        assert_eq!(std::fs::read_to_string(&draft).unwrap(), "recoverable");

        git_change(&root, &["worktree", "unlock", path_arg])
            .await
            .unwrap();
        rollback_new_virtual_worktree(&root, &checkout.path, path_arg)
            .await
            .unwrap();
        assert!(!checkout.path.exists());
        assert!(!upper.exists());
    }

    #[tokio::test]
    async fn quick_preservation_checks_untracked_ignored_and_failed_status() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        init_git_repo(&root).await.unwrap();
        git_change(&root, &["config", "status.showUntrackedFiles", "no"])
            .await
            .unwrap();
        std::fs::create_dir_all(root.join(".meta-harness/worktrees")).unwrap();
        assert!(
            !quick_workspace_needs_preservation(&root, "s_fixture", Some("main"))
                .await
                .unwrap()
        );
        let draft = root.join("draft.txt");
        std::fs::write(&draft, "keep the draft").unwrap();
        assert!(
            quick_workspace_needs_preservation(&root, "s_fixture", Some("main"))
                .await
                .unwrap()
        );
        std::fs::write(root.join(".git/info/exclude"), "draft.txt\n").unwrap();
        assert!(
            quick_workspace_needs_preservation(&root, "s_fixture", Some("main"))
                .await
                .unwrap()
        );
        std::fs::write(root.join(".git/HEAD"), "invalid HEAD").unwrap();
        assert!(
            quick_workspace_needs_preservation(&root, "s_fixture", Some("main"))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(draft).unwrap(), "keep the draft");
    }

    #[test]
    fn github_clone_helper_quotes_the_resolved_executable_for_git_shell() {
        let cli = Path::new("tools/GitHub CLI's/gh");
        assert_eq!(
            github_clone_helper(cli).unwrap(),
            "credential.https://github.com.helper=!'tools/GitHub CLI'\\''s/gh' auth git-credential"
        );
    }

    #[tokio::test]
    async fn a_racing_git_switch_cannot_stage_files_during_promotion() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_git_repo(root).await.unwrap();
        let session = ensure_session_integration_worktree(root, "switch-race")
            .await
            .unwrap();
        std::fs::write(session.path.join("session.txt"), "session").unwrap();
        let source = commit_worktree_if_dirty(&session.path, "session", "Session change")
            .await
            .unwrap()
            .unwrap()
            .0;
        git_change(root, &["switch", "-c", "external"])
            .await
            .unwrap();
        std::fs::write(root.join("external.txt"), "external").unwrap();
        let external = commit_worktree_if_dirty(root, "external", "Other branch")
            .await
            .unwrap()
            .unwrap()
            .0;
        git_change(root, &["switch", session.base_branch.as_deref().unwrap()])
            .await
            .unwrap();

        // Stop at the two real publication boundaries so the competing Git
        // command runs deterministically while the new files are visible.
        git_change(root, &["update-index", "--split-index"])
            .await
            .unwrap();
        let index = PromotionIndex::lock(root, None).await.unwrap();
        let staged = index.copy().await.unwrap();
        checkout_candidate(root, &session.base_commit_sha, &source, &staged)
            .await
            .unwrap();
        assert!(!run_git(root, &["switch", "external"]).await.unwrap().0);
        assert!(
            git_value(root, &["diff", "--cached", "--name-only"])
                .await
                .unwrap()
                .is_empty()
        );
        index.publish(root, None, staged).await.unwrap();
        assert!(!run_git(root, &["switch", "external"]).await.unwrap().0);
        git_change(
            root,
            &["update-ref", "HEAD", &source, &session.base_commit_sha],
        )
        .await
        .unwrap();
        drop(index);
        assert_eq!(get_head_sha(root).await.as_deref(), Some(source.as_str()));
        assert_eq!(
            git_value(root, &["rev-parse", "external"]).await.unwrap(),
            external
        );
        assert!(!root.join("external.txt").exists());
        assert!(
            git_value(root, &["status", "--porcelain"])
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn partial_windows_checkout_reports_recovery_without_advancing_the_branch() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["a.txt", "z.txt"] {
            std::fs::write(root.join(name), "original").unwrap();
        }
        init_git_repo(root).await.unwrap();
        let session = ensure_session_integration_worktree(root, "locked")
            .await
            .unwrap();
        for name in ["a.txt", "z.txt"] {
            std::fs::write(session.path.join(name), "session").unwrap();
        }
        commit_worktree_if_dirty(&session.path, "session", "Update both files")
            .await
            .unwrap();
        // Permit readers and writers while preventing Git from unlinking this file.
        let _open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(root.join("z.txt"))
            .unwrap();
        let err = promote_session(
            root,
            session.base_branch.as_deref().unwrap(),
            &session.base_commit_sha,
            &session.branch,
            PromoteMode::Merge,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("git status"), "{err}");
        assert_eq!(
            get_head_sha(root).await.as_deref(),
            Some(session.base_commit_sha.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(root.join("z.txt")).unwrap(),
            "original"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "session"
        );
    }

    #[tokio::test]
    async fn promotion_protects_ignored_files_and_existing_merge_state() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
        init_git_repo(root).await.unwrap();
        let session = ensure_session_integration_worktree(root, "ignored")
            .await
            .unwrap();
        let base = session.base_branch.as_deref().unwrap();
        std::fs::write(session.path.join(".env"), "session contents").unwrap();
        git_change(&session.path, &["add", "-f", ".env"])
            .await
            .unwrap();
        commit_worktree_if_dirty(&session.path, "session", "Track .env")
            .await
            .unwrap();
        std::fs::write(root.join(".env"), "local ignored contents").unwrap();
        for mode in [PromoteMode::Merge, PromoteMode::Squash, PromoteMode::Patch] {
            let err = promote_session(root, base, &session.base_commit_sha, &session.branch, mode)
                .await
                .unwrap_err();
            assert!(err.to_string().contains(".env"), "{err}");
            assert_eq!(
                std::fs::read_to_string(root.join(".env")).unwrap(),
                "local ignored contents"
            );
            assert_eq!(
                get_head_sha(root).await.as_deref(),
                Some(session.base_commit_sha.as_str())
            );
            assert!(
                git_value(root, &["status", "--porcelain"])
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        // An empty commit can start a real merge without changing index or working files.
        git_change(root, &["checkout", "-b", "external"])
            .await
            .unwrap();
        assert!(
            run_git_with_author(root, &["commit", "--allow-empty", "-m", "External work"])
                .await
                .unwrap()
                .0
        );
        git_change(root, &["checkout", base]).await.unwrap();
        assert!(
            run_git_with_author(root, &["merge", "--no-ff", "--no-commit", "external"])
                .await
                .unwrap()
                .0
        );
        let pending = git_value(root, &["rev-parse", "MERGE_HEAD"]).await.unwrap();
        assert!(
            git_value(root, &["status", "--porcelain"])
                .await
                .unwrap()
                .is_empty()
        );
        let err = promote_session(
            root,
            base,
            &session.base_commit_sha,
            &session.branch,
            PromoteMode::Squash,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("in progress"), "{err}");
        assert_eq!(
            git_value(root, &["rev-parse", "MERGE_HEAD"]).await.unwrap(),
            pending
        );
    }

    #[tokio::test]
    async fn promotion_preserves_external_and_session_commits_on_separate_lines() {
        for mode in [PromoteMode::Patch, PromoteMode::Squash, PromoteMode::Merge] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let original = "first\n2\n3\n4\n5\n6\n7\n8\n9\nlast\n";
            std::fs::write(root.join("both.txt"), original).unwrap();
            init_git_repo(root).await.unwrap();
            let session = ensure_session_integration_worktree(root, "concurrent")
                .await
                .unwrap();
            let base = session.base_branch.as_deref().unwrap();
            std::fs::write(
                session.path.join("both.txt"),
                original.replace("first", "session"),
            )
            .unwrap();
            let source = commit_worktree_if_dirty(&session.path, "session", "Session change")
                .await
                .unwrap()
                .unwrap()
                .0;
            std::fs::write(root.join("both.txt"), original.replace("last", "external")).unwrap();
            let target = commit_worktree_if_dirty(root, "external", "External change")
                .await
                .unwrap()
                .unwrap()
                .0;
            if mode == PromoteMode::Merge {
                assert_eq!(
                    merge_in_scratch_worktree(root, &target, &source, base)
                        .await
                        .unwrap(),
                    merged_session_tree(root, &target, &source, base)
                        .await
                        .unwrap()
                );
            }
            let stale = promote_reviewed_session(
                root,
                base,
                &session.base_commit_sha,
                &session.branch,
                mode,
                Some(&session.base_commit_sha),
            )
            .await
            .unwrap_err();
            assert!(stale.to_string().contains("after review"));
            let result = promote_reviewed_session(
                root,
                base,
                &session.base_commit_sha,
                &session.branch,
                mode,
                Some(&target),
            )
            .await
            .unwrap();
            let combined = std::fs::read_to_string(root.join("both.txt"))
                .unwrap()
                .replace("\r\n", "\n");
            assert_eq!(
                combined,
                original
                    .replace("first", "session")
                    .replace("last", "external")
            );
            if mode == PromoteMode::Patch {
                assert_eq!(get_head_sha(root).await.as_deref(), Some(target.as_str()));
                assert!(result.new_head_sha.is_none());
                assert!(
                    run_git(root, &["diff", "--cached", "--quiet"])
                        .await
                        .unwrap()
                        .0
                );
            } else {
                let parents = git_value(root, &["show", "-s", "--format=%P", "HEAD"])
                    .await
                    .unwrap();
                let expected = if mode == PromoteMode::Merge {
                    format!("{target} {source}")
                } else {
                    target
                };
                assert_eq!(parents, expected);
                assert!(
                    git_value(root, &["status", "--porcelain"])
                        .await
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }

    #[tokio::test]
    async fn conflicts_and_racing_local_changes_leave_the_checkout_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("same.txt"), "original").unwrap();
        init_git_repo(root).await.unwrap();
        let session = ensure_session_integration_worktree(root, "overlap")
            .await
            .unwrap();
        let base = session.base_branch.as_deref().unwrap();
        std::fs::write(session.path.join("same.txt"), "session").unwrap();
        let source = commit_worktree_if_dirty(&session.path, "session", "Session change")
            .await
            .unwrap()
            .unwrap()
            .0;
        std::fs::write(root.join("same.txt"), "external").unwrap();
        let target = commit_worktree_if_dirty(root, "external", "External change")
            .await
            .unwrap()
            .unwrap()
            .0;
        for mode in [PromoteMode::Merge, PromoteMode::Squash, PromoteMode::Patch] {
            let err = promote_session(root, base, &session.base_commit_sha, &session.branch, mode)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("same.txt"), "{err}");
            assert_eq!(get_head_sha(root).await.as_deref(), Some(target.as_str()));
            assert!(
                git_value(root, &["status", "--porcelain"])
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(!worktree_has_merge(root).await.unwrap());
        }
        // Exercise the final, locked checkout separately: these changes arrive after
        // the outer preflight and candidate computation, just before installation.
        std::fs::write(root.join("same.txt"), "staged outside work").unwrap();
        git_change(root, &["add", "same.txt"]).await.unwrap();
        std::fs::write(root.join("same.txt"), "later unstaged work").unwrap();
        assert!(
            update_checkout(root, base, &target, &source, Some(&source))
                .await
                .is_err()
        );
        assert_eq!(
            git_value(root, &["show", ":same.txt"]).await.unwrap(),
            "staged outside work"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("same.txt")).unwrap(),
            "later unstaged work"
        );
        assert_eq!(get_head_sha(root).await.as_deref(), Some(target.as_str()));
        assert!(!root.join(".git/HEAD.lock").exists());
    }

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

    // Container workers check out `mh/<sid>/worktrees/integration/head` and keep
    // the stored `mh/<sid>/integration` name as a symbolic alias (#45).
    #[tokio::test]
    async fn promotion_syncs_an_isolated_integration_branch_after_the_base_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        std::fs::write(root.join("README.md"), "# Init\n").unwrap();
        init_git_repo(&root).await.unwrap();

        let int = ensure_session_integration_worktree(&root, "s_alias")
            .await
            .unwrap();
        let base = int.base_branch.clone().unwrap_or_else(|| "main".into());
        let backing = isolate_worker_git_branch(&int.path, "s_alias")
            .await
            .unwrap();
        assert_eq!(
            backing,
            PathBuf::from("refs/heads/mh/s_alias/worktrees/integration/head")
        );

        std::fs::write(int.path.join("session.txt"), "session\n").unwrap();
        commit_worktree_if_dirty(&int.path, "claude", "Session work")
            .await
            .unwrap()
            .unwrap();

        // The project checkout moves on after the session started.
        std::fs::write(root.join("external.txt"), "external\n").unwrap();
        git_change(&root, &["add", "external.txt"]).await.unwrap();
        let (ok, _, error) = run_git_with_author(&root, &["commit", "-m", "External work"])
            .await
            .unwrap();
        assert!(ok, "{error}");

        for mode in [PromoteMode::Merge, PromoteMode::Squash] {
            std::fs::write(int.path.join("session.txt"), format!("{mode:?}\n")).unwrap();
            commit_worktree_if_dirty(&int.path, "claude", "More session work")
                .await
                .unwrap()
                .unwrap();
            let target = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();
            let promoted = promote_session(&root, &base, &int.base_commit_sha, &int.branch, mode)
                .await
                .unwrap();
            let new_sha = promoted.new_head_sha.unwrap();
            assert_ne!(new_sha, target);

            sync_promoted_integration(
                &int.path,
                &int.branch,
                &promoted.integration_commit_sha,
                &new_sha,
            )
            .await
            .unwrap();

            let head_tree = git_value(&int.path, &["rev-parse", "HEAD^{tree}"])
                .await
                .unwrap();
            let new_tree = git_value(&root, &["rev-parse", &format!("{new_sha}^{{tree}}")])
                .await
                .unwrap();
            assert_eq!(head_tree, new_tree, "{mode:?}");
            assert_eq!(
                git_value(&int.path, &["symbolic-ref", "HEAD"])
                    .await
                    .unwrap(),
                backing.to_str().unwrap(),
                "{mode:?}"
            );
            assert_eq!(
                git_value(&int.path, &["rev-parse", &int.branch])
                    .await
                    .unwrap(),
                git_value(&int.path, &["rev-parse", "HEAD"]).await.unwrap(),
                "{mode:?}"
            );
            let diff = get_session_diff(&root, &int.path, Some(&base), Some(&new_sha), &int.branch)
                .await
                .unwrap();
            assert_eq!(diff.diff_stat.files_changed, 0, "{mode:?}");
        }
    }
}
#[tokio::test]
async fn reverting_new_integration_also_removes_its_managed_upper() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    std::fs::write(root.join("tracked.txt"), "project content").unwrap();
    init_git_repo(&root).await.unwrap();
    let checkout = create_session_integration_worktree(&root, "failed-registration")
        .await
        .unwrap();
    let parent = checkout.path.parent().unwrap().to_owned();
    let marker = crate::virtual_worktrees::marker(&checkout.path).unwrap();
    std::fs::create_dir_all(marker.parent().unwrap().join("files")).unwrap();
    std::fs::write(&marker, b"meta-harness-vfs-v1").unwrap();
    std::fs::write(
        marker.parent().unwrap().join("files/fixture"),
        b"managed data",
    )
    .unwrap();

    let state = marker.parent().unwrap().join("state.json");
    std::fs::write(&state, br#"{"records":{},"dirty":["fixture"]}"#).unwrap();
    assert!(
        discard_new_integration_worktree(&root, &checkout)
            .await
            .is_err()
    );
    assert!(marker.is_file());
    assert!(checkout.path.is_dir());
    std::fs::write(&state, br#"{"records":{},"dirty":[]}"#).unwrap();
    discard_new_integration_worktree(&root, &checkout)
        .await
        .unwrap();
    assert!(!checkout.path.exists());
    assert!(!parent.exists());
    assert!(
        !run_git(
            &root,
            &[
                "show-ref",
                "--verify",
                &format!("refs/heads/{}", checkout.branch)
            ]
        )
        .await
        .unwrap()
        .0
    );
    assert_eq!(
        std::fs::read(root.join("tracked.txt")).unwrap(),
        b"project content"
    );
}

/// A session checkout whose base holds `files`, plus helpers to review and discard.
#[cfg(test)]
struct DiscardFixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    checkout: IntegrationWorktree,
}

#[cfg(test)]
impl DiscardFixture {
    async fn new(session: &str, files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        for (path, content) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        init_git_repo(&root).await.unwrap();
        // The byte assertions and concurrent editors below expect the fixture's LF endings.
        git_value(&root, &["config", "--local", "core.autocrlf", "false"])
            .await
            .unwrap();
        let checkout = create_session_integration_worktree(&root, session)
            .await
            .unwrap();
        Self {
            _temp: temp,
            root,
            checkout,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.checkout.path.join(relative)
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }

    async fn commit(&self) {
        commit_worktree_if_dirty(&self.checkout.path, "codex", "change files")
            .await
            .unwrap();
    }

    async fn git(&self, args: &[&str]) -> String {
        git_value(&self.checkout.path, args).await.unwrap()
    }

    /// Git cannot move the branch while its lock exists, so a discard fails last.
    async fn lock_branch(&self) -> PathBuf {
        let lock = self
            .git(&[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                &format!("refs/heads/{}.lock", self.checkout.branch),
            ])
            .await;
        let lock = PathBuf::from(lock);
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "").unwrap();
        lock
    }

    /// Temporary files a discard left in the top folder.
    fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(&self.checkout.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(".mh-discard-"))
            .collect()
    }

    async fn review(&self) -> Vec<ChangedFile> {
        get_session_diff(
            &self.root,
            &self.checkout.path,
            self.checkout.base_branch.as_deref(),
            Some(&self.checkout.base_commit_sha),
            &self.checkout.branch,
        )
        .await
        .unwrap()
        .files
    }

    async fn reviewed(&self, path: &str) -> ChangedFile {
        let files = self.review().await;
        files.into_iter().find(|file| file.path == path).unwrap()
    }

    async fn discard(&self, file: &ChangedFile) -> Result<DiscardOutcome, AcpError> {
        revert_workspace_file_to_base(
            &self.root,
            &self.checkout.path,
            self.checkout.base_branch.as_deref(),
            Some(&self.checkout.base_commit_sha),
            &file.path,
            file.old_path.as_deref().filter(|_| file.status == 'R'),
            file.fingerprint.as_deref().unwrap(),
        )
        .await
    }
}

#[tokio::test]
async fn discarding_restores_modified_and_deletes_added_files() {
    let fixture = DiscardFixture::new("discard", &[("tracked.txt", "original\n")]).await;
    std::fs::write(fixture.path("tracked.txt"), "modified\n").unwrap();
    std::fs::create_dir(fixture.path("docs")).unwrap();
    std::fs::write(fixture.path("docs/added.txt"), "new file\n").unwrap();
    fixture.commit().await;

    let file = fixture.reviewed("tracked.txt").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_some());
    assert_eq!(fixture.read("tracked.txt"), "original\n");

    let file = fixture.reviewed("docs/added.txt").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_some());
    assert!(!fixture.path("docs").exists());

    assert!(fixture.review().await.is_empty());
    assert_eq!(fixture.git(&["status", "--porcelain"]).await, "");
}

#[tokio::test]
async fn discarding_a_rename_restores_the_original_in_one_commit() {
    let original = "fn a() {}\nfn b() {}\nfn c() {}\n";
    let fixture = DiscardFixture::new("discard-rename", &[("src/a.rs", original)]).await;
    std::fs::rename(fixture.path("src/a.rs"), fixture.path("src/b.rs")).unwrap();
    fixture.commit().await;
    let file = fixture.reviewed("src/b.rs").await;
    assert_eq!(file.old_path.as_deref(), Some("src/a.rs"));

    // A file that reappeared at the original path is never overwritten.
    std::fs::write(fixture.path("src/a.rs"), "new work\n").unwrap();
    assert!(fixture.discard(&file).await.is_err());
    assert_eq!(fixture.read("src/a.rs"), "new work\n");
    assert_eq!(fixture.read("src/b.rs"), original);
    std::fs::remove_file(fixture.path("src/a.rs")).unwrap();

    let (head, previous) = fixture.discard(&file).await.unwrap().commit.unwrap();
    assert_eq!(fixture.read("src/a.rs"), original);
    assert!(!fixture.path("src/b.rs").exists());
    assert_eq!(
        fixture.git(&["rev-parse", &format!("{head}^")]).await,
        previous
    );
    assert!(fixture.review().await.is_empty());
    assert_eq!(fixture.git(&["status", "--porcelain"]).await, "");
}

#[tokio::test]
async fn discarding_rejects_edits_made_after_the_review() {
    let fixture = DiscardFixture::new("discard-stale", &[("a.txt", "one\ntwo\nthree\n")]).await;
    std::fs::rename(fixture.path("a.txt"), fixture.path("b.txt")).unwrap();
    fixture.commit().await;
    let stale = fixture.reviewed("b.txt").await;

    std::fs::write(fixture.path("b.txt"), "unsaved elsewhere\n").unwrap();
    let error = fixture.discard(&stale).await.unwrap_err().to_string();
    assert!(error.contains("changed since you reviewed it"), "{error}");
    assert_eq!(fixture.read("b.txt"), "unsaved elsewhere\n");
    assert!(!fixture.path("a.txt").exists());

    // A pinned review shows the commit, so an edit on disk leaves it without a fingerprint.
    let head = fixture.git(&["rev-parse", "HEAD"]).await;
    let base = &fixture.checkout.base_commit_sha;
    let pinned = async || {
        get_committed_session_diff(
            &fixture.root,
            &fixture.checkout.path,
            None,
            base,
            &head,
            &fixture.checkout.branch,
        )
        .await
        .unwrap()
        .files
        .remove(0)
    };
    assert_eq!(pinned().await.fingerprint, None);
    fixture.git(&["checkout", "--", "b.txt"]).await;
    let file = pinned().await;
    assert_eq!(file.fingerprint, stale.fingerprint);

    // A new commit also needs a new review.
    std::fs::write(fixture.path("other.txt"), "more\n").unwrap();
    fixture.commit().await;
    assert!(fixture.discard(&file).await.is_err());
    let file = fixture.reviewed("b.txt").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_some());
}

#[tokio::test]
async fn discarding_never_replaces_folders_or_their_contents() {
    let fixture = DiscardFixture::new(
        "discard-kinds",
        &[("README.md", "readme\n"), ("docs/guide.md", "guide\n")],
    )
    .await;
    // A folder now has the deleted file's name, and a file has the folder's name.
    std::fs::remove_file(fixture.path("README.md")).unwrap();
    std::fs::create_dir(fixture.path("README.md")).unwrap();
    std::fs::write(fixture.path("README.md/new.txt"), "untracked work\n").unwrap();
    std::fs::remove_dir_all(fixture.path("docs")).unwrap();
    std::fs::write(fixture.path("docs"), "untracked notes\n").unwrap();

    for path in ["README.md", "docs/guide.md"] {
        let file = fixture.reviewed(path).await;
        assert_eq!(file.status, 'D');
        assert!(fixture.discard(&file).await.is_err(), "{path}");
        assert_eq!(fixture.read("README.md/new.txt"), "untracked work\n");
        assert_eq!(fixture.read("docs"), "untracked notes\n");
    }
    // Discarding the file itself never checks out the folder the base had there.
    let file = fixture.reviewed("docs").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_none());
    assert!(!fixture.path("docs").exists());
    let file = fixture.reviewed("docs/guide.md").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_none());
    assert_eq!(fixture.read("docs/guide.md"), "guide\n");
}

#[tokio::test]
async fn a_failed_discard_restores_the_files_and_the_index() {
    let fixture = DiscardFixture::new(
        "discard-rollback",
        &[("old/a.txt", "one\ntwo\nthree\n"), ("b.txt", "base\n")],
    )
    .await;
    std::fs::create_dir(fixture.path("new")).unwrap();
    std::fs::rename(fixture.path("old/a.txt"), fixture.path("new/a.txt")).unwrap();
    let _ = std::fs::remove_dir(fixture.path("old"));
    std::fs::write(fixture.path("b.txt"), "staged\n").unwrap();
    fixture.commit().await;
    std::fs::write(fixture.path("b.txt"), "staged again\n").unwrap();
    fixture.git(&["add", "b.txt"]).await;
    let state = async || {
        (
            fixture.git(&["rev-parse", "HEAD"]).await,
            fixture.git(&["ls-files", "--stage"]).await,
            fixture.git(&["status", "--porcelain"]).await,
        )
    };
    let before = state().await;

    let reference = fixture.lock_branch().await;
    for path in ["new/a.txt", "b.txt"] {
        let file = fixture.reviewed(path).await;
        assert!(fixture.discard(&file).await.is_err(), "{path}");
        assert_eq!(state().await, before, "{path}");
        assert_eq!(fixture.read("new/a.txt"), "one\ntwo\nthree\n");
        assert_eq!(fixture.read("b.txt"), "staged again\n");
        assert!(!fixture.path("old").exists());
        assert_eq!(fixture.leftovers(), Vec::<String>::new());
    }
    std::fs::remove_file(&reference).unwrap();
    for path in ["new/a.txt", "b.txt"] {
        let file = fixture.reviewed(path).await;
        fixture.discard(&file).await.unwrap();
    }
    assert_eq!(fixture.read("old/a.txt"), "one\ntwo\nthree\n");
    assert_eq!(fixture.read("b.txt"), "base\n");
    assert!(!fixture.path("new").exists());
    assert!(fixture.review().await.is_empty());
}

#[tokio::test]
async fn discarding_never_drops_staged_work() {
    let fixture = DiscardFixture::new(
        "discard-staged",
        &[("README.md", "base\n"), ("a.txt", "one\ntwo\nthree\n")],
    )
    .await;
    std::fs::write(fixture.path("README.md"), "reviewed\n").unwrap();
    std::fs::rename(fixture.path("a.txt"), fixture.path("b.txt")).unwrap();
    fixture.commit().await;
    let stage = async |path: &str, content: &str| {
        std::fs::write(fixture.path(path), content).unwrap();
        fixture.git(&["add", path]).await;
    };

    // The file on disk reads as it did in the review, but other work is staged.
    let reviewed = fixture.reviewed("README.md").await;
    stage("README.md", "staged later\n").await;
    std::fs::write(fixture.path("README.md"), "reviewed\n").unwrap();
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(error.contains("changed since you reviewed it"), "{error}");
    // A new review shows the file on disk, so it cannot cover the staged version.
    let reviewed = fixture.reviewed("README.md").await;
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(error.contains("staged changes that differ"), "{error}");
    assert_eq!(fixture.git(&["show", ":README.md"]).await, "staged later");
    assert_eq!(fixture.read("README.md"), "reviewed\n");

    // The same holds for a rename's original path, where nothing is on disk.
    let reviewed = fixture.reviewed("b.txt").await;
    assert_eq!(reviewed.old_path.as_deref(), Some("a.txt"));
    stage("a.txt", "staged original\n").await;
    std::fs::remove_file(fixture.path("a.txt")).unwrap();
    assert!(fixture.discard(&reviewed).await.is_err());
    let reviewed = fixture.reviewed("b.txt").await;
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(error.contains("staged changes that differ"), "{error}");
    assert_eq!(fixture.git(&["show", ":a.txt"]).await, "staged original");

    // Staged work the review did show can go, and other staged files stay staged.
    stage("README.md", "reviewed and staged\n").await;
    let reviewed = fixture.reviewed("README.md").await;
    assert!(fixture.discard(&reviewed).await.unwrap().commit.is_some());
    assert_eq!(fixture.read("README.md"), "base\n");
    assert_eq!(fixture.git(&["show", ":README.md"]).await, "base");
    assert_eq!(fixture.git(&["show", ":a.txt"]).await, "staged original");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_discard_keeps_edits_made_meanwhile() {
    let fixture = DiscardFixture::new("discard-late-edit", &[("README.md", "base\n")]).await;
    std::fs::write(fixture.path("README.md"), "reviewed\n").unwrap();
    fixture.commit().await;
    let head = fixture.git(&["rev-parse", "HEAD"]).await;
    let reviewed = fixture.reviewed("README.md").await;
    // Give the edit below time to land while Git waits for the branch.
    fixture
        .git(&["config", "core.filesRefLockTimeout", "3000"])
        .await;
    let lock = fixture.lock_branch().await;
    let path = fixture.path("README.md");
    let editor = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if std::fs::read_to_string(&path).is_ok_and(|content| content == "base\n") {
                std::fs::write(&path, "new edit during discard\n").unwrap();
                return true;
            }
            std::thread::yield_now();
        }
        false
    });
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(editor.join().unwrap());
    assert_eq!(fixture.read("README.md"), "new edit during discard\n");
    let leftovers = fixture.leftovers();
    assert_eq!(leftovers.len(), 1);
    assert_eq!(fixture.read(&leftovers[0]), "reviewed\n");
    let kept = format!(
        "git command failed: README.md was edited while it was being discarded. That edit is still in place, and the version you reviewed is kept as {}.",
        leftovers[0]
    );
    assert!(error.starts_with(&kept), "{error}");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).await, head);
    assert_eq!(fixture.git(&["show", ":README.md"]).await, "reviewed");
    std::fs::remove_file(lock).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discard_never_commits_edits_made_meanwhile() {
    let fixture = DiscardFixture::new("discard-commit", &[("README.md", "base\n")]).await;
    std::fs::write(fixture.path("README.md"), "reviewed\n").unwrap();
    fixture.commit().await;
    let reviewed = fixture.reviewed("README.md").await;
    fixture
        .git(&["config", "core.filesRefLockTimeout", "30000"])
        .await;
    // Git waits for the branch until the edit has landed, then commits.
    let lock = fixture.lock_branch().await;
    let path = fixture.path("README.md");
    let editor = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut edited = false;
        while !edited && std::time::Instant::now() < deadline {
            if std::fs::read_to_string(&path).is_ok_and(|content| content == "base\n") {
                std::fs::write(&path, "unreviewed edit\n").unwrap();
                edited = true;
            }
            std::thread::yield_now();
        }
        std::fs::remove_file(lock).unwrap();
        edited
    });
    assert!(fixture.discard(&reviewed).await.unwrap().commit.is_some());
    assert!(editor.join().unwrap());
    assert_eq!(fixture.git(&["show", "HEAD:README.md"]).await, "base");
    assert_eq!(fixture.git(&["show", ":README.md"]).await, "base");
    assert_eq!(fixture.read("README.md"), "unreviewed edit\n");
    assert_eq!(fixture.leftovers(), Vec::<String>::new());
}

#[cfg(unix)]
#[tokio::test]
async fn discarding_never_replaces_a_file_that_appears_meanwhile() {
    let fixture = DiscardFixture::new("discard-appears", &[("a.txt", "one\ntwo\nthree\n")]).await;
    std::fs::rename(fixture.path("a.txt"), fixture.path("b.txt")).unwrap();
    fixture.commit().await;
    let reviewed = fixture.reviewed("b.txt").await;
    // Git runs this filter after the checks and before any file moves.
    let filter = async |script: &str| {
        fixture.git(&["config", "filter.late.smudge", script]).await;
    };
    std::fs::write(
        fixture.root.join(".git/info/attributes"),
        "a.txt filter=late\n",
    )
    .unwrap();

    filter("echo late > a.txt; cat").await;
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(error.contains("a.txt exists again"), "{error}");
    assert_eq!(fixture.read("a.txt"), "late\n");
    assert_eq!(fixture.read("b.txt"), "one\ntwo\nthree\n");
    std::fs::remove_file(fixture.path("a.txt")).unwrap();

    filter("echo late > b.txt; cat").await;
    let error = fixture.discard(&reviewed).await.unwrap_err().to_string();
    assert!(error.contains("changed since you reviewed it"), "{error}");
    assert_eq!(fixture.read("b.txt"), "late\n");
    assert!(!fixture.path("a.txt").exists());
    std::fs::write(fixture.path("b.txt"), "one\ntwo\nthree\n").unwrap();

    // Staging waits its turn, and the restored file passes through the filter.
    filter("git add b.txt 2>/dev/null && echo staged > b.txt; tr a-z A-Z").await;
    assert!(fixture.discard(&reviewed).await.unwrap().commit.is_some());
    assert_eq!(fixture.read("a.txt"), "ONE\nTWO\nTHREE\n");
    assert!(!fixture.path("b.txt").exists());
    assert_eq!(fixture.leftovers(), Vec::<String>::new());
}

#[cfg(unix)]
#[tokio::test]
async fn discarding_restores_links_and_executables() {
    use std::os::unix::fs::PermissionsExt;

    let mut fixture = DiscardFixture::new("discard-modes", &[("run.sh", "echo\n")]).await;
    for (path, target) in [("near", "../outside"), ("far", "/nonexistent/target")] {
        std::os::unix::fs::symlink(target, fixture.path(path)).unwrap();
    }
    let allow = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(fixture.path("run.sh"), permissions).unwrap();
    };
    allow(0o755);
    fixture.commit().await;
    let base = fixture.git(&["rev-parse", "HEAD"]).await;
    for path in ["near", "far"] {
        std::fs::remove_file(fixture.path(path)).unwrap();
        std::fs::write(fixture.path(path), "file\n").unwrap();
    }
    allow(0o644);
    fixture.commit().await;

    fixture.checkout.base_commit_sha = base;
    for path in ["near", "far", "run.sh"] {
        let file = fixture.reviewed(path).await;
        assert!(
            fixture.discard(&file).await.unwrap().commit.is_some(),
            "{path}"
        );
    }
    let link = |path: &str| std::fs::read_link(fixture.path(path)).unwrap();
    assert_eq!(link("near"), Path::new("../outside"));
    assert_eq!(link("far"), Path::new("/nonexistent/target"));
    let mode = fixture.path("run.sh").metadata().unwrap().permissions();
    assert_eq!(mode.mode() & 0o100, 0o100);
    assert_eq!(fixture.git(&["status", "--porcelain"]).await, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn discarding_works_in_a_virtual_worktree() {
    use crate::virtual_worktrees::{VfsWorktreeOptions, probe_vfs_driver, unmount};
    if !probe_vfs_driver().available_for_test().unwrap() {
        return;
    }
    let mut fixture = DiscardFixture::new(
        "discard-native",
        &[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "base\n")],
    )
    .await;
    let data = tempfile::tempdir().unwrap();
    let options = VfsWorktreeOptions {
        data_dir: dunce::canonicalize(data.path()).unwrap(),
        self_exe: which::which("git").unwrap(),
        monitor_url: "http://127.0.0.1:1".into(),
        secret: "fixture".into(),
        seed_dirs: Vec::new(),
    };
    fixture.checkout = create_integration_with_backend(
        &fixture.root,
        "discard-virtual",
        WorkspaceBackend::Vfs(&options),
    )
    .await
    .unwrap();
    let fixture = fixture;
    let workspace = crate::virtual_worktrees::workspace(&fixture.checkout.path).unwrap();
    let path = |path: &str| mh_vfs::RelPath::try_from(path.to_owned()).unwrap();
    workspace
        .rename(&path("a.txt"), &path("c.txt"), false)
        .await
        .unwrap();
    fixture.commit().await;
    workspace
        .replace_file(&path("b.txt"), b"edited\n")
        .await
        .unwrap();
    let stale = fixture.reviewed("b.txt").await;
    workspace
        .replace_file(&path("b.txt"), b"edited again\n")
        .await
        .unwrap();
    let read = async |name: &str| tokio::fs::read_to_string(fixture.path(name)).await.unwrap();
    assert!(fixture.discard(&stale).await.is_err());
    assert_eq!(read("b.txt").await, "edited again\n");

    let rename = fixture.reviewed("c.txt").await;
    let reference = fixture.lock_branch().await;
    let index = fixture.git(&["ls-files", "--stage"]).await;
    assert!(fixture.discard(&rename).await.is_err());
    assert_eq!(fixture.git(&["ls-files", "--stage"]).await, index);
    assert_eq!(read("c.txt").await, "one\ntwo\nthree\n");
    assert!(!fixture.path("a.txt").exists());
    assert!(fixture.leftovers().is_empty());
    std::fs::remove_file(reference).unwrap();

    for name in ["b.txt", "c.txt"] {
        let file = fixture.reviewed(name).await;
        assert!(fixture.discard(&file).await.unwrap().warning.is_none());
        assert!(fixture.leftovers().is_empty());
    }
    assert_eq!(read("a.txt").await, "one\ntwo\nthree\n");
    assert_eq!(read("b.txt").await, "base\n");
    assert!(fixture.review().await.is_empty());
    assert_eq!(fixture.git(&["status", "--porcelain"]).await, "");
    assert!(unmount(&fixture.checkout.path).await.unwrap());
}

#[cfg(unix)]
#[tokio::test]
async fn discarding_from_a_read_only_folder_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let fixture =
        DiscardFixture::new("discard-locked", &[("README.md", "one\ntwo\nthree\n")]).await;
    let folder = fixture.path("locked");
    std::fs::create_dir(&folder).unwrap();
    std::fs::rename(fixture.path("README.md"), folder.join("old.md")).unwrap();
    fixture.commit().await;
    std::fs::write(folder.join("new.txt"), "draft\n").unwrap();
    let lock = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    lock(0o555);
    // Root ignores directory permissions.
    let enforced = std::fs::write(folder.join("probe"), "").is_err();
    if enforced {
        for path in ["locked/old.md", "locked/new.txt"] {
            let file = fixture.reviewed(path).await;
            let error = fixture.discard(&file).await.unwrap_err().to_string();
            assert!(error.contains("Could not delete"), "{error}");
        }
        assert!(!fixture.path("README.md").exists());
        assert_eq!(fixture.read("locked/old.md"), "one\ntwo\nthree\n");
        assert_eq!(fixture.read("locked/new.txt"), "draft\n");
        assert_eq!(
            fixture.git(&["status", "--porcelain"]).await,
            "?? locked/new.txt"
        );
    }
    lock(0o755);
    let _ = std::fs::remove_file(folder.join("probe"));

    let file = fixture.reviewed("locked/new.txt").await;
    assert!(fixture.discard(&file).await.unwrap().commit.is_none());
    assert!(!folder.join("new.txt").exists());
}

#[tokio::test]
async fn user_commit_messages_are_kept_verbatim() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
    init_git_repo(&root).await.unwrap();
    std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
    let message = "Fix parser. Handle empty input and add regression tests for nested blocks\n\nExplain the body.";
    commit_worktree_with_message(&root, message)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        git_value(&root, &["log", "-1", "--format=%B"])
            .await
            .unwrap()
            .trim(),
        message
    );
}
