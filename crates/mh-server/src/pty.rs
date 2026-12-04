use std::collections::{HashMap, VecDeque};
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
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use mh_acp::member_worktree_path;
use mh_core::IsolationMode;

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
    pub resumable: bool,
    pub terminal: Option<Uuid>,
    #[serde(default)]
    pub after: u64,
}

const DETACH_GRACE: Duration = Duration::from_secs(120);
const KEEPALIVE: Duration = Duration::from_secs(15);
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(8);
const REPLAY_BYTES: usize = 512 * 1024;

pub(crate) struct PtySessions {
    slots: Arc<Semaphore>,
    terminals: Mutex<HashMap<Uuid, PtySession>>,
}

#[derive(Clone)]
struct PtySession {
    session_id: String,
    auth_binding: String,
    attach: mpsc::Sender<Attachment>,
    stop: CancellationToken,
}

struct Attachment {
    socket: WebSocket,
    size: PtySize,
    after: u64,
}

struct ShellRegistration {
    registry: Arc<PtySessions>,
    terminal: Uuid,
}

impl Drop for ShellRegistration {
    fn drop(&mut self) {
        if let Ok(mut terminals) = self.registry.terminals.lock() {
            terminals.remove(&self.terminal);
        }
    }
}

impl PtySessions {
    pub(crate) fn new() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(32)),
            terminals: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn has_session_pty(&self, session_id: &str) -> bool {
        self.terminals.lock().map_or(true, |terminals| {
            terminals
                .values()
                .any(|terminal| terminal.session_id == session_id)
        })
    }

    fn find(&self, terminal: Uuid, session_id: &str, access: &SessionAccess) -> Option<PtySession> {
        self.terminals
            .lock()
            .ok()?
            .get(&terminal)
            .filter(|entry| {
                entry.session_id == session_id && entry.auth_binding == access.binding()
            })
            .cloned()
    }
}

#[derive(Deserialize)]
pub(crate) struct CloseTerminalQuery {
    terminal: Uuid,
}

