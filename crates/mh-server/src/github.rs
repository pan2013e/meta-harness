use std::{io, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use mh_acp::worktree::isolate_github_cli_environment;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use ring::digest::{Digest, SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
    sync::{Mutex, OwnedMutexGuard, watch},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    AppState,
    auth::{SessionAccess, generate_random_hex_token},
    routes::{ApiResult, err_resp},
};

const LOGIN_TICKET: &str = "x-mh-github-ticket";
const DEVICE_URL: &str = "https://github.com/login/device";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_LOGIN_BYTES: u64 = 16 * 1024;
const MAX_RESPONSE_BYTES: u64 = 64 * 1024;
const PAGE_SIZE: usize = 30;
const MAX_PAGE: u32 = 1000;

#[derive(Clone, Default)]
pub struct GithubIntegration(Arc<Inner>);

#[derive(Default)]
struct Inner {
    job: Mutex<Option<LoginJob>>,
    change: Arc<Mutex<()>>,
    shutdown: CancellationToken,
    #[cfg(test)]
    cli_override: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DeviceStatus {
    Starting,
    Pending,
    Connected,
    Failed,
    Cancelled,
}

#[derive(Clone, Serialize)]
pub(crate) struct LoginStatus {
    status: DeviceStatus,
    code: Option<String>,
}

struct LoginJob {
    id: Uuid,
    owner: String,
    ticket_hash: Digest,
    cancel: CancellationToken,
    finished: watch::Receiver<bool>,
    snapshot: LoginStatus,
}

#[derive(Serialize)]
pub(crate) struct LoginCreated {
    id: Uuid,
    ticket: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum AccountStatus {
    Missing,
    SignedOut,
    Connected,
    Unavailable,
}

#[derive(Serialize)]
pub(crate) struct GithubStatus {
    status: AccountStatus,
    login: Option<String>,
    agents: mh_switch::AgentGitHubAccessState,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmptyRequest {}

#[derive(Deserialize)]
pub(crate) struct AgentAccessRequest {
    enabled: bool,
}

#[derive(Deserialize)]
struct RepoQuery {
    page: Option<u32>,
}

#[derive(Deserialize, Serialize)]
struct Repository {
    full_name: String,
    private: bool,
}

#[derive(Serialize)]
struct RepositoryPage {
    repositories: Vec<Repository>,
    next_page: Option<u32>,
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/settings/github", get(status))
        .route("/api/settings/github/agents", put(set_agent_access))
        .route("/api/settings/github/login", post(start_login))
        .route(
            "/api/settings/github/login/{id}",
            get(login_status).delete(cancel_login),
        )
        .route("/api/settings/github/setup-git", post(setup_git))
        .route("/api/github/repositories", get(repositories))
        .layer(DefaultBodyLimit::max(1024))
}

impl GithubIntegration {
    pub fn signal_shutdown(&self) {
        self.0.shutdown.cancel();
    }

    pub async fn shutdown(&self) {
        self.signal_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(3), self.0.change.lock()).await;
    }

    pub(crate) async fn executable(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(path) = &self.0.cli_override {
            return Some(path.clone());
        }
        tokio::task::spawn_blocking(|| mh_acp::platform::probe_executable("gh"))
            .await
            .ok()
            .flatten()
    }

    async fn run_login(
        &self,
        cli: PathBuf,
        id: Uuid,
        access: SessionAccess,
        cancel: CancellationToken,
        _change: OwnedMutexGuard<()>,
    ) {
        let final_status = self
            .login_process(&cli, id, access.clone(), cancel.clone())
            .await;
        let final_status = if final_status == DeviceStatus::Cancelled && cancel.is_cancelled() {
            // GitHub CLI can save the account immediately before we signal its process.
            match active_login(&cli, access, &self.0.shutdown).await {
                Ok(_) => DeviceStatus::Connected,
                Err(GhError::SignedOut) => DeviceStatus::Cancelled,
                Err(GhError::Unavailable) => DeviceStatus::Failed,
            }
        } else {
            final_status
        };
        if let Some(job) = self.0.job.lock().await.as_mut().filter(|job| job.id == id) {
            job.snapshot = LoginStatus {
                status: final_status,
                code: None,
            };
        }
    }

    async fn login_process(
        &self,
        cli: &std::path::Path,
        id: Uuid,
        access: SessionAccess,
        cancel: CancellationToken,
    ) -> DeviceStatus {
        if cancel.is_cancelled() || self.0.shutdown.is_cancelled() || access.is_expired() {
            return DeviceStatus::Cancelled;
        }
        let Ok(mut command) = gh_command(cli) else {
            return DeviceStatus::Failed;
        };
        let Ok(mut child) = command
            .args(["auth", "login", "--hostname", "github.com", "--web"])
            .stderr(Stdio::piped())
            .spawn()
        else {
            return DeviceStatus::Failed;
        };
        let mut process = ProcessTreeGuard::attach(&child);
        let Some(stderr) = child.stderr.take() else {
            return DeviceStatus::Failed;
        };
        let capture = async {
            let mut lines = BufReader::new(stderr.take(MAX_LOGIN_BYTES + 1)).lines();
            let mut challenge = Challenge::default();
            let mut size = 0;
            let deadline = tokio::time::Instant::now() + CHALLENGE_TIMEOUT;
            loop {
                let line = if challenge.delivered {
                    lines.next_line().await?
                } else {
                    tokio::time::timeout_at(deadline, lines.next_line()).await??
                };
                let Some(line) = line else { break };
                size += line.len() as u64 + 1;
                if size > MAX_LOGIN_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if let Some(code) = challenge.update(&line)? {
                    let mut job = self.0.job.lock().await;
                    if let Some(job) = job
                        .as_mut()
                        .filter(|job| job.id == id && !job.cancel.is_cancelled())
                    {
                        job.snapshot = LoginStatus {
                            status: DeviceStatus::Pending,
                            code: Some(code),
                        };
                    }
                }
            }
            Ok::<bool, io::Error>(challenge.delivered)
        };
        let status = tokio::select! {
            biased;
            () = cancel.cancelled() => DeviceStatus::Cancelled,
            () = self.0.shutdown.cancelled() => DeviceStatus::Cancelled,
            () = access.expires() => DeviceStatus::Cancelled,
            result = tokio::time::timeout(LOGIN_TIMEOUT, async { tokio::try_join!(child.wait(), capture) }) => {
                if matches!(result, Ok(Ok((exit, true))) if exit.success()) {
                    return DeviceStatus::Connected;
                }
                DeviceStatus::Failed
            }
        };
        process.kill_tree();
        let _ = child.kill().await;
        status
    }
}

#[derive(Default)]
struct Challenge {
    code: Option<String>,
    url_seen: bool,
    delivered: bool,
}

impl Challenge {
    fn update(&mut self, line: &str) -> io::Result<Option<String>> {
        let line = line.trim().strip_prefix("! ").unwrap_or(line.trim());
        let code = line
            .strip_prefix("First copy your one-time code: ")
            .or_else(|| {
                line.strip_prefix("One-time code (")?
                    .strip_suffix(") copied to clipboard")
            });
        if let Some(code) = code {
            let valid = code.len() == 9
                && code.bytes().enumerate().all(|(index, byte)| {
                    if index == 4 {
                        byte == b'-'
                    } else {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit()
                    }
                });
            if !valid || self.delivered || self.code.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.code = Some(code.to_owned());
        } else if let Some(url) =
            line.strip_prefix("Open this URL to continue in your web browser: ")
        {
            if url != DEVICE_URL || self.url_seen {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.url_seen = true;
        }
        if self.url_seen
            && let Some(code) = self.code.take()
        {
            self.delivered = true;
            return Ok(Some(code));
        }
        Ok(None)
    }
}

fn gh_command(cli: &std::path::Path) -> Result<Command, GhError> {
    let cli = cli.to_str().ok_or(GhError::Unavailable)?;
    let (program, launcher_args) =
        mh_acp::platform::resolve_command(cli, &[]).map_err(|_| GhError::Unavailable)?;
    let mut command = Command::new(program);
    command.args(launcher_args);
    prepare_isolated_command(&mut command);
    isolate_github_cli_environment(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

#[derive(Debug)]
enum GhError {
    SignedOut,
    Unavailable,
}

async fn run_gh(
    cli: &std::path::Path,
    args: &[&str],
    access: SessionAccess,
    shutdown: &CancellationToken,
) -> Result<Vec<u8>, GhError> {
    if access.is_expired() || shutdown.is_cancelled() {
        return Err(GhError::Unavailable);
    }
    let mut child = gh_command(cli)?
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| GhError::Unavailable)?;
    let mut process = ProcessTreeGuard::attach(&child);
    let stdout = child.stdout.take().ok_or(GhError::Unavailable)?;
    let stderr = child.stderr.take().ok_or(GhError::Unavailable)?;
    let result = tokio::select! {
        biased;
        () = access.expires() => None,
        () = shutdown.cancelled() => None,
        result = tokio::time::timeout(COMMAND_TIMEOUT, async {
            tokio::try_join!(child.wait(), bounded_read(stdout), bounded_read(stderr))
        }) => result.ok().and_then(Result::ok),
    };
    match result {
        Some((exit, stdout, _)) if exit.success() => Ok(stdout),
        Some((exit, _, stderr)) if gh_needs_login(exit.code(), &stderr) => Err(GhError::SignedOut),
        Some(_) => Err(GhError::Unavailable),
        None => {
            process.kill_tree();
            let _ = child.kill().await;
            Err(GhError::Unavailable)
        }
    }
}

fn gh_needs_login(exit_code: Option<i32>, stderr: &[u8]) -> bool {
    const SIGN_IN: &[u8] = b"To get started with GitHub CLI, please run:  gh auth login";
    exit_code == Some(4)
        || stderr.split(|byte| *byte == b'\n').any(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            line == SIGN_IN || line.ends_with(b" (HTTP 401)")
        })
}

async fn bounded_read(reader: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    reader
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut out)
        .await?;
    if out.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(out)
}

fn valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 100
        && !login.starts_with('-')
        && login
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

pub(crate) async fn open_scheduled_draft(
    state: &AppState,
    root: &std::path::Path,
    session: &mh_core::Session,
    run: &str,
) -> Result<String, String> {
    let cli = mh_acp::platform::find_cli_binary("gh")
        .ok_or("Install GitHub CLI before opening scheduled drafts.")?;
    let branch = session
        .integration_branch
        .as_deref()
        .ok_or("The scheduled session has no integration branch.")?;
    let base = session
        .base_branch
        .as_deref()
        .ok_or("The scheduled session has no base branch.")?;
    let destination = format!("meta-harness/job-{run}");
    let repository = mh_acp::worktree::push_scheduled_job_branch(root, branch, &destination, &cli)
        .await
        .map_err(|error| error.to_string())?;
    let url = run_gh(&cli, &["pr", "create", "--repo", &repository, "--draft", "--base", base,
        "--head", &destination, "--title", &session.title,
        "--body", "This draft contains changes from a scheduled Meta-Harness job. Review the session and the file changes before merging."],
        SessionAccess::scheduled_job(), &state.github.0.shutdown)
        .await.map_err(|_| "GitHub CLI could not create the scheduled draft. Check sign-in and repository access.")?;
    let url = std::str::from_utf8(&url)
        .map_err(|_| "GitHub returned an invalid draft pull request URL.")?
        .trim();
    let prefix = format!("https://github.com/{repository}/pull/");
    if !url.strip_prefix(&prefix).is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err("GitHub returned an unexpected draft pull request URL.".into());
    }
    Ok(url.to_owned())
}

pub(crate) fn github_clone_url(full_name: &str) -> Option<String> {
    let (owner, repo) = full_name.split_once('/')?;
    if !valid_login(owner)
        || repo.is_empty()
        || repo.len() > 100
        || matches!(repo, "." | "..")
        || !repo
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}.git"))
}

async fn status(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
) -> Json<GithubStatus> {
    let (status, login) = if let Some(cli) = state.github.executable().await {
        match active_login(&cli, access, &state.github.0.shutdown).await {
            Ok(login) => (AccountStatus::Connected, Some(login)),
            Err(GhError::SignedOut) => (AccountStatus::SignedOut, None),
            Err(GhError::Unavailable) => (AccountStatus::Unavailable, None),
        }
    } else {
        (AccountStatus::Missing, None)
    };
    Json(GithubStatus {
        status,
        login,
        agents: state.switch.agent_github_access().await,
    })
}

async fn active_login(
    cli: &std::path::Path,
    access: SessionAccess,
    shutdown: &CancellationToken,
) -> Result<String, GhError> {
    #[derive(Deserialize)]
    struct User {
        login: String,
    }
    let bytes = run_gh(
        cli,
        &["api", "--hostname", "github.com", "user", "--jq", "{login}"],
        access,
        shutdown,
    )
    .await?;
    let user = serde_json::from_slice::<User>(&bytes).map_err(|_| GhError::Unavailable)?;
    valid_login(&user.login)
        .then_some(user.login)
        .ok_or(GhError::Unavailable)
}

async fn set_agent_access(
    State(state): State<AppState>,
    Json(request): Json<AgentAccessRequest>,
) -> ApiResult<mh_switch::AgentGitHubAccessState> {
    state
        .switch
        .set_agent_github_access(request.enabled)
        .await
        .map(Json)
        .map_err(|_| {
            err_resp(
                StatusCode::CONFLICT,
                "Could not change GitHub access for agents.",
            )
        })
}

fn cli_required() -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::CONFLICT,
        "Install GitHub CLI on the machine running Meta-Harness.",
    )
}

