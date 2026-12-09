use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    Extension,
    extract::{
        Path as AxumPath, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use mh_acp::{
    ProcessTreeGuard, member_worktree_path,
    ssh_worktrees::{InteractiveCleanup, RemoteCommand},
};
use mh_core::{IsolationMode, Session};
use mh_switch::router::SessionRuntime;

use crate::{
    AppState,
    auth::{SessionAccess, close_expired_socket},
};

#[derive(Debug, Deserialize)]
pub struct PtyQuery {
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub target: Option<String>,
    #[serde(default)]
    pub project_checkout: bool,
    #[serde(default)]
    pub resumable: bool,
    pub terminal: Option<Uuid>,
    #[serde(default)]
    pub after: u64,
}

const DETACH_GRACE: Duration = Duration::from_secs(120);
const KEEPALIVE: Duration = Duration::from_secs(15);
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(8);
const REPLAY_BYTES: usize = 512 * 1024;

pub struct PtySessions {
    slots: Arc<Semaphore>,
    registry: Mutex<TerminalRegistry>,
}

#[derive(Default)]
struct TerminalRegistry {
    terminals: HashMap<Uuid, PtySession>,
    closing: HashSet<TerminalScope>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TerminalScope {
    session: String,
    member: Option<String>,
}

impl TerminalScope {
    fn includes(&self, terminal: &TerminalScope) -> bool {
        self.session == terminal.session
            && self
                .member
                .as_ref()
                .is_none_or(|member| terminal.member.as_ref() == Some(member))
    }
}

enum TerminalCompletion {
    Running,
    Exited,
    Failed(CleanupFailure),
}

struct CleanupFailure {
    message: String,
    retry: Option<InteractiveCleanup>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PtyCloseError {
    #[error("The Web Shell registry is unavailable.")]
    RegistryUnavailable,
    #[error("The workspace is already closing.")]
    AlreadyClosing,
    #[error("The Web Shell is still stopping. Retry after it closes.")]
    TimedOut,
    #[error("Could not confirm Web Shell cleanup. {0}")]
    Unconfirmed(String),
}

#[derive(Clone)]
struct PtySession {
    scope: TerminalScope,
    child_live: bool,
    auth_binding: String,
    attach: Option<mpsc::Sender<Attachment>>,
    stop: CancellationToken,
    completion: watch::Sender<TerminalCompletion>,
}

struct Attachment {
    socket: WebSocket,
    size: PtySize,
    after: u64,
}

struct ShellRegistration {
    registry: Arc<PtySessions>,
    terminal: Uuid,
    completion: Option<watch::Sender<TerminalCompletion>>,
}

impl ShellRegistration {
    fn set_child_live(&self, live: bool) {
        if let Ok(mut registry) = self.registry.registry.lock()
            && let Some(terminal) = registry.terminals.get_mut(&self.terminal)
        {
            terminal.child_live = live;
        }
    }

    fn complete(mut self, result: Result<(), CleanupFailure>) {
        let status = match result {
            Ok(()) => match self.registry.registry.lock() {
                Ok(mut registry) => {
                    registry.terminals.remove(&self.terminal);
                    TerminalCompletion::Exited
                }
                Err(_) => TerminalCompletion::Failed(CleanupFailure {
                    message: "The terminal registry is unavailable.".into(),
                    retry: None,
                }),
            },
            Err(error) => TerminalCompletion::Failed(error),
        };
        if let Some(completion) = self.completion.take() {
            completion.send_replace(status);
        }
    }
}

impl Drop for ShellRegistration {
    fn drop(&mut self) {
        if let Some(completion) = self.completion.take() {
            completion.send_replace(TerminalCompletion::Failed(CleanupFailure {
                message: "The terminal owner ended before reporting cleanup. Stop any remaining Web Shell processes before restarting Meta-Harness.".into(),
                retry: None,
            }));
        }
    }
}

pub(crate) struct PtyCloseGuard {
    registry: Arc<PtySessions>,
    scope: TerminalScope,
}

impl Drop for PtyCloseGuard {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.registry.registry.lock() {
            registry.closing.remove(&self.scope);
        }
    }
}

impl Default for PtySessions {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(32)),
            registry: Mutex::default(),
        }
    }
}

impl PtySessions {
    pub(crate) fn active_count(&self) -> Option<usize> {
        self.registry.lock().ok().map(|registry| {
            registry
                .terminals
                .values()
                .filter(|terminal| terminal.child_live)
                .count()
        })
    }

    pub(crate) fn has_session_pty(&self, session_id: &str) -> bool {
        self.registry.try_lock().map_or(true, |registry| {
            registry
                .terminals
                .values()
                .any(|terminal| terminal.scope.session == session_id)
        })
    }

    fn find(&self, terminal: Uuid, session_id: &str, access: &SessionAccess) -> Option<PtySession> {
        let registry = self.registry.lock().ok()?;
        let terminal = registry.terminals.get(&terminal)?;
        (terminal.scope.session == session_id
            && terminal.auth_binding == access.binding()
            && terminal.attach.is_some()
            && !terminal.stop.is_cancelled()
            && !registry
                .closing
                .iter()
                .any(|scope| scope.includes(&terminal.scope)))
        .then(|| terminal.clone())
    }