pub(crate) async fn close_terminal(
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CloseTerminalQuery>,
    Extension(access): Extension<SessionAccess>,
    Extension(registry): Extension<Arc<PtySessions>>,
) -> StatusCode {
    if let Some(shell) = registry.find(query.terminal, &session_id, &access) {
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
    Extension(registry): Extension<Arc<PtySessions>>,
) -> Response {
    let size = terminal_size(q.cols.unwrap_or(80), q.rows.unwrap_or(24));
    let ws = ws.max_message_size(1024 * 1024).max_frame_size(1024 * 1024);
    if let Some(terminal) = q.terminal {
        let active = state
            .switch
            .store
            .get_session(&session_id)
            .is_ok_and(|session| session.archived_at.is_none());
        let shell = active
            .then(|| registry.find(terminal, &session_id, &access))
            .flatten();
        return ws.on_upgrade(move |mut socket| async move {
            if let Some(shell) = shell {
                let permit = tokio::select! {
                    () = access.expires() => { close_expired_socket(&mut socket).await; return; }
                    permit = shell.attach.reserve() => permit,
                };
                if let Ok(permit) = permit {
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

    let Ok(slot) = Arc::clone(&registry.slots).try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "Close an existing terminal before opening another.",
        )
            .into_response();
    };
    let cwd = match resolve_pty_cwd(&state, &session_id, q.target.as_deref()).await {
        Ok(cwd) => cwd,
        Err(error) => return error.into_response(),
    };
    let container = state.auth.workspace_root.is_some();
    #[cfg(target_os = "linux")]
    let executable = state.switch.self_exe.clone();
    ws.on_upgrade(move |socket| async move {
        handle_pty_socket(
            Attachment {
                socket,
                size,
                after: 0,
            },
            PtyLaunch {
                cwd,
                container,
                resumable: q.resumable.then_some((registry, session_id)),
                _slot: slot,
                #[cfg(target_os = "linux")]
                executable,
            },
            access,
        )
        .await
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
    session_id: &str,
    target: Option<&str>,
) -> Result<PathBuf, (StatusCode, String)> {
    let runtime = state.switch.runtime(session_id).await;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let sess = state
        .switch
        .store
        .get_session(session_id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let repo_root = state
        .switch
        .resolve_session_repo_root(&sess)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let session_root = crate::routes::active_session_workspace(state, &sess).await?;

    if let Some(handle) = target
        .map(str::trim)
        .filter(|h| !h.is_empty() && *h != "integration")
    {
        let member = state
            .switch
            .store
            .get_member(session_id, handle)
            .map_err(|_| {
                (
                    StatusCode::NOT_FOUND,
                    format!("Unknown terminal target @{handle}"),
                )
            })?;
        if let IsolationMode::WorktreePerMember = sess.isolation_mode {
            let path = member_worktree_path(&repo_root, session_id, &member.handle);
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
                Arc::clone(locks.entry(member.handle.clone()).or_default())
            };
            let _idle = member_lock.try_lock().map_err(|_| {
                (
                    StatusCode::CONFLICT,
                    "The member is setting up its worktree. Try again in a moment.".into(),
                )
            })?;
            return state
                .switch
                .ensure_executor_checkout(&sess, &repo_root, branch, &member.handle)
                .await
                .map(|worktree| worktree.path)
                .map_err(|e| (StatusCode::CONFLICT, e.to_string()));
        }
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
    container: bool,
    resumable: Option<(Arc<PtySessions>, String)>,
    _slot: OwnedSemaphorePermit,
    #[cfg(target_os = "linux")]
    executable: PathBuf,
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
        container,
        resumable,
        _slot,
        #[cfg(target_os = "linux")]
        executable,
    } = launch;
    let pty_system = native_pty_system();
    let Ok(pair) = pty_system.openpty(initial.size) else {
        send_json(
            &mut initial.socket,
            json!({ "type": "error", "message": "Could not allocate a terminal." }),
        )
        .await;
        return;
    };

    let remote_command = if let Some(remote) = mh_acp::ssh_worktrees::lookup(&cwd) {
        let prepared = tokio::select! {
            () = access.clone().expires() => { close_expired_socket(&mut initial.socket).await; return; }
            result = tokio::time::timeout(Duration::from_secs(15), remote.prepare_interactive(std::path::Path::new(""), "exec sh +m -i")) => result,
        };
        match prepared {
            Ok(Ok(command)) => Some(command),
            result => {
                let message = match result {
                    Ok(Err(error)) => error.to_string(),
                    _ => "The SSH worktree is busy. Try opening the shell again.".into(),
                };
                send_json(
                    &mut initial.socket,
                    json!({ "type": "error", "message": message }),
                )
                .await;
                return;
            }
        }
    } else {
        None
    };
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
    let Ok(mut child) = pair.slave.spawn_command(cmd) else {
        send_json(
            &mut initial.socket,
            json!({ "type": "error", "message": "Could not start the shell process." }),
        )
        .await;
        return;
    };
    #[cfg(windows)]
    let mut process_tree = mh_acp::ProcessTreeGuard::attach_windows(child.as_raw_handle());
    #[cfg(unix)]
    // portable-pty creates a new session, so the shell starts in its own process group.
    let mut process_tree = mh_acp::ProcessTreeGuard::attach_process_group(child.process_id());
    drop(pair.slave);

    let Ok(mut reader) = pair.master.try_clone_reader() else {
        let _ = child.kill();
        return;
    };
    let Ok(mut writer) = pair.master.take_writer() else {
        let _ = child.kill();
        return;
    };
    let master = Arc::new(Mutex::new(pair.master));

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
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let emitted = decode_utf8_stream_chunk(&mut pending);
                    if !emitted.is_empty() && out_tx.blocking_send(emitted).is_err() {
                        break;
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

    let stop = CancellationToken::new();
    let (attach, mut attachments) = mpsc::channel(1);
    let registration = resumable.and_then(|(registry, session_id)| {
        let terminal = Uuid::new_v4();
        registry.terminals.lock().ok()?.insert(
            terminal,
            PtySession {
                session_id,
                auth_binding: access.binding().into(),
                attach,
                stop: stop.clone(),
            },
        );
        Some(ShellRegistration { registry, terminal })
    });
    let terminal = registration.as_ref().map(|entry| entry.terminal);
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
                                    "type": "cwd", "path": dunce::simplified(&cwd).to_string_lossy()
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
                                        if let Ok(m) = master.lock() {
                                            let _ = m.resize(terminal_size(cols, rows));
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
        () = access.expires() => true,
        () = stop.cancelled() => false,
        () = pump => false,
    };

    drop(registration);
    drop(attachments);
    if expired && let Some(ws) = socket.as_mut() {
        close_expired_socket(ws).await;
    }
    // Release the browser connection before waiting on the platform PTY teardown.
    drop(socket);
    drop(in_tx);
    drop(out_rx);
    process_tree.kill_tree();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = child.kill();
        drop(master);
        let _ = child.wait();
    })
    .await;
    if let Some(remote) = remote_command
        && let Err(error) = remote.finish(true).await
    {
        tracing::debug!(%error, "Could not finish the SSH Web Shell");
    }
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
