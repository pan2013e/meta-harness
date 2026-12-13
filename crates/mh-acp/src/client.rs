use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::sync::{Mutex, RwLock, oneshot, watch};
use tracing::{debug, warn};

use mh_core::{
    ChatImage, DiscoveredConfigOption, PermissionPolicy, PermissionRule, TrajectoryEventKind,
};

use crate::background_work::{self, BackgroundWork};
use crate::broker::{BrokerCallbacks, MemberBrokerContext, WorkspaceBroker};
use crate::platform::resolve_command;
use crate::protocol::{
    ClientCapabilities, ClientInfo, ContentBlock, FsCapabilities, InitializeParams,
    InitializeResult, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, LoadSessionParams,
    McpServerSpec, NewSessionParams, NewSessionResult, PromptParams, PromptResult,
    RequestPermissionParams, SetConfigOptionParams, add_legacy_models, add_legacy_modes,
    extract_update_text, parse_config_options, parse_new_session_options,
};
use crate::trajectory::{TrajectoryUpdate, parse_tool_update, push_update};
use crate::worker_process::{self, WorkerProcess};
use crate::{AcpError, TurnActivity};

const MAX_ACP_FRAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_STDERR_LINE_BYTES: usize = 8 * 1024;

async fn read_line_chunk(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    line.clear();
    reader.take(limit as u64 + 1).read_until(b'\n', line).await
}

#[derive(Debug, Clone, Default)]
pub struct PromptTextOutput {
    pub final_text: String,
}

#[async_trait]
pub trait TurnStreamListener: Send + Sync {
    async fn on_text_delta(&self, turn_id: &str, delta: String, new_segment: bool);
    async fn on_thought_delta(&self, turn_id: &str, delta: String);
    async fn on_trajectory_event(&self, turn_id: &str, kind: TrajectoryEventKind, payload: Value);
    async fn on_config_options_updated(&self, options: Vec<DiscoveredConfigOption>);
    async fn on_background_wait(&self, _turn_id: &str) {}
}

#[derive(Clone, Copy)]
pub struct BackgroundWaitOptions {
    pub cap: Duration,
    pub quiet: Duration,
    pub(crate) claude_legacy_hints: bool,
}

impl BackgroundWaitOptions {
    pub fn new(cap: Duration, quiet: Duration) -> Self {
        Self {
            cap,
            quiet,
            claude_legacy_hints: false,
        }
    }
}

struct TurnStreamAccumulator {
    turn_id: String,
    listener: Arc<dyn TurnStreamListener>,
    text_buf: String,
    after_step_boundary: bool,
    thought_buf: String,
    trajectory_buf: Vec<TrajectoryUpdate>,
    current_segment: String,
    subagent_calls: HashSet<String>,
    codex_switch_calls: HashMap<String, String>,
    subagent_sessions: HashMap<String, String>,
    network_deadline: watch::Sender<Option<tokio::time::Instant>>,
    activity: Arc<TurnActivity>,
    background: Option<BackgroundWork>,
    claude_legacy_hints: bool,
}

fn background_activity(method: &str, frame: &Value) -> bool {
    if frame.get("id").is_some() {
        // The reader has already limited these to brokered turn requests.
        return true;
    }
    method == "session/update"
        && matches!(
            frame["params"]["update"]["sessionUpdate"]
                .as_str()
                .or_else(|| frame["params"]["update"]["kind"].as_str()),
            Some(
                "agent_message_chunk"
                    | "agent_thought_chunk"
                    | "message"
                    | "thought"
                    | "plan"
                    | "tool_call"
                    | "tool_call_update"
                    | "async_task_spawned"
                    | "async_task_progress"
                    | "async_task_state_update"
            )
        )
}