    fn register(
        self: &Arc<Self>,
        scope: TerminalScope,
        auth_binding: &str,
        attach: Option<mpsc::Sender<Attachment>>,
        stop: CancellationToken,
    ) -> Result<ShellRegistration, (StatusCode, String)> {
        let mut registry = self.registry.lock().map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "The Web Shell registry is unavailable.".into(),
            )
        })?;
        if registry
            .closing
            .iter()
            .any(|closing| closing.includes(&scope))
        {
            return Err((StatusCode::CONFLICT, "The worktree is closing.".into()));
        }
        let terminal = Uuid::new_v4();
        let (completion, _) = watch::channel(TerminalCompletion::Running);
        registry.terminals.insert(
            terminal,
            PtySession {
                scope,
                child_live: false,
                auth_binding: auth_binding.into(),
                attach,
                stop,
                completion: completion.clone(),
            },
        );
        Ok(ShellRegistration {
            registry: Arc::clone(self),
            terminal,
            completion: Some(completion),
        })
    }

    fn retry_failed_shell(
        self: &Arc<Self>,
        terminal: Uuid,
        completion: &watch::Sender<TerminalCompletion>,
    ) -> bool {
        let mut retry = None;
        completion.send_if_modified(|status| {
            if let TerminalCompletion::Failed(failure) = status
                && let Some(pending) = failure.retry.take()
            {
                retry = Some(pending);
                *status = TerminalCompletion::Running;
                true
            } else {
                false
            }
        });
        if let Some(retry) = retry {
            let registration = ShellRegistration {
                registry: Arc::clone(self),
                terminal,
                completion: Some(completion.clone()),
            };
            tokio::spawn(async move {
                let result = retry.finish().await.map_err(|error| CleanupFailure {
                    message: error.to_string(),
                    retry: Some(retry),
                });
                registration.complete(result);
            });
            true
        } else {
            false
        }
    }

    pub(crate) async fn close_session(
        self: &Arc<Self>,
        session: &str,
        timeout: Duration,
    ) -> Result<PtyCloseGuard, PtyCloseError> {
        self.close(
            TerminalScope {
                session: session.to_owned(),
                member: None,
            },
            timeout,
        )
        .await
    }

    pub(crate) async fn close_member(
        self: &Arc<Self>,
        session: &str,
        member: &str,
        timeout: Duration,
    ) -> Result<PtyCloseGuard, PtyCloseError> {
        self.close(
            TerminalScope {
                session: session.to_owned(),
                member: Some(member.to_owned()),
            },
            timeout,
        )
        .await
    }

    // Callers hold the session lifecycle lock. No registry lock is held while
    // waiting for terminal owners to finish local and remote cleanup.
    async fn close(
        self: &Arc<Self>,
        scope: TerminalScope,
        timeout: Duration,
    ) -> Result<PtyCloseGuard, PtyCloseError> {
        let terminals: Vec<_> = {
            let mut registry = self
                .registry
                .lock()
                .map_err(|_| PtyCloseError::RegistryUnavailable)?;
            if !registry.closing.insert(scope.clone()) {
                return Err(PtyCloseError::AlreadyClosing);
            }
            registry
                .terminals
                .iter()
                .filter(|(_, entry)| scope.includes(&entry.scope))
                .map(|(id, entry)| (*id, entry.clone()))
                .collect()
        };
        let guard = PtyCloseGuard {
            registry: Arc::clone(self),
            scope,
        };
        let mut completions = Vec::with_capacity(terminals.len());
        for (id, terminal) in terminals {
            terminal.stop.cancel();
            let retried = self.retry_failed_shell(id, &terminal.completion);
            completions.push((id, terminal.completion, retried));
        }
        tokio::time::timeout(timeout, async {
            for (id, completion, mut retried) in completions {
                let mut status = completion.subscribe();
                loop {
                    let error = match &*status
                        .wait_for(|state| !matches!(state, TerminalCompletion::Running))
                        .await
                        .map_err(|_| {
                            PtyCloseError::Unconfirmed("the terminal owner disappeared".into())
                        })? {
                        TerminalCompletion::Failed(error) => error.message.clone(),
                        _ => break,
                    };
                    // A closing WebSocket can disappear just before its SSH cleanup reports failure.
                    if retried || !self.retry_failed_shell(id, &completion) {
                        return Err(PtyCloseError::Unconfirmed(error));
                    }
                    retried = true;
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| PtyCloseError::TimedOut)??;
        Ok(guard)
    }
}

#[derive(Deserialize)]
pub(crate) struct CloseTerminalQuery {
    terminal: Uuid,
}

pub(crate) async fn close_terminal(
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CloseTerminalQuery>,
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
) -> StatusCode {
    if let Some(shell) = state.terminals.find(query.terminal, &session_id, &access) {
        shell.stop.cancel();
    }
    StatusCode::NO_CONTENT
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientPtyMsg {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Terminate,
}

pub(crate) async fn session_pty_ws_handler(
    ws: WebSocketUpgrade,
    AxumPath(session_id): AxumPath<String>,
    Query(q): Query<PtyQuery>,
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
) -> Response {
    let size = terminal_size(q.cols.unwrap_or(80), q.rows.unwrap_or(24));
    let ws = ws.max_message_size(1024 * 1024).max_frame_size(1024 * 1024);
    if let Some(terminal) = q.terminal {
        return ws.on_upgrade(move |mut socket| async move {
            let shell = tokio::select! {
                biased;
                () = access.clone().expires() => { close_expired_socket(&mut socket).await; return; }
                shell = resumable_shell(&state, &session_id, terminal, &access) => shell,
            };
            if let Some(shell) = shell
                && let Some(attach) = shell.attach
            {
                let permit = tokio::select! {
                    biased;
                    () = access.expires() => { close_expired_socket(&mut socket).await; return; }
                    () = shell.stop.cancelled() => None,
                    permit = attach.reserve() => permit.ok(),
                };
                if let Some(permit) = permit {
                    permit.send(Attachment {
                        socket,
                        size,
                        after: q.after,
                    });
                    return;
                }
            }
            send_json(&mut socket, json!({ "type": "gone" })).await;
        });
    }

    let member = q
        .target
        .as_deref()
        .map(str::trim)
        .filter(|handle| !handle.is_empty() && *handle != "integration")
        .map(str::to_owned);
    let scope = TerminalScope {
        session: session_id,
        member,
    };
    if q.project_checkout && scope.member.is_some() {
        return (StatusCode::BAD_REQUEST, "Choose one terminal target.").into_response();
    }
    if let Err(error) = terminal_session(&state, &scope) {
        return error.into_response();
    }
    let Ok(slot) = Arc::clone(&state.terminals.slots).try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "Close an existing terminal before opening another.",
        )
            .into_response();
    };
    ws.on_upgrade(move |mut socket| async move {
        let launch = admit_shell(
            &state,
            scope,
            &access,
            q.project_checkout,
            q.resumable,
            slot,
        )
        .await;
        match launch {
            Ok(launch) => {
                handle_pty_socket(
                    Attachment {
                        socket,
                        size,
                        after: 0,
                    },
                    launch,
                    access,
                )
                .await
            }
            Err((StatusCode::UNAUTHORIZED, _)) => close_expired_socket(&mut socket).await,
            Err((_, message)) => {
                send_json(&mut socket, json!({ "type": "error", "message": message })).await;
            }
        }
    })
}

async fn resumable_shell(
    state: &AppState,
    session: &str,
    terminal: Uuid,
    access: &SessionAccess,
) -> Option<PtySession> {
    let runtime = state.switch.get_runtime(session).await?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let session = state.switch.store.get_session(session).ok()?;
    if session.archived_at.is_some() {
        return None;
    }
    state.terminals.find(terminal, &session.id, access)
}

fn terminal_session(
    state: &AppState,
    scope: &TerminalScope,
) -> Result<Session, (StatusCode, String)> {
    let session = state
        .switch
        .store
        .get_session(&scope.session)
        .map_err(|error| (StatusCode::NOT_FOUND, error.to_string()))?;
    if session.archived_at.is_some() {
        return Err((
            StatusCode::CONFLICT,
            "Restore the session before opening its workspace.".into(),
        ));
    }
    if let Some(handle) = &scope.member {
        state
            .switch
            .store
            .get_member(&scope.session, handle)
            .map_err(|_| {
                (
                    StatusCode::NOT_FOUND,
                    format!("Unknown terminal target @{handle}"),
                )
            })?;
    }
    Ok(session)
}

async fn admit_shell(
    state: &AppState,
    scope: TerminalScope,
    access: &SessionAccess,
    project_checkout: bool,
    resumable: bool,
    slot: OwnedSemaphorePermit,
) -> Result<PtyLaunch, (StatusCode, String)> {
    let runtime = state
        .switch
        .runtime(&scope.session)
        .await
        .map_err(|error| (StatusCode::NOT_FOUND, error.to_string()))?;
    let _lifecycle = tokio::select! {
        biased;
        () = access.clone().expires() => return Err((StatusCode::UNAUTHORIZED, "Web Shell access expired.".into())),
        lifecycle = runtime.lifecycle_lock.lock() => lifecycle,
    };
    let session = terminal_session(state, &scope)?;
    if session.side_chat_parent_id.is_some() {
        return Err((
            StatusCode::FORBIDDEN,
            "Side chats share a read-only workspace.".into(),
        ));
    }
    let cwd = if project_checkout {
        if session.project_id.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "This chat has no project checkout.".into(),
            ));
        }
        state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(|error| (StatusCode::NOT_FOUND, error.to_string()))?
    } else {
        resolve_pty_cwd(state, &session, &runtime, scope.member.as_deref()).await?
    };
    let project_ssh = if project_checkout {
        mh_acp::ssh_worktrees::prepare_project_shell(&cwd)
    } else {
        None
    };
    let (attach, attachments) = mpsc::channel(1);
    let stop = CancellationToken::new();
    let registration = state.terminals.register(
        scope,
        access.binding(),
        resumable.then_some(attach),
        stop.clone(),
    )?;
    Ok(PtyLaunch {
        cwd,
        project_ssh,
        container: state.auth.workspace_root.is_some(),
        stop,
        terminal: resumable.then_some(registration.terminal),
        registration,
        attachments,
        _slot: slot,
        #[cfg(target_os = "linux")]
        executable: state.switch.self_exe.clone(),
    })
}