fn current_change() -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::CONFLICT,
        "A GitHub connection change is already in progress.",
    )
}

async fn start_login(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    Json(_): Json<EmptyRequest>,
) -> ApiResult<LoginCreated> {
    let cli = state.github.executable().await.ok_or_else(cli_required)?;
    let change = state
        .github
        .0
        .change
        .clone()
        .try_lock_owned()
        .map_err(|_| current_change())?;
    let id = Uuid::new_v4();
    let ticket = generate_random_hex_token();
    let cancel = CancellationToken::new();
    let (done, finished) = watch::channel(false);
    *state.github.0.job.lock().await = Some(LoginJob {
        id,
        owner: access.binding().to_owned(),
        ticket_hash: digest(&SHA256, ticket.as_bytes()),
        cancel: cancel.clone(),
        finished,
        snapshot: LoginStatus {
            status: DeviceStatus::Starting,
            code: None,
        },
    });
    tokio::spawn(async move {
        state
            .github
            .run_login(cli, id, access, cancel, change)
            .await;
        done.send_replace(true);
    });
    Ok(Json(LoginCreated { id, ticket }))
}

fn owns_job(job: &LoginJob, id: Uuid, access: &SessionAccess, headers: &HeaderMap) -> bool {
    job.id == id
        && job.owner == access.binding()
        && !access.is_expired()
        && headers.get(LOGIN_TICKET).is_some_and(|ticket| {
            ticket.as_bytes().len() <= 128
                && bool::from(
                    job.ticket_hash
                        .as_ref()
                        .ct_eq(digest(&SHA256, ticket.as_bytes()).as_ref()),
                )
        })
}