fn initialize_params(
    provider: Option<&str>,
    supports_questions: bool,
) -> Result<Value, serde_json::Error> {
    let params = InitializeParams {
        protocol_version: 1,
        client_info: ClientInfo {
            name: "meta-harness".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        client_capabilities: ClientCapabilities {
            fs: FsCapabilities {
                read_text_file: true,
                write_text_file: true,
            },
            terminal: true,
            elicitation: supports_questions.then(|| json!({"form": {}})),
        },
    };
    let mut value = serde_json::to_value(params)?;
    if matches!(provider, Some("claude_local" | "codex_local")) {
        // In Claude ACP 0.117.1 and Codex ACP 2.14.1 the AIR envelope also
        // selects AIR metadata and report shapes (tools, subagent capability,
        // and model/question metadata). Request only asyncTasks. Native child
        // sessions, diff patches and other negotiated features stay unrequested.
        value["clientCapabilities"]["_meta"] = json!({
            "jetbrains": {"air": {"version": 1, "capabilities": ["asyncTasks"]}}
        });
    }
    Ok(value)
}

fn codex_switch_call(update: &Value) -> Option<(&str, &str)> {
    let input = update.get("rawInput")?;
    let tool = input["tool"].as_str()?;
    let title_tool = update["title"]
        .as_str()?
        .strip_prefix("mcp.meta-harness-switch.")?;
    if update["kind"] != "execute"
        || input["server"] != "meta-harness-switch"
        || !input["arguments"].is_object()
        || title_tool != tool
    {
        return None;
    }
    Some((update["toolCallId"].as_str()?, tool))
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn initialize_advertises_only_async_tasks_to_claude_and_codex() {
        for (command, expected_air) in [
            ("claude-agent-acp", true),
            ("codex-acp", true),
            ("agy", false),
            ("gemini", false),
            ("mock-agent", false),
        ] {
            let provider = crate::approval::acp_provider("", command, &[]);
            let params = initialize_params(provider, true).unwrap();
            let capabilities = &params["clientCapabilities"];
            assert_eq!(capabilities["elicitation"], json!({"form": {}}));
            if expected_air {
                assert_eq!(
                    capabilities["_meta"],
                    json!({
                        "jetbrains": {"air": {"version": 1, "capabilities": ["asyncTasks"]}}
                    })
                );
            } else {
                assert!(capabilities.get("_meta").is_none(), "{command}");
            }
        }
    }

    #[test]
    fn correlates_structured_codex_switch_calls_without_matching_shell_requests() {
        let mut update = json!({
            "kind":"execute", "toolCallId":"exec-1", "title":"mcp.meta-harness-switch.peer_consult",
            "rawInput":{"server":"meta-harness-switch","tool":"peer_consult","arguments":{"target":"antigravity"}}
        });
        assert_eq!(codex_switch_call(&update), Some(("exec-1", "peer_consult")));
        update["rawInput"]["server"] = json!("different-server");
        assert_eq!(codex_switch_call(&update), None);
        update["rawInput"] = json!({"command":"git status"});
        assert_eq!(codex_switch_call(&update), None);
        update["rawInput"] =
            json!({"server":"meta-harness-switch","tool":"chat_send_message","arguments":{}});
        assert_eq!(codex_switch_call(&update), None);
    }
}

#[derive(Default)]
struct PendingRequests {
    closed: bool,
    calls: HashMap<i64, PendingRequest>,
}

struct PendingRequest {
    is_prompt: bool,
    waiter: oneshot::Sender<Result<JsonRpcResponse, AcpError>>,
    config_change: Option<(String, String, Option<String>)>,
}

impl PendingRequests {
    fn close(&mut self, cancelled: bool) {
        self.closed = true;
        for (_, waiter) in self.calls.drain() {
            let error = if cancelled {
                AcpError::Cancelled
            } else {
                AcpError::ProcessExited("ACP agent stdout closed".into())
            };
            let _ = waiter.waiter.send(Err(error));
        }
    }
}

pub struct AcpClient {
    adapter: String,
    is_agy: bool,
    is_codex: bool,
    provider: Option<&'static str>,
    process: Mutex<WorkerProcess>,
    stdin: Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    next_id: AtomicI64,
    pending: Arc<Mutex<PendingRequests>>,
    broker: Arc<WorkspaceBroker>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    active_stream: Arc<Mutex<Option<TurnStreamAccumulator>>>,
    stream_flush: Arc<Mutex<()>>,
    pub agent_capabilities: RwLock<InitializeResult>,
    pub acp_session_id: RwLock<Option<String>>,
    pub config_options: RwLock<Vec<DiscoveredConfigOption>>,
    session_defaults: RwLock<Vec<DiscoveredConfigOption>>,
    pub latest_usage: RwLock<Option<(u64, u64, Option<String>)>>,
    reader_task: tokio::task::JoinHandle<()>,
    coalescer_task: tokio::task::JoinHandle<()>,
}

impl AcpClient {
    pub(crate) async fn update_turn_context(
        &self,
        callbacks: Arc<dyn BrokerCallbacks>,
        rules: Vec<PermissionRule>,
        skill_read_roots: Vec<std::path::PathBuf>,
    ) {
        self.broker
            .update_turn_context(callbacks, rules, skill_read_roots)
            .await;
    }

    pub async fn spawn(
        command: &str,
        args: &[String],
        cwd: &Path,
        extra_env: &[(String, String)],
        broker_ctx: MemberBrokerContext,
        callbacks: Arc<dyn BrokerCallbacks>,
    ) -> Result<Arc<Self>, AcpError> {
        Self::spawn_in_scope(
            command,
            args,
            cwd,
            extra_env,
            broker_ctx,
            callbacks,
            #[cfg(target_os = "linux")]
            None,
        )
        .await
    }

    pub(crate) async fn spawn_in_scope(
        command: &str,
        args: &[String],
        cwd: &Path,
        extra_env: &[(String, String)],
        broker_ctx: MemberBrokerContext,
        callbacks: Arc<dyn BrokerCallbacks>,
        #[cfg(target_os = "linux")] scope: Option<&Arc<crate::worker_scope::WorkerScope>>,
    ) -> Result<Arc<Self>, AcpError> {
        let (prog, resolved_args) = resolve_command(command, args)?;
        let io = worker_process::spawn(
            prog.as_os_str(),
            resolved_args,
            cwd,
            extra_env.to_vec(),
            true,
            #[cfg(target_os = "linux")]
            scope.map(AsRef::as_ref),
            #[cfg(target_os = "linux")]
            broker_ctx.fs_isolation.as_ref(),
        )
        .await?;
        let worker_process::WorkerIo {
            process,
            stdin,
            stdout,
            stderr,
        } = io;
        let stdin = stdin.ok_or_else(|| AcpError::ProcessExited("missing child stdin".into()))?;
        #[cfg(target_os = "linux")]
        let scoped_lifetime = match &process {
            WorkerProcess::Scoped(child) => Some(Arc::clone(&child.lifetime)),
            WorkerProcess::Direct(_, _) => None,
        };

        let pending = Arc::new(Mutex::new(PendingRequests::default()));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(100)));
        let active_stream = Arc::new(Mutex::new(None::<TurnStreamAccumulator>));
        let stream_flush = Arc::new(Mutex::new(()));
        let broker = Arc::new(WorkspaceBroker::new_in_scope(
            broker_ctx,
            callbacks,
            #[cfg(target_os = "linux")]
            scope.map(Arc::downgrade),
        ));

        if let Some(err_stream) = stderr {
            let tail_clone = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream);
                let mut bytes = Vec::new();
                let mut discarding = false;
                while let Ok(read) =
                    read_line_chunk(&mut reader, &mut bytes, MAX_STDERR_LINE_BYTES).await
                    && read != 0
                {
                    let complete = bytes.ends_with(b"\n") || read <= MAX_STDERR_LINE_BYTES;
                    if !discarding {
                        bytes.truncate(MAX_STDERR_LINE_BYTES);
                        let mut line = String::from_utf8_lossy(&bytes)
                            .trim_end_matches(['\r', '\n'])
                            .to_owned();
                        if !complete {
                            line.push_str(" [truncated]");
                        }
                        let mut q = tail_clone.lock().await;
                        if q.len() >= 100 {
                            q.pop_front();
                        }
                        q.push_back(line);
                    }
                    discarding = !complete;
                }
            });
        }

        // 25ms stream coalescer flushing text/thought chunks smoothly
        let stream_for_flush = Arc::clone(&active_stream);
        let flush_guard = Arc::clone(&stream_flush);
        let coalescer_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(25));
            loop {
                interval.tick().await;
                let _flush = flush_guard.lock().await;
                let (turn_id, listener, text_delta, thought_delta, trajectory) = {
                    let mut guard = stream_for_flush.lock().await;
                    let Some(acc) = guard.as_mut() else {
                        continue;
                    };
                    if acc.text_buf.is_empty()
                        && acc.thought_buf.is_empty()
                        && acc.trajectory_buf.is_empty()
                    {
                        continue;
                    }
                    (
                        acc.turn_id.clone(),
                        Arc::clone(&acc.listener),
                        std::mem::take(&mut acc.text_buf),
                        std::mem::take(&mut acc.thought_buf),
                        std::mem::take(&mut acc.trajectory_buf),
                    )
                };
                if !thought_delta.is_empty() {
                    listener.on_thought_delta(&turn_id, thought_delta).await;
                }
                if !text_delta.is_empty() {
                    listener.on_text_delta(&turn_id, text_delta, false).await;
                }
                for (kind, payload) in trajectory {
                    listener.on_trajectory_event(&turn_id, kind, payload).await;
                }
            }
        });

        let provider = crate::approval::acp_provider("", command, args);
        let client = Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let weak_for_reader = weak.clone();
            let pending_for_reader = Arc::clone(&pending);
            let reader_task = tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                let exited = async {
                    #[cfg(target_os = "linux")]
                    if let Some(lifetime) = scoped_lifetime {
                        crate::worker_scope::worker_exited(&lifetime).await;
                        return;
                    }
                    std::future::pending::<()>().await;
                };
                tokio::pin!(exited);
                loop {
                    let next = tokio::select! {
                        // Drain any final ACP output already queued before observing the exit.
                        biased;
                        read = read_line_chunk(&mut reader, &mut line, MAX_ACP_FRAME_BYTES) => read,
                        _ = &mut exited => break,
                    };
                    let Ok(read) = next else {
                        break;
                    };
                    if read == 0 {
                        break;
                    }
                    if read > MAX_ACP_FRAME_BYTES {
                        warn!(
                            limit = MAX_ACP_FRAME_BYTES,
                            "ACP worker sent an oversized message"
                        );
                        break;
                    }
                    let Ok(line) = std::str::from_utf8(&line) else {
                        debug!(bytes = read, "Ignoring non-UTF-8 ACP output");
                        continue;
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                        debug!(bytes = read, "Ignoring non-JSON ACP output");
                        continue;
                    };
                    if let Some(method) = val["method"].as_str()
                        && (val.get("id").is_none()
                            || method.starts_with("fs/")
                            || method.starts_with("terminal/")
                            || matches!(
                                method,
                                "session/request_permission" | "elicitation/create"
                            ))
                        && let Some(this) = weak_for_reader.upgrade()
                        && let Some(stream) = this.active_stream.lock().await.as_ref()
                        && (!stream
                            .background
                            .as_ref()
                            .is_some_and(BackgroundWork::response_received)
                            || (method != "session/update" && background_activity(method, &val)))
                    {
                        stream.activity.record();
                    }
                    if val.get("method").is_some() && val.get("id").is_some() {
                        // Agent -> Client Request (`fs/*`, `terminal/*`, `session/request_permission`)
                        if let Some(this) = weak_for_reader.upgrade() {
                            tokio::spawn(async move {
                                this.handle_inbound_request(val).await;
                            });
                        }
                    } else if val.get("method").is_some() {
                        // Agent -> Client Notification (`session/update`)
                        if let Some(this) = weak_for_reader.upgrade() {
                            this.handle_inbound_notification(val).await;
                        }
                    } else if let Some(id_val) = val.get("id") {
                        // Response to a Client -> Agent request
                        if let Some(id_num) = id_val.as_i64()
                            && let Ok(resp) = serde_json::from_value::<JsonRpcResponse>(val)
                        {
                            let request = pending_for_reader.lock().await.calls.remove(&id_num);
                            if let Some(request) = request {
                                if let Some((config_id, value, previous)) = request.config_change
                                    && resp.error.is_none()
                                    && let Some(this) = weak_for_reader.upgrade()
                                {
                                    let mut options = this.config_options.write().await;
                                    if let Some(raw) = resp
                                        .result
                                        .as_ref()
                                        .and_then(|value| value["configOptions"].as_array())
                                    {
                                        *options = parse_config_options(raw);
                                    } else if let Some(option) =
                                        options.iter_mut().find(|option| option.id == config_id)
                                        && option.current_value == previous
                                    {
                                        option.current_value = Some(value);
                                    }
                                }
                                if request.is_prompt
                                    && resp.error.is_none()
                                    && let Some(this) = weak_for_reader.upgrade()
                                    && let Some(stream) = this.active_stream.lock().await.as_mut()
                                    && let Some(work) = &mut stream.background
                                    && work.mark_response()
                                {
                                    // The reader sees the response before any later frames.
                                    stream.after_step_boundary = true;
                                    stream.activity.record();
                                }
                                let _ = request.waiter.send(Ok(resp));
                            }
                        }
                    }
                }
                pending_for_reader.lock().await.close(false);
            });

            Self {
                adapter: provider.unwrap_or(command).to_owned(),
                is_agy: crate::profile::is_agy(command),
                is_codex: provider == Some("codex_local"),
                provider,
                process: Mutex::new(process),
                stdin: Mutex::new(stdin),
                next_id: AtomicI64::new(1),
                pending,
                broker,
                stderr_tail,
                active_stream,
                stream_flush,
                agent_capabilities: RwLock::new(InitializeResult::default()),
                acp_session_id: RwLock::new(None),
                config_options: RwLock::new(Vec::new()),
                session_defaults: RwLock::new(Vec::new()),
                latest_usage: RwLock::new(None),
                reader_task,
                coalescer_task,
            }
        });

        Ok(client)
    }

    pub async fn initialize(&self) -> Result<InitializeResult, AcpError> {
        let params = initialize_params(self.provider, self.broker.supports_questions().await)?;
        let raw = self.request("initialize", params).await?;
        let init = decode_initialize(&self.adapter, raw)?;
        *self.agent_capabilities.write().await = init.clone();
        Ok(init)
    }

    pub async fn new_session(
        &self,
        cwd: &Path,
        mcp_servers: Vec<McpServerSpec>,
    ) -> Result<NewSessionResult, AcpError> {
        let params = NewSessionParams {
            cwd: dunce::simplified(cwd).to_string_lossy().into_owned(),
            mcp_servers,
        };
        let raw = self
            .request("session/new", serde_json::to_value(params)?)
            .await?;
        let res: NewSessionResult = serde_json::from_value(raw)?;
        let opts = parse_new_session_options(&res);
        self.ensure_model_catalog(&opts)?;
        *self.acp_session_id.write().await = Some(res.session_id.clone());
        *self.session_defaults.write().await = opts.clone();
        *self.config_options.write().await = opts;
        Ok(res)
    }

    pub async fn load_session(
        &self,
        acp_session_id: &str,
        cwd: &Path,
        mcp_servers: Vec<McpServerSpec>,
    ) -> Result<(), AcpError> {
        let params = LoadSessionParams {
            session_id: acp_session_id.to_string(),
            cwd: dunce::simplified(cwd).to_string_lossy().into_owned(),
            mcp_servers,
        };
        let response = self
            .request("session/load", serde_json::to_value(params)?)
            .await?;
        let mut options = response
            .get("configOptions")
            .and_then(Value::as_array)
            .map(|options| parse_config_options(options))
            .unwrap_or_default();
        add_legacy_modes(&mut options, response.get("modes"));
        add_legacy_models(&mut options, response.get("models"));
        self.ensure_model_catalog(&options)?;
        *self.session_defaults.write().await = options.clone();
        *self.config_options.write().await = options;
        *self.acp_session_id.write().await = Some(acp_session_id.to_string());
        Ok(())
    }

    pub(crate) async fn fork_session(
        &self,
        source: &str,
        cwd: &Path,
        mcp_servers: Vec<McpServerSpec>,
    ) -> Result<String, AcpError> {
        let params = LoadSessionParams {
            session_id: source.to_owned(),
            cwd: dunce::simplified(cwd).to_string_lossy().into_owned(),
            mcp_servers,
        };
        let response = self
            .request("session/fork", serde_json::to_value(params)?)
            .await?;
        let result: NewSessionResult = serde_json::from_value(response)?;
        if result.session_id.is_empty() || result.session_id == source {
            return Err(AcpError::InvalidSessionFork);
        }
        let options = parse_new_session_options(&result);
        self.ensure_model_catalog(&options)?;
        *self.session_defaults.write().await = options.clone();
        *self.config_options.write().await = options;
        *self.acp_session_id.write().await = Some(result.session_id.clone());
        Ok(result.session_id)
    }

    fn ensure_model_catalog(&self, options: &[DiscoveredConfigOption]) -> Result<(), AcpError> {
        if self.is_agy
            && find_option_by_category_or_id(options, &["model"], &["model"])
                .is_none_or(|model| model.choices.is_empty())
        {
            return Err(AcpError::ModelCatalogUnavailable);
        }
        Ok(())
    }

    pub async fn set_config_option(&self, config_id: &str, value: &str) -> Result<(), AcpError> {
        let sid = self
            .acp_session_id
            .read()
            .await
            .clone()
            .ok_or_else(|| AcpError::Rpc {
                code: -32001,
                message: "no active ACP sessionId".into(),
                data: None,
            })?;
        let params = SetConfigOptionParams {
            session_id: sid,
            config_id: config_id.to_string(),
            value: Value::String(value.to_string()),
        };
        self.request("session/set_config_option", serde_json::to_value(params)?)
            .await?;
        Ok(())
    }

    pub(crate) async fn apply_approval_mode(
        &self,
        provider: &str,
        policy: PermissionPolicy,
        read_only: bool,
    ) -> Result<(), AcpError> {
        let candidates = crate::approval::acp_mode_candidates(provider, policy, read_only);
        let Some(first) = candidates.first() else {
            return Ok(());
        };
        let options = self.config_options.read().await.clone();
        let mode = find_option_by_category_or_id(&options, &["mode"], &["mode", "permissionMode"]);
        let value = if let Some(option) = mode.filter(|option| !option.choices.is_empty()) {
            candidates
                .iter()
                .copied()
                .find(|candidate| {
                    option
                        .choices
                        .iter()
                        .any(|choice| choice.value == *candidate)
                })
                .ok_or_else(|| {
                    AcpError::PermissionDenied(format!(
                        "This harness does not offer the requested approval mode ({})",
                        policy.as_str()
                    ))
                })?
        } else {
            first
        };
        if mode.and_then(|option| option.current_value.as_deref()) == Some(value) {
            return Ok(());
        }
        let option_id = mode.map_or("mode", |option| option.id.as_str());
        match self.set_config_option(option_id, value).await {
            Err(AcpError::Rpc {
                code: -32601 | -32602,
                ..
            }) => {
                let sid = self.acp_session_id.read().await.clone();
                self.request(
                    "session/set_mode",
                    json!({ "sessionId": sid, "modeId": value }),
                )
                .await?;
                if let Some(updated) = self
                    .config_options
                    .write()
                    .await
                    .iter_mut()
                    .find(|option| option.id == option_id)
                {
                    updated.current_value = Some(value.into());
                }
            }
            result => result?,
        }
        Ok(())
    }

    pub async fn current_model_and_effort(&self) -> (Option<String>, Option<String>) {
        let options = self.config_options.read().await;
        let model = find_option_by_category_or_id(&options, &["model"], &["model"]);
        let effort = find_option_by_category_or_id(
            &options,
            &["thought_level", "reasoning_effort"],
            &["reasoning_effort", "thought_level", "effort"],
        );
        (
            model.and_then(|option| option.current_value.clone()),
            effort.and_then(|option| option.current_value.clone()),
        )
    }

    pub async fn apply_model_and_effort(
        &self,
        target_model: Option<&str>,
        target_effort: Option<&str>,
        model_default_effort: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        let opts = self.config_options.read().await.clone();
        let defaults = self.session_defaults.read().await.clone();
        let mut applied_model = None;
        let mut applied_effort = None;

        if let Some(req_model) = target_model.or_else(|| {
            find_option_by_category_or_id(&defaults, &["model"], &["model"])
                .and_then(|option| option.current_value.as_deref())
        }) && let Some(opt) = find_option_by_category_or_id(&opts, &["model"], &["model"])
        {
            let matched = match_choice(&opt.choices, req_model).unwrap_or(req_model);
            if opt.current_value.as_deref() == Some(matched)
                || self.set_config_option(&opt.id, matched).await.is_ok()
            {
                applied_model = Some(matched.to_string());
            } else {
                warn!("session/set_config_option failed for model={matched}");
            }
        }

        let opts = self.config_options.read().await.clone();
        let effort_categories = ["thought_level", "reasoning_effort"];
        let effort_ids = ["reasoning_effort", "thought_level", "effort"];
        if let Some(req_effort) = target_effort
            .or_else(|| {
                // A different model can have a different native default effort.
                let original = find_option_by_category_or_id(&defaults, &["model"], &["model"])
                    .and_then(|option| option.current_value.as_deref());
                if applied_model.as_deref() != original {
                    return None;
                }
                find_option_by_category_or_id(&defaults, &effort_categories, &effort_ids)
                    .and_then(|option| option.current_value.as_deref())
            })
            .or(model_default_effort.filter(|_| applied_model.is_some()))
            && let Some(opt) = find_option_by_category_or_id(&opts, &effort_categories, &effort_ids)
        {
            let matched = match_choice(&opt.choices, req_effort).unwrap_or(req_effort);
            if opt.current_value.as_deref() == Some(matched)
                || self.set_config_option(&opt.id, matched).await.is_ok()
            {
                applied_effort = Some(matched.to_string());
            } else {
                debug!("skipping effort={matched} on adapter that rejected it");
            }
        }

        (applied_model, applied_effort)
    }

    pub async fn prompt(
        &self,
        turn_id: &str,
        prompt_text: &str,
        listener: Arc<dyn TurnStreamListener>,
    ) -> Result<(PromptResult, PromptTextOutput), AcpError> {
        self.prompt_with_images(
            turn_id,
            prompt_text,
            &[],
            listener,
            Arc::new(TurnActivity::default()),
            None,
        )
        .await
    }

    pub async fn prompt_with_images(
        &self,
        turn_id: &str,
        prompt_text: &str,
        images: &[ChatImage],
        listener: Arc<dyn TurnStreamListener>,
        activity: Arc<TurnActivity>,
        background_wait: Option<BackgroundWaitOptions>,
    ) -> Result<(PromptResult, PromptTextOutput), AcpError> {
        if !images.is_empty()
            && self
                .agent_capabilities
                .read()
                .await
                .agent_capabilities
                .prompt_capabilities["image"]
                != true
        {
            return Err(AcpError::ImageInputUnsupported);
        }
        let sid = self
            .acp_session_id
            .read()
            .await
            .clone()
            .ok_or_else(|| AcpError::Rpc {
                code: -32001,
                message: "no active ACP sessionId".into(),
                data: None,
            })?;

        let (network_deadline, network_recovery) = watch::channel(None);
        {
            let mut guard = self.active_stream.lock().await;
            *guard = Some(TurnStreamAccumulator {
                turn_id: turn_id.to_string(),
                listener: Arc::clone(&listener),
                text_buf: String::new(),
                after_step_boundary: false,
                thought_buf: String::new(),
                trajectory_buf: Vec::new(),
                current_segment: String::new(),
                subagent_calls: HashSet::new(),
                codex_switch_calls: HashMap::new(),
                subagent_sessions: HashMap::new(),
                network_deadline,
                activity: Arc::clone(&activity),
                background: background_wait.map(|_| BackgroundWork::default()),
                claude_legacy_hints: background_wait
                    .is_some_and(|options| options.claude_legacy_hints),
            });
        }

        let mut prompt = vec![ContentBlock::Text {
            text: prompt_text.to_string(),
        }];
        prompt.extend(images.iter().map(|image| ContentBlock::Image {
            mime_type: image.mime_type.clone(),
            data: image.encode(),
        }));
        let params = PromptParams {
            session_id: sid.clone(),
            prompt,
        };

        let request = self.request("session/prompt", serde_json::to_value(params)?);
        let mut rpc_res = tokio::select! {
            biased;
            result = request => result,
            () = wait_for_network_recovery(network_recovery.clone()) => Err(AcpError::Network(
                "Codex did not recover after switching from WebSockets to HTTPS.".into(),
            )),
        };

        let mut drained_stream = None;
        if let Some(options) = background_wait
            && rpc_res.as_ref().is_ok_and(|result| {
                result["stopReason"]
                    .as_str()
                    .is_some_and(|reason| reason != "cancelled")
            })
        {
            let _observation = activity.pause();
            match self
                .drain_background(&sid, &activity, turn_id, &*listener, options)
                .await
            {
                Ok(stream) => drained_stream = stream,
                Err(error) => rpc_res = Err(error),
            }
        }

        // Flush any remaining buffered deltas before returning
        let _flush = self.stream_flush.lock().await;
        let (final_text_tail, final_thought_tail, output, trajectory) = {
            let mut guard = self.active_stream.lock().await;
            if let Some(mut acc) = drained_stream.or_else(|| guard.take()) {
                (
                    std::mem::take(&mut acc.text_buf),
                    std::mem::take(&mut acc.thought_buf),
                    PromptTextOutput {
                        final_text: acc.current_segment.trim().to_string(),
                    },
                    acc.trajectory_buf,
                )
            } else {
                (
                    String::new(),
                    String::new(),
                    PromptTextOutput::default(),
                    Vec::new(),
                )
            }
        };
        if !final_thought_tail.is_empty() {
            listener.on_thought_delta(turn_id, final_thought_tail).await;
        }
        if !final_text_tail.is_empty() {
            listener
                .on_text_delta(turn_id, final_text_tail, false)
                .await;
        }
        for (kind, payload) in trajectory {
            listener.on_trajectory_event(turn_id, kind, payload).await;
        }

        match rpc_res {
            Ok(val) => {
                let res: PromptResult = serde_json::from_value(val).unwrap_or_default();
                if res.stop_reason == "cancelled" {
                    return Err(AcpError::Cancelled);
                }
                if network_recovery.borrow().is_some() {
                    return Err(AcpError::Network(
                        "Codex ended the turn while reconnecting.".into(),
                    ));
                }
                if self.is_codex && is_codex_workspace_connection_error(&output.final_text) {
                    return Err(AcpError::Network(output.final_text));
                }
                if self.is_agy && crate::is_antigravity_model_error(&output.final_text) {
                    return Err(AcpError::ModelUnavailable(output.final_text));
                }
                Ok((res, output))
            }
            Err(err) => Err(err),
        }
    }

    async fn drain_background(
        &self,
        session_id: &str,
        activity: &TurnActivity,
        turn_id: &str,
        listener: &dyn TurnStreamListener,
        options: BackgroundWaitOptions,
    ) -> Result<Option<TurnStreamAccumulator>, AcpError> {
        let deadline = tokio::time::Instant::now() + options.cap;
        let mut continued = false;
        let mut announced = false;
        loop {
            let now = tokio::time::Instant::now();
            let (outstanding, legacy, visible, can_finish, quiet) = self
                .active_stream
                .lock()
                .await
                .as_ref()
                .and_then(|stream| stream.background.as_ref())
                .map_or((false, false, false, true, Duration::ZERO), |work| {
                    (
                        work.outstanding(),
                        work.legacy_only(),
                        work.visible_wait(),
                        work.can_finish(continued),
                        work.quiet_period(options.quiet),
                    )
                });
            if can_finish && activity.background_is_quiet(quiet) {
                let _flush = self.stream_flush.lock().await;
                let mut stream = self.active_stream.lock().await;
                if let Some(work) = stream.as_ref().and_then(|acc| acc.background.as_ref()) {
                    if !work.can_finish(continued)
                        || !activity.background_is_quiet(work.quiet_period(options.quiet))
                    {
                        continue;
                    }
                    if work.outstanding() {
                        return Err(AcpError::BackgroundWorkUnconfirmed);
                    }
                }
                return Ok(stream.take());
            }
            if visible && !announced {
                activity.mark_background_wait();
                listener.on_background_wait(turn_id).await;
                announced = true;
            }
            if now >= deadline {
                return if visible {
                    Err(AcpError::BackgroundWorkTimedOut)
                } else {
                    Ok(None)
                };
            }
            if self.pending.lock().await.closed {
                // A short-lived adapter can exit cleanly after its final response.
                return if outstanding {
                    Err(AcpError::ProcessExited(
                        "ACP connection closed with background work outstanding".into(),
                    ))
                } else {
                    Ok(None)
                };
            }
            if legacy
                && !continued
                && activity.background_is_quiet(background_work::CONTINUATION_AFTER)
            {
                continued = true;
                activity.record();
                if let Some(stream) = self.active_stream.lock().await.as_mut() {
                    stream.after_step_boundary = true;
                }
                let request = self.request(
                    "session/prompt",
                    json!({
                        "sessionId": session_id,
                        "prompt": [{"type": "text", "text": background_work::CONTINUATION}],
                    }),
                );
                let response = tokio::time::timeout_at(deadline, request)
                    .await
                    .map_err(|_| AcpError::BackgroundWorkTimedOut)??;
                if response["stopReason"] == "cancelled" {
                    return Err(AcpError::Cancelled);
                }
                activity.record();
            }
            tokio::time::sleep_until((now + Duration::from_millis(250)).min(deadline)).await;
        }
    }

    pub async fn cancel(&self) -> Result<(), AcpError> {
        if let Some(sid) = self.acp_session_id.read().await.clone() {
            let _ = self
                .notify("session/cancel", json!({ "sessionId": sid }))
                .await;
        }
        Ok(())
    }

    pub async fn is_alive(&self) -> bool {
        if self.pending.lock().await.closed {
            return false;
        }
        self.process.lock().await.alive()
    }

    pub async fn shutdown(&self) {
        self.reader_task.abort();
        self.pending.lock().await.close(true);
        self.coalescer_task.abort();
        self.broker.cleanup_all_terminals().await;
        let mut process = self.process.lock().await;
        process.stop();
        let _ = tokio::time::timeout(Duration::from_millis(300), process.wait()).await;
    }

    pub async fn recent_stderr(&self) -> String {
        let guard = self.stderr_tail.lock().await;
        guard
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) async fn request(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        // Apply setter results on the reader so a later notification cannot be
        // overwritten by an earlier response handled on a different task.
        let config_change = if method == "session/set_config_option"
            && let (Some(id), Some(value)) = (params["configId"].as_str(), params["value"].as_str())
        {
            let previous = self
                .config_options
                .read()
                .await
                .iter()
                .find(|option| option.id == id)
                .and_then(|option| option.current_value.clone());
            Some((id.to_owned(), value.to_owned(), previous))
        } else {
            None
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: json!(id),
            method: method.into(),
            params: Some(params),
        })?;
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if pending.closed {
                return Err(AcpError::ProcessExited("ACP connection is closed".into()));
            }
            pending.calls.insert(
                id,
                PendingRequest {
                    is_prompt: method == "session/prompt",
                    waiter: tx,
                    config_change,
                },
            );
        }
        if let Err(e) = self.write_line(&request).await {
            self.pending.lock().await.calls.remove(&id);
            return Err(e);
        }

        let resp = rx
            .await
            .map_err(|_| AcpError::ProcessExited("ACP request channel dropped".into()))??;
        if let Some(err) = resp.error {
            if self.is_agy && crate::is_antigravity_model_error(&err.message) {
                return Err(AcpError::ModelUnavailable(err.message));
            }
            if err.code == -32000 && err.message.eq_ignore_ascii_case("authentication required") {
                return Err(AcpError::AuthenticationRequired);
            }
            let lower = err.message.to_ascii_lowercase();
            if self.is_codex && is_codex_workspace_connection_error(&err.message) {
                return Err(AcpError::Network(err.message));
            }
            if err.code == 429
                || lower.contains("429")
                || lower.contains("rate limit")
                || lower.contains("rate_limit")
                || lower.contains("quota")
                || lower.contains("usage limit")
            {
                return Err(AcpError::RateLimited(err.message));
            }
            if [
                "stream disconnected before completion",
                "connection refused",
                "connection reset",
                "network is unreachable",
                "failed to lookup address",
                "dns error",
                "tls handshake eof",
            ]
            .iter()
            .any(|part| lower.contains(part))
            {
                return Err(AcpError::Network(err.message));
            }
            return Err(AcpError::Rpc {
                code: err.code,
                message: err.message,
                data: err.data,
            });
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        let notif = JsonRpcNotification {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params: Some(params),
        };
        self.write_line(&serde_json::to_string(&notif)?).await
    }

    async fn send_response(&self, id: Value, result: Result<Value, AcpError>) {
        let resp = match result {
            Ok(val) => JsonRpcResponse {
                jsonrpc: "2.0".into(),
                id,
                result: Some(val),
                error: None,
            },
            Err(AcpError::Rpc {
                code,
                message,
                data,
            }) => JsonRpcResponse {
                jsonrpc: "2.0".into(),
                id,
                result: None,
                error: Some(crate::protocol::JsonRpcError {
                    code,
                    message,
                    data,
                }),
            },
            Err(err) => JsonRpcResponse {
                jsonrpc: "2.0".into(),
                id,
                result: None,
                error: Some(crate::protocol::JsonRpcError {
                    code: -32000,
                    message: err.to_string(),
                    data: None,
                }),
            },
        };
        if let Ok(line) = serde_json::to_string(&resp) {
            let _ = self.write_line(&line).await;
        }
    }

    async fn write_line(&self, line: &str) -> Result<(), AcpError> {
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn handle_inbound_request(&self, msg: Value) {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        let res = match method {
            "elicitation/create" => {
                let session = self.acp_session_id.read().await;
                let matches = params["sessionId"].as_str().is_some()
                    && params["sessionId"].as_str() == session.as_deref();
                drop(session);
                if !matches || params["mode"] != "form" {
                    Err(AcpError::Rpc {
                        code: -32602,
                        message: "Only form requests in the active ACP session are supported."
                            .into(),
                        data: None,
                    })
                } else {
                    match mh_core::Question::from_form(
                        params["message"].as_str().unwrap_or_default(),
                        &params["requestedSchema"],
                    ) {
                        Ok(question) => self.broker.ask_user(question).await,
                        Err(message) => Err(AcpError::Rpc {
                            code: -32602,
                            message,
                            data: None,
                        }),
                    }
                }
            }
            "fs/read_text_file" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_read_text_file(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "fs/write_text_file" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_write_text_file(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "terminal/create" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_terminal_create(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "terminal/output" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_terminal_output(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "terminal/wait_for_exit" => match serde_json::from_value(params) {
                Ok(p) => {
                    let activity = self
                        .active_stream
                        .lock()
                        .await
                        .as_ref()
                        .map(|stream| Arc::clone(&stream.activity));
                    self.broker
                        .handle_terminal_wait_for_exit(p, activity.as_ref())
                        .await
                }
                Err(e) => Err(AcpError::Json(e)),
            },
            "terminal/kill" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_terminal_kill(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "terminal/release" => match serde_json::from_value(params) {
                Ok(p) => self.broker.handle_terminal_release(p).await,
                Err(e) => Err(AcpError::Json(e)),
            },
            "session/request_permission" => {
                match serde_json::from_value::<RequestPermissionParams>(params) {
                    Ok(p) => {
                        if let Some(tool) = self.take_codex_switch_call(&p).await
                            && let Some(response) =
                                self.broker.approve_registered_switch_tool(&p, &tool).await
                        {
                            Ok(response)
                        } else {
                            self.broker.handle_request_permission(p).await
                        }
                    }
                    Err(e) => Err(AcpError::Json(e)),
                }
            }
            other => Err(AcpError::Rpc {
                code: -32601,
                message: format!("unsupported ACP client method: {other}"),
                data: None,
            }),
        };

        self.send_response(id, res).await;
    }

    // Codex's ACP adapter sometimes sends only the call ID in a permission request.
    // Trust only a matching notification from this native session and this active turn.
    async fn take_codex_switch_call(&self, params: &RequestPermissionParams) -> Option<String> {
        if !self.is_codex
            || params.tool_call["kind"] != "execute"
            || ["name", "title", "rawInput"]
                .iter()
                .any(|key| !params.tool_call[*key].is_null())
            || self.acp_session_id.read().await.as_deref() != Some(params.session_id.as_str())
        {
            return None;
        }
        let call_id = params.tool_call["toolCallId"].as_str()?;
        self.active_stream
            .lock()
            .await
            .as_mut()?
            .codex_switch_calls
            .remove(call_id)
    }

    async fn handle_inbound_notification(&self, msg: Value) {
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if method != "session/update" {
            return;
        }
        let Some(params) = msg.get("params") else {
            return;
        };
        let Some(update) = params.get("update") else {
            return;
        };
        let kind = update
            .get("sessionUpdate")
            .or_else(|| update.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();

        let reported_id = params.get("sessionId").and_then(Value::as_str);
        let session_match = {
            let active_id = self.acp_session_id.read().await;
            reported_id
                .zip(active_id.as_deref())
                .map(|(reported, active)| reported == active)
        };
        if let Some(reported_id) = reported_id.filter(|_| session_match == Some(false)) {
            let linked = [
                params,
                update,
                params.get("_meta").unwrap_or(&Value::Null),
                update.get("_meta").unwrap_or(&Value::Null),
            ]
            .into_iter()
            .find_map(|value| {
                value
                    .get("parentToolCallId")
                    .or_else(|| value.get("parent_tool_call_id"))
                    .and_then(Value::as_str)
            });
            let mut guard = self.active_stream.lock().await;
            let Some(acc) = guard.as_mut() else { return };
            if let Some(call_id) = linked.filter(|id| acc.subagent_calls.contains(*id)) {
                acc.subagent_sessions
                    .insert(reported_id.to_owned(), call_id.to_owned());
            }
            let Some(parent) = acc.subagent_sessions.get(reported_id).cloned() else {
                return;
            };
            let updates = match kind {
                "tool_call" | "tool_call_update" => parse_tool_update(update, kind == "tool_call"),
                "agent_message_chunk" | "message" | "agent_thought_chunk" | "thought" => {
                    let text = extract_update_text(update.get("content"));
                    if text.is_empty() {
                        return;
                    }
                    vec![(
                        TrajectoryEventKind::Thought,
                        json!({ "text": text, "kind": if matches!(kind, "agent_message_chunk" | "message") { "narration" } else { "thought" } }),
                    )]
                }
                "plan" => vec![(TrajectoryEventKind::Plan, update.clone())],
                _ => return,
            };
            if !updates.is_empty()
                && let Some(work) = &mut acc.background
                && work.response_received()
            {
                acc.activity.record();
                work.observe_late_update();
            }
            for (event_kind, payload) in updates {
                acc.trajectory_buf.push((TrajectoryEventKind::ToolCall, json!({
                    "toolCallId": parent,
                    "subagent_update": { "session_id": reported_id, "event_kind": event_kind, "payload": payload }
                })));
            }
            return;
        }

        if session_match == Some(true)
            && let Some(stream) = self.active_stream.lock().await.as_mut()
            && let Some(work) = &mut stream.background
        {
            if work.response_received() && background_activity(method, &msg) {
                stream.activity.record();
                work.observe_late_update();
            }
            work.observe(kind, update, stream.claude_legacy_hints);
        }

        match kind {
            "agent_message_chunk" | "message" => {
                let txt = extract_update_text(update.get("content"));
                if txt.is_empty() {
                    return;
                }
                {
                    let mut guard = self.active_stream.lock().await;
                    let Some(acc) = guard.as_mut() else { return };
                    if self.is_codex
                        && txt.trim_start().starts_with(
                            "Warning: Falling back from WebSockets to HTTPS transport.",
                        )
                    {
                        if acc.network_deadline.borrow().is_none() {
                            acc.network_deadline.send_replace(Some(
                                tokio::time::Instant::now() + Duration::from_secs(60),
                            ));
                            acc.trajectory_buf.push((TrajectoryEventKind::Thought, json!({
                                "kind": "network", "text": "Connection interrupted. Codex is retrying over HTTPS.",
                                "detail": txt.trim(),
                            })));
                        }
                        return;
                    }
                    if !txt.trim().is_empty() && acc.network_deadline.borrow().is_some() {
                        acc.network_deadline.send_replace(None);
                    }
                    if !acc.after_step_boundary && !acc.current_segment.is_empty() {
                        acc.text_buf.push_str(&txt);
                        acc.current_segment.push_str(&txt);
                        return;
                    }
                }
                if txt.trim().is_empty() {
                    return;
                }
                // Allocate each segment on its first visible text, before a later tool
                // or peer message can be inserted. Batch subsequent deltas as usual.
                let _flush = self.stream_flush.lock().await;
                let (turn_id, listener, previous, first_text) = {
                    let mut guard = self.active_stream.lock().await;
                    let Some(acc) = guard.as_mut() else {
                        return;
                    };
                    acc.after_step_boundary = false;
                    acc.current_segment.clone_from(&txt);
                    (
                        acc.turn_id.clone(),
                        Arc::clone(&acc.listener),
                        std::mem::take(&mut acc.text_buf),
                        txt,
                    )
                };
                if !previous.is_empty() {
                    listener.on_text_delta(&turn_id, previous, false).await;
                }
                listener.on_text_delta(&turn_id, first_text, true).await;
            }
            "agent_thought_chunk" | "thought" => {
                let txt = extract_update_text(update.get("content"));
                if !txt.is_empty() {
                    let mut guard = self.active_stream.lock().await;
                    if let Some(acc) = guard.as_mut() {
                        if acc.network_deadline.borrow().is_some() {
                            acc.network_deadline.send_replace(None);
                        }
                        if !acc.current_segment.trim().is_empty() {
                            acc.after_step_boundary = true;
                        }
                        acc.thought_buf.push_str(&txt);
                    }
                }
            }
            "plan" => {
                let (turn_id, listener) = {
                    let mut guard = self.active_stream.lock().await;
                    let Some(acc) = guard.as_mut() else {
                        return;
                    };
                    if !acc.current_segment.trim().is_empty() {
                        acc.after_step_boundary = true;
                    }
                    (acc.turn_id.clone(), Arc::clone(&acc.listener))
                };
                listener
                    .on_trajectory_event(&turn_id, TrajectoryEventKind::Plan, update.clone())
                    .await;
            }
            "tool_call" | "tool_call_update" => {
                if let Some(acc) = self.active_stream.lock().await.as_mut() {
                    if self.is_codex
                        && kind == "tool_call"
                        && params.get("sessionId").and_then(Value::as_str).is_some()
                        && let Some((id, tool)) = codex_switch_call(update)
                    {
                        acc.codex_switch_calls
                            .insert(id.to_owned(), tool.to_owned());
                    }
                    if kind == "tool_call" && acc.network_deadline.borrow().is_some() {
                        acc.network_deadline.send_replace(None);
                    }
                    if let Some(id) = update.get("toolCallId").and_then(Value::as_str)
                        && ["name", "title"].into_iter().any(|key| {
                            update.get(key).and_then(Value::as_str).is_some_and(|name| {
                                name.to_ascii_lowercase().contains("invoke_subagent")
                            })
                        })
                    {
                        acc.subagent_calls.insert(id.to_owned());
                    }
                    if kind == "tool_call" && !acc.current_segment.trim().is_empty() {
                        acc.after_step_boundary = true;
                    }
                    for event in parse_tool_update(update, kind == "tool_call") {
                        push_update(&mut acc.trajectory_buf, event);
                    }
                }
            }
            "config_option_update" => {
                if let Some(arr) = update.get("configOptions").and_then(|v| v.as_array()) {
                    let parsed = parse_config_options(arr);
                    *self.config_options.write().await = parsed.clone();
                    let listener = {
                        let guard = self.active_stream.lock().await;
                        guard.as_ref().map(|a| Arc::clone(&a.listener))
                    };
                    if let Some(l) = listener {
                        l.on_config_options_updated(parsed).await;
                    }
                }
            }
            "current_mode_update" => {
                if let Some(current) = update.get("currentModeId").and_then(Value::as_str)
                    && let Some(option) =
                        self.config_options.write().await.iter_mut().find(|option| {
                            option.id == "mode" || option.category.as_deref() == Some("mode")
                        })
                {
                    option.current_value = Some(current.into());
                }
            }
            "usage_update" => {
                let used = update
                    .get("used")
                    .or_else(|| update.get("usedTokens"))
                    .and_then(Value::as_u64);
                let size = update
                    .get("size")
                    .or_else(|| update.get("contextWindow"))
                    .and_then(Value::as_u64);
                if let Some(used) = used {
                    let model = find_option_by_category_or_id(
                        &self.config_options.read().await,
                        &["model"],
                        &["model"],
                    )
                    .and_then(|option| option.current_value.clone());
                    let mut latest = self.latest_usage.write().await;
                    let window = size
                        .filter(|size| *size > 0)
                        .or_else(|| {
                            latest
                                .as_ref()
                                .filter(|(_, _, previous_model)| previous_model == &model)
                                .map(|(_, window, _)| *window)
                        })
                        .unwrap_or_default();
                    *latest = Some((used, window, model));
                }
            }
            _ => {}
        }
    }
}

fn is_codex_workspace_connection_error(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("Codex can't reach chatgpt.com to look up your ChatGPT workspace.")
        && text.ends_with("(workspace routing discovery failed)")
}

async fn wait_for_network_recovery(mut signal: watch::Receiver<Option<tokio::time::Instant>>) {
    loop {
        let deadline = *signal.borrow_and_update();
        tokio::select! {
            biased;
            changed = signal.changed() => {
                if changed.is_err() { return std::future::pending().await; }
            }
            () = async {
                if let Some(deadline) = deadline { tokio::time::sleep_until(deadline).await; }
                else { std::future::pending::<()>().await; }
            } => return,
        }
    }
}

pub(crate) fn find_option_by_category_or_id<'a>(
    opts: &'a [DiscoveredConfigOption],
    categories: &[&str],
    ids: &[&str],
) -> Option<&'a DiscoveredConfigOption> {
    if let Some(found) = opts.iter().find(|o| {
        o.category
            .as_deref()
            .is_some_and(|c| categories.iter().any(|want| c.eq_ignore_ascii_case(want)))
    }) {
        return Some(found);
    }
    opts.iter()
        .find(|o| ids.iter().any(|want| o.id.eq_ignore_ascii_case(want)))
}

fn match_choice<'a>(
    choices: &'a [mh_core::ConfigOptionChoice],
    wanted: &'a str,
) -> Option<&'a str> {
    if choices.is_empty() {
        return Some(wanted);
    }
    if let Some(exact) = choices
        .iter()
        .find(|c| c.value.eq_ignore_ascii_case(wanted))
    {
        return Some(&exact.value);
    }
    let w_lc = wanted.to_ascii_lowercase();
    choices
        .iter()
        .find(|c| {
            c.value.to_ascii_lowercase().contains(&w_lc)
                || c.label.to_ascii_lowercase().contains(&w_lc)
        })
        .map(|c| c.value.as_str())
}

fn decode_initialize(adapter: &str, raw: Value) -> Result<InitializeResult, AcpError> {
    let incompatible = |reason| AcpError::IncompatibleAdapter {
        adapter: adapter.to_owned(),
        reason,
    };
    let version = raw
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .ok_or_else(|| incompatible("missing or invalid protocolVersion".into()))?;
    if version != 1 {
        return Err(incompatible(format!("protocolVersion {version}")));
    }
    for name in ["sessionCapabilities", "promptCapabilities"] {
        if raw["agentCapabilities"]
            .get(name)
            .is_some_and(|value| !value.is_object())
        {
            return Err(incompatible(format!("invalid {name}")));
        }
    }
    serde_json::from_value(raw).map_err(|error| incompatible(error.to_string()))
}

#[test]
fn handshake_accepts_additions_and_rejects_incompatible_replies() {
    for reply in [
        Value::Null,
        json!({}),
        json!({"protocolVersion":"1"}),
        json!({"protocolVersion":2}),
        json!({"protocolVersion":1,"agentCapabilities":{"loadSession":"yes"}}),
        json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":[]}}),
    ] {
        let error = decode_initialize("test-adapter", reply)
            .unwrap_err()
            .to_string();
        assert!(error.contains("test-adapter") && error.contains("ACP v1"));
    }
    let old = decode_initialize("old", json!({"protocolVersion":1})).unwrap();
    assert!(!old.agent_capabilities.load_session);
    let new = decode_initialize("new", json!({"protocolVersion":1,"extra":true,"agentCapabilities":{
        "loadSession":true,"sessionCapabilities":{"fork":{},"future":{}},"promptCapabilities":{"image":true}}})).unwrap();
    assert!(new.agent_capabilities.load_session);
    assert!(new.agent_capabilities.session_capabilities["fork"].is_object());
}