fn terminal_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(6, 200),
        cols: cols.clamp(20, 400),
        pixel_width: 0,
        pixel_height: 0,
    }
}

async fn resolve_pty_cwd(
    state: &AppState,
    sess: &Session,
    runtime: &SessionRuntime,
    target: Option<&str>,
) -> Result<PathBuf, (StatusCode, String)> {
    let session_id = &sess.id;
    let repo_root = state
        .switch
        .resolve_session_repo_root(sess)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let session_root = crate::routes::active_session_workspace(state, sess).await?;

    if let Some(handle) = target
        && let IsolationMode::WorktreePerMember = sess.isolation_mode
    {
        let path = member_worktree_path(&repo_root, session_id, handle);
        state
            .switch
            .validate_managed_path(&path)
            .map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
        if path.join(".git").is_file() || mh_acp::ssh_worktrees::lookup(&path).is_some() {
            return Ok(path);
        }
        let branch = sess.integration_branch.as_deref().ok_or_else(|| {
            (
                StatusCode::CONFLICT,
                "The session integration worktree is unavailable".into(),
            )
        })?;
        let member_lock = {
            let mut locks = runtime.member_locks.lock().await;
            Arc::clone(locks.entry(handle.to_owned()).or_default())
        };
        let _idle = member_lock.try_lock().map_err(|_| {
            (
                StatusCode::CONFLICT,
                "The member is setting up its worktree. Try again in a moment.".into(),
            )
        })?;
        return state
            .switch
            .ensure_executor_checkout(sess, &repo_root, branch, handle)
            .await
            .map(|worktree| worktree.path)
            .map_err(|e| (StatusCode::CONFLICT, e.to_string()));
    }
    Ok(session_root)
}