fn login_not_found() -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::NOT_FOUND,
        "GitHub login is no longer available.",
    )
}

async fn login_status(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> ApiResult<LoginStatus> {
    state
        .github
        .0
        .job
        .lock()
        .await
        .as_ref()
        .filter(|job| owns_job(job, id, &access, &headers))
        .map(|job| Json(job.snapshot.clone()))
        .ok_or_else(login_not_found)
}

async fn cancel_login(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    let mut finished = {
        let mut active = state.github.0.job.lock().await;
        let job = active
            .as_mut()
            .filter(|job| owns_job(job, id, &access, &headers))
            .ok_or_else(login_not_found)?;
        if matches!(
            job.snapshot.status,
            DeviceStatus::Starting | DeviceStatus::Pending
        ) {
            job.snapshot.code = None;
            job.cancel.cancel();
        }
        job.finished.clone()
    };
    finished.wait_for(|done| *done).await.map_err(|_| {
        err_resp(
            StatusCode::CONFLICT,
            "Could not confirm GitHub login stopped. Refresh the account status.",
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn setup_git(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    Json(_): Json<EmptyRequest>,
) -> ApiResult<Value> {
    let cli = state.github.executable().await.ok_or_else(cli_required)?;
    let change = state
        .github
        .0
        .change
        .clone()
        .try_lock_owned()
        .map_err(|_| current_change())?;
    let outcome = tokio::spawn(async move {
        let _change = change;
        run_gh(
            &cli,
            &["auth", "setup-git", "--hostname", "github.com"],
            access,
            &state.github.0.shutdown,
        )
        .await
    })
    .await;
    if !matches!(outcome, Ok(Ok(_))) {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Could not configure GitHub HTTPS credentials. Check Git and your GitHub CLI connection.",
        ));
    }
    Ok(Json(json!({"ok": true})))
}

async fn repositories(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    Query(query): Query<RepoQuery>,
) -> ApiResult<RepositoryPage> {
    let page = query.page.unwrap_or(1);
    if !(1..=MAX_PAGE).contains(&page) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Invalid GitHub repository page.",
        ));
    }
    let cli = state.github.executable().await.ok_or_else(cli_required)?;
    let endpoint = format!(
        "user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&direction=asc&per_page={PAGE_SIZE}&page={page}"
    );
    let bytes = run_gh(
        &cli,
        &[
            "api",
            "--hostname",
            "github.com",
            &endpoint,
            "--jq",
            "[.[] | {full_name, private}]",
        ],
        access,
        &state.github.0.shutdown,
    )
    .await
    .map_err(|error| match error {
        GhError::SignedOut => err_resp(
            StatusCode::CONFLICT,
            "Connect GitHub in Settings to list repositories.",
        ),
        GhError::Unavailable => err_resp(
            StatusCode::BAD_GATEWAY,
            "Could not list repositories from GitHub.",
        ),
    })?;
    let mut repositories = serde_json::from_slice::<Vec<Repository>>(&bytes).map_err(|_| {
        err_resp(
            StatusCode::BAD_GATEWAY,
            "GitHub returned an invalid repository list.",
        )
    })?;
    let next_page = (repositories.len() >= PAGE_SIZE && page < MAX_PAGE).then_some(page + 1);
    repositories.truncate(PAGE_SIZE);
    repositories.retain(|repo| github_clone_url(&repo.full_name).is_some());
    Ok(Json(RepositoryPage {
        repositories,
        next_page,
    }))
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use mh_core::{AppConfig, AppPaths};

    use super::*;

    #[test]
    fn github_signed_out_is_distinct_from_connection_failures() {
        assert!(gh_needs_login(Some(4), b""));
        assert!(gh_needs_login(
            Some(1),
            b"To get started with GitHub CLI, please run:  gh auth login\r\n"
        ));
        assert!(gh_needs_login(Some(1), b"gh: Bad credentials (HTTP 401)\n"));
        assert!(!gh_needs_login(Some(1), b"gh: network timeout\n"));
        assert!(!gh_needs_login(
            Some(1),
            b"gh: API rate limit exceeded (HTTP 403)\n"
        ));
    }

    #[test]
    fn device_code_requires_the_exact_github_url() {
        let code_line = "! First copy your one-time code: ABCD-1234";
        for url in [
            "http://github.com/login/device",
            "https://evil.example/login/device",
            "https://github.com/login/device?credential=arbitrary",
            "https://github.com/login/oauth/authorize",
        ] {
            let mut challenge = Challenge::default();
            assert_eq!(challenge.update(code_line).unwrap(), None);
            assert!(
                challenge
                    .update(&format!(
                        "Open this URL to continue in your web browser: {url}"
                    ))
                    .is_err()
            );
            assert!(!challenge.delivered);
        }
        let mut challenge = Challenge::default();
        assert_eq!(challenge.update("irrelevant-auth-output").unwrap(), None);
        assert_eq!(challenge.update(code_line).unwrap(), None);
        assert_eq!(
            challenge
                .update(&format!(
                    "Open this URL to continue in your web browser: {DEVICE_URL}"
                ))
                .unwrap(),
            Some("ABCD-1234".into())
        );
        assert!(challenge.update(code_line).is_err());
        assert!(
            Challenge::default()
                .update("! First copy your one-time code: secret-token-fixture")
                .is_err()
        );
    }

    #[test]
    fn accepts_the_official_clipboard_device_code_without_relaxing_validation() {
        let mut challenge = Challenge::default();
        assert_eq!(
            challenge
                .update("! One-time code (ABCD-1234) copied to clipboard")
                .unwrap(),
            None
        );
        assert_eq!(
            challenge
                .update(
                    "Open this URL to continue in your web browser: https://github.com/login/device"
                )
                .unwrap(),
            Some("ABCD-1234".into())
        );
        assert!(
            Challenge::default()
                .update("! One-time code (ABCD-1234-extra) copied to clipboard")
                .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn github_command_uses_the_platform_powershell_launcher() {
        let temp = tempfile::tempdir().unwrap();
        let shim = temp.path().join("gh.ps1");
        std::fs::write(&shim, "Write-Output fixture").unwrap();
        let command = gh_command(&shim).unwrap();
        assert!(
            command
                .as_std()
                .get_program()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("powershell.exe")
        );
        let args = command.as_std().get_args().collect::<Vec<_>>();
        assert_eq!(args[3], "-File");
        assert_eq!(args[4], dunce::simplified(&shim).as_os_str());
    }

    #[cfg(unix)]
    fn mock_cli(path: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let cli = path.join("gh");
        std::fs::write(&cli, r#"#!/bin/sh
test -z "$GH_TOKEN" && test -z "$GITHUB_TOKEN" && test -z "$GH_DEBUG" || exit 9
case "$1 $2" in
    'auth login')
        test "$*" = 'auth login --hostname github.com --web' || exit 9
        printf '%s\n' 'arbitrary-login-output' \
            '! First copy your one-time code: ABCD-1234' \
            'Open this URL to continue in your web browser: https://github.com/login/device' >&2
        test ! -f "$(dirname "$0")/login-ok" || exit 0
        exec sleep 60 ;;
    'auth setup-git')
        test "$*" = 'auth setup-git --hostname github.com' ;;
    'api --hostname')
        test "$3" = github.com && test "$5" = --jq || exit 9
        case "$4" in
            user) test "$6" = '{login}' && printf '%s\n' '{"login":"fixture-owner"}' ;;
            'user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&direction=asc&per_page=30&page=1')
                printf '[{"full_name":"fixture-org/private-repo","private":true}'
                i=1
                while [ "$i" -lt 30 ]; do
                    printf ',{"full_name":"collaborator/repo-%s","private":false}' "$i"
                    i=$((i+1))
                done
                printf ']\n' ;;
            'user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&direction=asc&per_page=30&page=2')
                printf '%s\n' '[{"full_name":"fixture-owner/other","private":false,"unknown":"arbitrary-response-output"},{"full_name":"https://evil.example","private":false}]' ;;
            *) exit 9 ;;
        esac ;;
    *) exit 9 ;;
esac
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        cli
    }

    #[cfg(windows)]
    fn mock_cli(path: &Path) -> PathBuf {
        let cli = path.join("gh.cmd");
        let fixture = r#"@echo off
setlocal DisableDelayedExpansion
if defined GH_TOKEN exit /b 9
if defined GITHUB_TOKEN exit /b 9
if defined GH_DEBUG exit /b 9
if "%~1 %~2" == "auth login" goto login
if "%~1 %~2" == "auth setup-git" goto setup
if "%~1 %~2 %~3" == "api --hostname github.com" goto api
exit /b 9
:login
if not "%~3 %~4 %~5" == "--hostname github.com --web" exit /b 9
echo arbitrary-login-output >&2
echo ! First copy your one-time code: ABCD-1234 >&2
echo Open this URL to continue in your web browser: https://github.com/login/device >&2
if exist "%~dp0login-ok" exit /b 0
ping -n 61 127.0.0.1 > nul
exit /b 0
:setup
if not "%~3 %~4" == "--hostname github.com" exit /b 9
exit /b 0
:api
if "%~4" == "user" goto user
if "%~4" == "user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&direction=asc&per_page=30&page=1" goto first
if "%~4" == "user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&direction=asc&per_page=30&page=2" goto second
exit /b 9
:user
echo {"login":"fixture-owner"}
exit /b 0
:first
echo FIRST_PAGE_FIXTURE
exit /b 0
:second
echo [{"full_name":"fixture-owner/other","private":false,"unknown":"arbitrary-response-output"},{"full_name":"https://evil.example","private":false}]
exit /b 0
"#;
        let mut page = vec![json!({"full_name":"fixture-org/private-repo","private":true})];
        page.extend(
            (1..30).map(|i| json!({"full_name":format!("collaborator/repo-{i}"),"private":false})),
        );
        std::fs::write(
            &cli,
            fixture
                .replace("FIRST_PAGE_FIXTURE", &json!(page).to_string())
                .replace('\n', "\r\n"),
        )
        .unwrap();
        cli
    }

    #[tokio::test]
    async fn github_owner_routes_bound_jobs_and_repository_pages() {
        let temp = tempfile::tempdir().unwrap();
        let github = GithubIntegration(Arc::new(Inner {
            cli_override: Some(mock_cli(temp.path())),
            ..Inner::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let pair = "synthetic-pairing-token-fixture";
        let mut auth =
            crate::auth::AuthConfig::for_listener(address, true, Some(pair.into())).unwrap();
        auth.workspace_root = Some(temp.path().to_owned());
        let state = AppState {
            switch: mh_switch::SwitchEngine::new_with_paths(
                AppConfig::default(),
                mh_store::Store::open_in_memory().unwrap(),
                mh_acp::AcpSupervisor::new(5),
                Arc::new(mh_acp::QuotaTracker::new()),
                PathBuf::new(),
                String::new(),
                String::new(),
                AppPaths {
                    config_dir: temp.path().join("config"),
                    data_dir: temp.path().join("data"),
                    workspaces_dir: temp.path().join("workspaces"),
                },
            ),
            auth,
            github: github.clone(),
            harness_jobs: Default::default(),
            terminals: Default::default(),
        };
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::build_router(state))
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let root = format!("http://{address}");
        let settings = format!("{root}/api/settings/github");
        let response = client.get(&settings).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[axum::http::header::CACHE_CONTROL],
            "private, no-store"
        );
        let pair_browser = || async {
            let response = client
                .post(format!("{root}/api/auth/session"))
                .json(&json!({"token":pair}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.headers()[axum::http::header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        };
        let owner = pair_browser().await;
        let other = pair_browser().await;
        let cookie = axum::http::header::COOKIE;
        let active: Value = client
            .get(&settings)
            .header(&cookie, &owner)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(active["status"], "connected");
        assert_eq!(active["login"], "fixture-owner");
        assert!(active["agents"]["available"].is_boolean());

        let created: Value = client
            .post(format!("{settings}/login"))
            .header(&cookie, &owner)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let login = format!("{settings}/login/{}", created["id"].as_str().unwrap());
        let ticket = created["ticket"].as_str().unwrap();
        assert_eq!(
            client
                .get(&login)
                .header(&cookie, &owner)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            client
                .get(&login)
                .header(&cookie, &other)
                .header(LOGIN_TICKET, ticket)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            client
                .post(format!("{settings}/setup-git"))
                .header(&cookie, &other)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let poll = || {
            client
                .get(&login)
                .header(&cookie, &owner)
                .header(LOGIN_TICKET, ticket)
        };
        let challenge = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let status: Value = poll()
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if status["status"] != "starting" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(challenge, json!({"status":"pending","code":"ABCD-1234"}));
        assert_eq!(
            client
                .delete(&login)
                .header(&cookie, &owner)
                .header(LOGIN_TICKET, ticket)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let after_cancel: Value = poll().send().await.unwrap().json().await.unwrap();
        assert_eq!(after_cancel, json!({"status":"connected","code":null}));
        let unlocked = tokio::time::timeout(Duration::from_secs(5), github.0.change.lock())
            .await
            .unwrap();
        drop(unlocked);
        let setup: Value = client
            .post(format!("{settings}/setup-git"))
            .header(&cookie, &owner)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(setup, json!({"ok":true}));

        std::fs::write(temp.path().join("login-ok"), b"").unwrap();
        let created: Value = client
            .post(format!("{settings}/login"))
            .header(&cookie, &owner)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let login = format!("{settings}/login/{}", created["id"].as_str().unwrap());
        let ticket = created["ticket"].as_str().unwrap();
        let connected = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let status: Value = client
                    .get(&login)
                    .header(&cookie, &owner)
                    .header(LOGIN_TICKET, ticket)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if status["status"] != "starting" && status["status"] != "pending" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(connected, json!({"status":"connected","code":null}));

        let list = format!("{root}/api/github/repositories");
        let first: Value = client
            .get(&list)
            .header(&cookie, &owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(first["repositories"].as_array().unwrap().len(), 30);
        assert_eq!(first["repositories"][0]["private"], true);
        assert_eq!(first["next_page"], 2);
        let second: Value = client
            .get(format!("{list}?page=2"))
            .header(&cookie, &owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            second,
            json!({"repositories":[{"full_name":"fixture-owner/other","private":false}], "next_page":null})
        );
        assert_eq!(
            client
                .get(format!("{list}?page=0"))
                .header(&cookie, owner)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        github.shutdown().await;
        server.abort();
    }
}