fn build_utf8_shell_command(cwd: &std::path::Path, _container: bool) -> CommandBuilder {
    #[cfg(windows)]
    let (prog, args): (String, Vec<String>) = if let Ok(ps) =
        which::which("pwsh.exe").or_else(|_| which::which("powershell.exe"))
    {
        (
                ps.to_string_lossy().into_owned(),
                vec![
                    "-NoLogo".into(),
                    "-NoExit".into(),
                    "-Command".into(),
                    r#"[Console]::InputEncoding = [System.Text.Encoding]::UTF8;
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;
$OutputEncoding = [System.Text.Encoding]::UTF8;
chcp 65001 | Out-Null;
$global:MetaHarnessOriginalPrompt = $function:prompt;
function global:prompt {
    $label = & $global:MetaHarnessOriginalPrompt
    if ($PWD.Provider.Name -eq 'FileSystem') {
        [Console]::Write([string][char]27 + ']9;9;' + $PWD.ProviderPath + [char]7)
        if ($label -is [string] -and $PWD.ProviderPath -match '[\\/]\.meta-harness[\\/]worktrees[\\/][^\\/]+[\\/](?<tree>_integration|_exec_[^\\/]+)(?<tail>[\\/].*)?$') {
            $short = if ($Matches.tree -eq '_integration') { 'Integration' } else { '@' + $Matches.tree.Substring(6) }
            $label = $label.Replace($PWD.Path, $short + $Matches.tail)
        }
    }
    $label
}
Clear-Host"#
                        .into(),
                ],
            )
    } else {
        (
            "cmd.exe".into(),
            vec!["/K".into(), "chcp 65001 >nul".into()],
        )
    };

    #[cfg(not(windows))]
    let (prog, args): (String, Vec<String>) = (
        std::env::var_os("SHELL")
            .and_then(|shell| which::which(shell).ok())
            .map_or_else(
                || "/bin/sh".into(),
                |path| path.to_string_lossy().into_owned(),
            ),
        Vec::new(),
    );

    let mut cmd = CommandBuilder::new(&prog);
    for (key, value) in mh_core::outbound_proxy::environment() {
        cmd.env(key, value);
    }
    cmd.args(args);
    #[cfg(unix)]
    match std::path::Path::new(&prog)
        .file_name()
        .and_then(|name| name.to_str())
    {
        Some("bash") if _container => {
            cmd.args(["--rcfile", "/usr/local/share/meta-harness/web-shell.bash"]);
            cmd.env("MH_SHELL_ROOT", cwd);
        }
        Some("bash") => {
            let previous = std::env::var("PROMPT_COMMAND").unwrap_or_default();
            cmd.env(
                "PROMPT_COMMAND",
                format!("printf '\\033]9;9;%s\\007' \"$PWD\"\n{previous}"),
            );
        }
        Some("fish") => {
            cmd.args([
                "--init-command",
                "function __mh_report_cwd --on-event fish_prompt; printf '\\e]9;9;%s\\a' $PWD; end",
            ]);
        }
        _ => {}
    }
    cmd.cwd(dunce::simplified(cwd));
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if cmd.get_env("LANG").is_none() {
        cmd.env(
            "LANG",
            if cfg!(target_os = "linux") {
                "C.UTF-8"
            } else {
                "en_US.UTF-8"
            },
        );
    }
    cmd.env("PYTHONUTF8", "1");
    cmd.env("PYTHONIOENCODING", "utf-8");
    cmd
}

#[cfg(target_os = "linux")]
pub fn exec_pty_shell(parent_pid: u32, arguments: &[std::ffi::OsString]) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;

    let (program, args) = arguments.split_first().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing PTY shell")
    })?;
    // SAFETY: Set the parent-death signal on this process before it execs the shell.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: getppid takes no arguments. Checking after prctl closes the startup race.
    if unsafe { libc::getppid() } as u32 != parent_pid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "PTY parent exited",
        ));
    }
    Err(std::process::Command::new(program).args(args).exec())
}

struct PtyLaunch {
    cwd: PathBuf,
    project_ssh: Option<(String, RemoteCommand)>,
    container: bool,
    stop: CancellationToken,
    terminal: Option<Uuid>,
    registration: ShellRegistration,
    attachments: mpsc::Receiver<Attachment>,
    _slot: OwnedSemaphorePermit,
    #[cfg(target_os = "linux")]
    executable: PathBuf,
}

struct LocalShell {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    process_tree: ProcessTreeGuard,
}

async fn finish_shell(
    registration: ShellRegistration,
    local: Option<LocalShell>,
    remote: Option<RemoteCommand>,
) {
    let local = if let Some(LocalShell {
        mut child,
        master,
        mut process_tree,
    }) = local
    {
        tokio::task::spawn_blocking(move || {
            process_tree.kill_tree_blocking();
            let _ = child.kill();
            drop(master);
            child.wait().map(|_| ()).map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())
        .flatten()
    } else {
        Ok(())
    };
    if local.is_ok() {
        registration.set_child_live(false);
    }
    let remote = if let Some(remote) = remote {
        let retry = remote.interactive_cleanup();
        remote.finish(true).await.map_err(|error| CleanupFailure {
            message: format!("{error}. Retry to finish synchronizing the SSH Web Shell."),
            retry,
        })
    } else {
        Ok(())
    };
    let result = local
        .map_err(|error| CleanupFailure {
            message: format!(
                "{error}. Stop any remaining Web Shell processes before restarting Meta-Harness."
            ),
            retry: None,
        })
        .and(remote);
    if let Err(error) = &result {
        crate::diagnostics::record(crate::diagnostics::EventCode::WebShellCleanupFailed);
        tracing::warn!(error = %error.message, "Could not confirm Web Shell cleanup");
    }
    registration.complete(result);
}

async fn send_json(socket: &mut WebSocket, frame: serde_json::Value) -> bool {
    tokio::time::timeout(
        SOCKET_WRITE_TIMEOUT,
        socket.send(Message::Text(frame.to_string().into())),
    )
    .await
    .is_ok_and(|sent| sent.is_ok())
}

async fn handle_pty_socket(mut initial: Attachment, launch: PtyLaunch, access: SessionAccess) {
    let PtyLaunch {
        cwd,
        project_ssh,
        container,
        stop,
        terminal,
        registration,
        mut attachments,
        _slot,
        #[cfg(target_os = "linux")]
        executable,
    } = launch;
    let expired = access.is_expired();
    if stop.is_cancelled() || expired {
        if expired {
            close_expired_socket(&mut initial.socket).await;
        }
        drop(initial);
        registration.complete(Ok(()));
        return;
    }
    let pty_system = native_pty_system();
    let Ok(pair) = pty_system.openpty(initial.size) else {
        send_json(
            &mut initial.socket,
            json!({ "type": "error", "message": "Could not allocate a terminal." }),
        )
        .await;
        drop(initial);
        registration.complete(Ok(()));
        return;
    };

    let (initial_path, project_command) = project_ssh.unzip();
    let remote_command = if project_command.is_some() {
        project_command
    } else if let Some(remote) = mh_acp::ssh_worktrees::lookup(&cwd) {
        let prepared = remote.prepare_interactive(std::path::Path::new(""), "exec sh +m -i");
        tokio::pin!(prepared);
        let result = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            () = access.clone().expires() => {
                close_expired_socket(&mut initial.socket).await;
                None
            }
            result = &mut prepared => Some(result),
        };
        let Some(result) = result else {
            drop(initial);
            drop(pair);
            // The browser is gone. Finish any synchronization already in progress
            // before the registry lets a lifecycle operation remove the checkout.
            match prepared.await {
                Ok(command) => finish_shell(registration, None, Some(command)).await,
                Err(error) => registration.complete(Err(CleanupFailure {
                    message: format!("{error}. Retry to finish preparing the SSH Web Shell."),
                    retry: Some(remote.retry_interactive_preparation()),
                })),
            }
            return;
        };
        match result {
            Ok(command) => Some(command),
            Err(error) => {
                let message = format!("{error}. Retry to finish preparing the SSH Web Shell.");
                send_json(
                    &mut initial.socket,
                    json!({ "type": "error", "message": message }),
                )
                .await;
                drop(initial);
                drop(pair);
                registration.complete(Err(CleanupFailure {
                    message,
                    retry: Some(remote.retry_interactive_preparation()),
                }));
                return;
            }
        }
    } else {
        None
    };
    let expired = access.is_expired();
    if stop.is_cancelled() || expired {
        if expired {
            close_expired_socket(&mut initial.socket).await;
        }
        drop(initial);
        drop(pair);
        finish_shell(registration, None, remote_command).await;
        return;
    }
    let mut cmd = if let Some(remote) = &remote_command {
        let mut cmd = CommandBuilder::new(&remote.program);
        cmd.args(&remote.args);
        cmd.cwd(dunce::simplified(&cwd));
        cmd.env("TERM", "xterm-256color");
        cmd
    } else {
        build_utf8_shell_command(&cwd, container)
    };
    configure_shell_monitor(&mut cmd, &cwd, remote_command.is_some());
    #[cfg(target_os = "linux")]
    let cmd = {
        let mut cmd = cmd;
        let mut prefix = vec![executable.into_os_string(), "pty-child".into()];
        if container {
            prefix.push("--guard-signals".into());
        }
        prefix.extend([std::process::id().to_string().into(), "--".into()]);
        cmd.get_argv_mut().splice(0..0, prefix);
        cmd
    };
    let Ok(child) = pair.slave.spawn_command(cmd) else {
        send_json(
            &mut initial.socket,
            json!({ "type": "error", "message": "Could not start the shell process." }),
        )
        .await;
        drop(initial);
        drop(pair);
        finish_shell(registration, None, remote_command).await;
        return;
    };
    registration.set_child_live(true);
    #[cfg(windows)]
    let process_tree = ProcessTreeGuard::attach_windows(child.as_raw_handle());
    #[cfg(unix)]
    // portable-pty creates a new session, so the shell starts in its own process group.
    let process_tree = ProcessTreeGuard::attach_process_group(child.process_id());
    drop(pair.slave);

    let master = pair.master;
    let streams = master
        .take_writer()
        .and_then(|writer| master.try_clone_reader().map(|reader| (reader, writer)));
    let Ok((mut reader, mut writer)) = streams else {
        drop(initial);
        finish_shell(
            registration,
            Some(LocalShell {
                child,
                master,
                process_tree,
            }),
            remote_command,
        )
        .await;
        return;
    };
    let master = Mutex::new(master);

    let (out_tx, mut out_rx) = mpsc::channel::<String>(32);
    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(32);

    // UTF-8 streaming reader keeping incomplete trailing CJK/multi-byte bytes across read calls
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    if !pending.is_empty() {
                        let tail = String::from_utf8_lossy(&pending).into_owned();
                        let _ = out_tx.blocking_send(tail);
                    }
                    break;
                }
                Ok(_) if out_tx.is_closed() => {}
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let emitted = decode_utf8_stream_chunk(&mut pending);
                    if !emitted.is_empty() {
                        let _ = out_tx.blocking_send(emitted);
                    }
                }
                Err(_) => break,
            }
        }
    });

    std::thread::spawn(move || {
        while let Some(bytes) = in_rx.blocking_recv() {
            if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                break;
            }
        }
    });

    let initial_path =
        initial_path.unwrap_or_else(|| dunce::simplified(&cwd).to_string_lossy().into_owned());
    let mut socket = None;
    let pump = async {
        let mut attachment = Some(initial);
        let mut first = true;
        let mut pending_input = None;
        let mut shell_exited = false;
        let mut history = TerminalOutput::default();
        let grace = tokio::time::sleep(DETACH_GRACE);
        tokio::pin!(grace);
        let mut keepalive = tokio::time::interval_at(Instant::now() + KEEPALIVE, KEEPALIVE);
        keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            if let Some(mut attach) = attachment.take() {
                socket = None;
                if let Ok(master) = master.lock() {
                    let _ = master.resize(attach.size);
                }
                if terminal.is_none_or(|_| first)
                    || history.replay(&mut attach.socket, attach.after).await
                {
                    if shell_exited {
                        send_json(&mut attach.socket, json!({ "type": "exit" })).await;
                        break;
                    }
                    let ready = if let Some(terminal) = terminal {
                        send_json(
                            &mut attach.socket,
                            json!({ "type": "ready", "terminal": terminal, "os": std::env::consts::OS }),
                        )
                        .await
                    } else {
                        true
                    };
                    if ready
                        && (!first
                            || send_json(
                                &mut attach.socket,
                                json!({
                                    "type": "cwd", "path": initial_path
                                }),
                            )
                            .await)
                    {
                        socket = Some(attach.socket);
                        keepalive.reset();
                    }
                }
                first = false;
                grace.as_mut().reset(Instant::now() + DETACH_GRACE);
            }
            if socket.is_none() && terminal.is_none() {
                break;
            }
            tokio::select! {
                () = &mut grace, if socket.is_none() => break,
                Some(next) = attachments.recv() => {
                    attachment = Some(next);
                }
                permit = in_tx.reserve(), if pending_input.is_some() => {
                    let Ok(permit) = permit else { break; };
                    if let Some(bytes) = pending_input.take() {
                        permit.send(bytes);
                    }
                }
                maybe_out = out_rx.recv(), if !shell_exited => {
                    match maybe_out {
                        Some(text) => {
                            let seq = history.push(text);
                            if let Some(ws) = socket.as_mut()
                                && !send_json(ws, json!({ "type": "output", "seq": seq, "data": history.back() })).await
                            {
                                socket = None;
                                grace.as_mut().reset(Instant::now() + DETACH_GRACE);
                            }
                        }
                        None => {
                            if let Some(ws) = socket.as_mut() {
                                send_json(ws, json!({ "type": "exit" })).await;
                                break;
                            }
                            shell_exited = true;
                        }
                    }
                }
                _ = keepalive.tick(), if socket.is_some() => {
                    if let Some(ws) = socket.as_mut()
                        && !send_json(ws, json!({ "type": "heartbeat" })).await
                    {
                        socket = None;
                        grace.as_mut().reset(Instant::now() + DETACH_GRACE);
                    }
                }
                ws_msg = async { socket.as_mut()?.recv().await }, if socket.is_some() && pending_input.is_none() => {
                    match ws_msg {
                        Some(Ok(Message::Text(txt))) => {
                            if let Ok(parsed) = serde_json::from_str::<ClientPtyMsg>(&txt) {
                                match parsed {
                                    ClientPtyMsg::Input { data } => {
                                        pending_input = Some(data.into_bytes());
                                    }
                                    ClientPtyMsg::Resize { cols, rows } => {
                                        if let Ok(master) = master.lock() {
                                            let _ = master.resize(terminal_size(cols, rows));
                                        }
                                    }
                                    ClientPtyMsg::Terminate => break,
                                }
                            }
                        }
                        Some(Ok(Message::Binary(bin))) => {
                            pending_input = Some(bin.to_vec());
                        }
                        Some(Ok(Message::Close(_)) | Err(_)) | None => {
                            socket = None;
                            grace.as_mut().reset(Instant::now() + DETACH_GRACE);
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    let expired = tokio::select! {
        biased;
        () = access.expires() => true,
        () = stop.cancelled() => false,
        () = pump => false,
    };

    drop(attachments);
    if expired && let Some(ws) = socket.as_mut() {
        close_expired_socket(ws).await;
    }
    // Release the browser connection before waiting on the platform PTY teardown.
    drop(socket);
    drop(in_tx);
    drop(out_rx);
    let master = master
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    finish_shell(
        registration,
        Some(LocalShell {
            child,
            master,
            process_tree,
        }),
        remote_command,
    )
    .await;
}

fn configure_shell_monitor(cmd: &mut CommandBuilder, cwd: &std::path::Path, remote: bool) {
    cmd.env_remove("MH_VFS_MONITOR_TOKEN");
    if !remote && let Some((_, token)) = mh_acp::virtual_worktrees::monitor_hook(cwd) {
        cmd.env("MH_VFS_MONITOR_TOKEN", token);
    }
}

#[derive(Default)]
struct TerminalOutput {
    seq: u64,
    bytes: usize,
    frames: VecDeque<(u64, String)>,
}

impl TerminalOutput {
    fn push(&mut self, text: String) -> u64 {
        self.seq += 1;
        self.bytes += text.len();
        self.frames.push_back((self.seq, text));
        while self.bytes > REPLAY_BYTES && self.frames.len() > 1 {
            if let Some((_, oldest)) = self.frames.pop_front() {
                self.bytes -= oldest.len();
            }
        }
        self.seq
    }

    fn back(&self) -> &str {
        self.frames.back().map_or("", |(_, text)| text.as_str())
    }

    async fn replay(&self, socket: &mut WebSocket, after: u64) -> bool {
        if self
            .frames
            .front()
            .is_some_and(|(seq, _)| after.saturating_add(1) < *seq)
            && !send_json(socket, json!({ "type": "output_skipped" })).await
        {
            return false;
        }
        for (seq, data) in self.frames.iter().filter(|(seq, _)| *seq > after) {
            if !send_json(
                socket,
                json!({ "type": "output", "seq": seq, "data": data }),
            )
            .await
            {
                return false;
            }
        }
        true
    }
}

pub fn decode_utf8_stream_chunk(pending: &mut Vec<u8>) -> String {
    let mut consumed = 0usize;
    let mut emitted = String::new();
    loop {
        match std::str::from_utf8(&pending[consumed..]) {
            Ok(valid) => {
                emitted.push_str(valid);
                consumed = pending.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0
                    && let Ok(valid) = std::str::from_utf8(&pending[consumed..consumed + valid_len])
                {
                    emitted.push_str(valid);
                }
                consumed += valid_len;
                if let Some(bad_len) = err.error_len() {
                    emitted.push('\u{FFFD}');
                    consumed += bad_len;
                } else {
                    // Incomplete trailing UTF-8 sequence; preserve for next read
                    break;
                }
            }
        }
    }
    if consumed > 0 {
        pending.drain(..consumed);
    }
    emitted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registry_counts_spawned_children_and_retains_unconfirmed_cleanup() {
        let registry = Arc::new(PtySessions::default());
        let launch = registry
            .register(
                TerminalScope {
                    session: "fixture".into(),
                    member: None,
                },
                "owner",
                None,
                CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(registry.active_count(), Some(0));
        launch.set_child_live(true);
        assert_eq!(registry.active_count(), Some(1));
        launch.set_child_live(false);
        launch.complete(Err(CleanupFailure {
            message: "fixture sync is unconfirmed".into(),
            retry: None,
        }));
        assert_eq!(registry.active_count(), Some(0));
        assert!(registry.has_session_pty("fixture"));
        assert!(
            matches!(registry.close_session("fixture", Duration::from_secs(1)).await,
            Err(PtyCloseError::Unconfirmed(message)) if message.contains("fixture sync is unconfirmed"))
        );
    }

    #[tokio::test]
    async fn terminal_lifecycle_timeout_keeps_shell_until_its_owner_finishes() {
        let registry = Arc::new(PtySessions::default());
        let scope = TerminalScope {
            session: "session".into(),
            member: None,
        };
        let stopping = CancellationToken::new();
        let original = registry
            .register(scope.clone(), "bearer", None, stopping.clone())
            .unwrap();

        assert!(matches!(
            registry.close_session("session", Duration::ZERO).await,
            Err(PtyCloseError::TimedOut)
        ));
        assert!(stopping.is_cancelled());
        assert!(registry.has_session_pty("session"));
        let replacement = registry
            .register(scope.clone(), "bearer", None, CancellationToken::new())
            .unwrap();
        replacement.complete(Ok(()));
        original.complete(Ok(()));

        let closing = registry
            .close_session("session", Duration::ZERO)
            .await
            .unwrap();
        assert!(
            registry
                .register(scope.clone(), "bearer", None, CancellationToken::new())
                .is_err()
        );
        drop(closing);
        assert!(!registry.has_session_pty("session"));
        let shell = registry
            .register(scope, "bearer", None, CancellationToken::new())
            .unwrap();
        shell.complete(Err(CleanupFailure {
            message: "Shell process wait failed".into(),
            retry: None,
        }));
        assert!(matches!(
            registry.close_session("session", Duration::ZERO).await,
            Err(PtyCloseError::Unconfirmed(error)) if error == "Shell process wait failed"
        ));
        assert!(registry.has_session_pty("session"));
    }

    #[test]
    fn web_shell_does_not_inherit_an_unrelated_fsmonitor_capability() {
        let tmp = tempfile::tempdir().unwrap();
        for remote in [false, true] {
            let mut cmd = CommandBuilder::new("fixture");
            cmd.env("MH_VFS_MONITOR_TOKEN", "unrelated");
            configure_shell_monitor(&mut cmd, tmp.path(), remote);
            assert!(cmd.get_env("MH_VFS_MONITOR_TOKEN").is_none());
        }
    }

    fn strip_ansi_sequences(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                match chars.peek().copied() {
                    Some('[') => {
                        chars.next();
                        for next in chars.by_ref() {
                            if ('@'..='~').contains(&next) {
                                break;
                            }
                        }
                    }
                    Some(']') => {
                        chars.next();
                        while let Some(next) = chars.next() {
                            if next == '\x07' {
                                break;
                            }
                            if next == '\x1b' && chars.peek() == Some(&'\\') {
                                chars.next();
                                break;
                            }
                        }
                    }
                    Some(_) => {
                        chars.next();
                    }
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn utf8_stream_decoder_preserves_split_cjk_sequences() {
        let sample = "你好世界 — Meta-Harness 终端";
        let bytes = sample.as_bytes();
        let mut pending = Vec::new();
        let mut decoded = String::new();

        for chunk in bytes.chunks(2) {
            pending.extend_from_slice(chunk);
            decoded.push_str(&decode_utf8_stream_chunk(&mut pending));
        }

        assert!(pending.is_empty());
        assert_eq!(decoded, sample);
        assert!(!decoded.contains('\u{FFFD}'));
    }

    #[test]
    fn pty_round_trips_utf8_cjk_text() {
        let tmp = tempfile::tempdir().unwrap();
        let subdir = tmp.path().join("next directory");
        std::fs::create_dir(&subdir).unwrap();
        let expect_cwd_update = cfg!(windows)
            && (which::which("pwsh.exe").is_ok() || which::which("powershell.exe").is_ok());
        let expected = format!(
            "\u{1b}]9;9;{}",
            dunce::canonicalize(subdir).unwrap().display()
        );
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 30,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let cmd = build_utf8_shell_command(tmp.path(), false);
        let cmd_prog = format!("{cmd:?}");
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();

        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {
                        if !pending.is_empty() {
                            let _ = tx.send(String::from_utf8_lossy(&pending).into_owned());
                        }
                        break;
                    }
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        let text = decode_utf8_stream_chunk(&mut pending);
                        if !text.is_empty() && tx.send(text).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(format!("[READ_ERR:{e}]"));
                        break;
                    }
                }
            }
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let mut acc = String::new();
        let mut matched = false;
        let mut cmd_sent_at: Option<std::time::Instant> = None;
        let mut dsr_replies = 0usize;
        while std::time::Instant::now() < deadline {
            if acc.matches("\x1b[6n").count() > dsr_replies {
                dsr_replies = acc.matches("\x1b[6n").count();
                let _ = writer.write_all(b"\x1b[1;1R");
                let _ = writer.flush();
            }
            let plain_now = strip_ansi_sequences(&acc);
            if cmd_sent_at.is_none()
                && (plain_now.contains('>')
                    || plain_now.contains('$')
                    || plain_now.contains('#')
                    || std::time::Instant::now() + std::time::Duration::from_secs(9) < deadline)
            {
                cmd_sent_at = Some(std::time::Instant::now());
                let command = if expect_cwd_update {
                    "cd 'next directory'; echo 你好世界_PTY_OK\r"
                } else {
                    "echo 你好世界_PTY_OK\r"
                };
                let _ = writer.write_all(command.as_bytes());
                let _ = writer.flush();
            }
            match rx.recv_timeout(std::time::Duration::from_millis(150)) {
                Ok(chunk) => {
                    acc.push_str(&chunk);
                    let plain = strip_ansi_sequences(&acc);
                    if plain.contains("你好世界_PTY_OK")
                        && (!expect_cwd_update || acc.contains(&expected))
                    {
                        matched = true;
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        let early_status = child.try_wait();
        let _ = writer.write_all(b"exit\r\n");
        let _ = writer.flush();
        let _ = child.kill();
        let _ = child.wait();

        assert!(
            matched,
            "expected UTF-8 CJK text and an updated directory from PowerShell; cmd={cmd_prog} early_status={early_status:?} raw={acc:?} stripped={:?}",
            strip_ansi_sequences(&acc)
        );
    }
}
