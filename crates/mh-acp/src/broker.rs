use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use similar::TextDiff;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, RwLock, watch};

use mh_core::{
    PendingPermissionView, PermissionPolicy, PermissionPromptOption, PermissionRule, Question,
    QuestionResponse, TrajectoryEventKind, is_path_within, normalize_for_create,
};

use crate::platform::shell_command_invocation;
use crate::protocol::{
    FsReadTextFileParams, FsWriteTextFileParams, RequestPermissionParams, SWITCH_MCP_SERVER_NAME,
    TerminalCreateParams, TerminalIdParams, parse_permission_options,
};
use crate::read_only_command;
use crate::worker_process::{self, WorkerIo};
use crate::{AcpError, TurnActivity};

#[derive(Debug, Clone)]
pub enum PermissionResolution {
    Selected {
        option_id: String,
        allow_pattern: Option<String>,
    },
    Cancelled,
}

#[async_trait]
pub trait BrokerCallbacks: Send + Sync {
    fn terminal_environment(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn supports_questions(&self) -> bool {
        false
    }

    async fn request_user_question(
        &self,
        _question: Question,
    ) -> Result<QuestionResponse, AcpError> {
        Err(AcpError::PermissionDenied(
            "Interactive questions are unavailable in this turn.".into(),
        ))
    }
    fn may_auto_approve_switch_tool(&self, _tool: &str) -> bool {
        false
    }

    async fn request_user_permission(
        &self,
        prompt: PendingPermissionView,
    ) -> Result<PermissionResolution, AcpError>;

    async fn record_trajectory_event(
        &self,
        turn_id: &str,
        kind: TrajectoryEventKind,
        payload: Value,
    );

    async fn record_touched_file(&self, turn_id: &str, rel_path: String);

    async fn record_skill_read(&self, _turn_id: &str, _target: &Path) {}
}

#[derive(Debug, Clone)]
pub struct MemberBrokerContext {
    pub session_id: String,
    pub member_handle: String,
    pub project_root: PathBuf,
    pub member_worktree: PathBuf,
    pub skill_read_roots: Arc<RwLock<Vec<PathBuf>>>,
    pub permission_policy: PermissionPolicy,
    pub active_turn_id: Arc<RwLock<Option<String>>>,
    pub rules: Arc<RwLock<Vec<PermissionRule>>>,
    pub effective_scope: Arc<RwLock<mh_core::EffectiveAccessScope>>,
    pub fs_isolation: Option<crate::FsIsolationPolicy>,
    pub adapter_outbound_proxy: Option<String>,
    pub adapter_identity_env: Vec<(String, String)>,
}

struct ManagedTerminal {
    stop: watch::Sender<bool>,
    output: Arc<Mutex<TerminalOutput>>,
    exit_code: watch::Receiver<Option<i32>>,
}

#[derive(Default)]
struct TerminalOutput {
    bytes: VecDeque<u8>,
    limit: usize,
    truncated: bool,
}

impl TerminalOutput {
    fn append(&mut self, chunk: &[u8]) {
        let overflow = self
            .bytes
            .len()
            .saturating_add(chunk.len())
            .saturating_sub(self.limit);
        self.truncated |= overflow > 0;
        self.bytes.drain(..overflow.min(self.bytes.len()));
        self.bytes
            .extend(&chunk[chunk.len().saturating_sub(self.limit)..]);
    }

    fn snapshot(&mut self) -> (String, bool) {
        let bytes = self.bytes.make_contiguous();
        // A byte cap may cut through the first retained UTF-8 character.
        let start = if self.truncated {
            bytes
                .iter()
                .take_while(|byte| **byte & 0xc0 == 0x80)
                .count()
        } else {
            0
        };
        let text = String::from_utf8_lossy(&bytes[start..]);
        // Replacing invalid bytes can expand the UTF-8 representation.
        let start = text.ceil_char_boundary(text.len().saturating_sub(self.limit));
        (text[start..].to_owned(), self.truncated || start > 0)
    }
}

impl ManagedTerminal {
    async fn wait_for_exit(&self) -> Result<i32, AcpError> {
        let mut exit = self.exit_code.clone();
        let status = exit.wait_for(Option::is_some).await.map_err(|_| {
            AcpError::ProcessExited("Terminal closed without reporting its exit status".into())
        })?;
        Ok(status.unwrap_or(-1))
    }

    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

/// Brokers `fs/*`, `terminal/*`, and `session/request_permission` callbacks from an ACP harness
/// with worktree-smart sandboxing, unified diff capture, and OS process-tree tracking.
pub struct WorkspaceBroker {
    ctx: MemberBrokerContext,
    callbacks: RwLock<Arc<dyn BrokerCallbacks>>,
    terminals: Mutex<HashMap<String, Arc<ManagedTerminal>>>,
    #[cfg(target_os = "linux")]
    scope: Option<std::sync::Weak<crate::worker_scope::WorkerScope>>,
}

impl WorkspaceBroker {
    pub(crate) async fn active_read_only_turn(&self) -> Option<String> {
        if self.ctx.effective_scope.read().await.read_only
            || self
                .ctx
                .fs_isolation
                .as_ref()
                .is_some_and(|policy| policy.read_only_workspace)
        {
            self.ctx.active_turn_id.read().await.clone()
        } else {
            None
        }
    }

    pub fn new(ctx: MemberBrokerContext, callbacks: Arc<dyn BrokerCallbacks>) -> Self {
        Self::new_in_scope(
            ctx,
            callbacks,
            #[cfg(target_os = "linux")]
            None,
        )
    }

    pub(crate) fn new_in_scope(
        mut ctx: MemberBrokerContext,
        callbacks: Arc<dyn BrokerCallbacks>,
        #[cfg(target_os = "linux")] scope: Option<
            std::sync::Weak<crate::worker_scope::WorkerScope>,
        >,
    ) -> Self {
        if let Ok(path) = dunce::canonicalize(&ctx.project_root) {
            ctx.project_root = path;
        }
        if crate::virtual_worktrees::workspace(&ctx.member_worktree).is_none()
            && let Ok(path) = dunce::canonicalize(&ctx.member_worktree)
        {
            ctx.member_worktree = path;
        }
        Self {
            ctx,
            callbacks: RwLock::new(callbacks),
            terminals: Mutex::new(HashMap::new()),
            #[cfg(target_os = "linux")]
            scope,
        }
    }

    pub(crate) async fn update_turn_context(
        &self,
        callbacks: Arc<dyn BrokerCallbacks>,
        rules: Vec<PermissionRule>,
        skill_read_roots: Vec<PathBuf>,
    ) {
        *self.callbacks.write().await = callbacks;
        *self.ctx.rules.write().await = rules;
        *self.ctx.skill_read_roots.write().await = skill_read_roots;
    }

    async fn callbacks(&self) -> Arc<dyn BrokerCallbacks> {
        Arc::clone(&*self.callbacks.read().await)
    }

    pub(crate) async fn supports_questions(&self) -> bool {
        self.callbacks().await.supports_questions()
    }

    pub(crate) async fn ask_user(&self, question: Question) -> Result<Value, AcpError> {
        Ok(serde_json::to_value(
            self.callbacks()
                .await
                .request_user_question(question)
                .await?,
        )?)
    }

    pub async fn handle_read_text_file(
        &self,
        params: FsReadTextFileParams,
    ) -> Result<Value, AcpError> {
        let target = self.file_target(&params.path, false)?;
        let inside_project = target.starts_with(&self.ctx.member_worktree)
            || crate::virtual_worktrees::registered_relative(&self.ctx.member_worktree, &target)?
                .is_some()
            || target.starts_with(&self.ctx.project_root);
        let in_skill_root = self.check_scoped_read(&target).await?;

        if self.ctx.fs_isolation.is_none()
            && self.ctx.permission_policy != PermissionPolicy::FullAccess
            && !inside_project
            && !in_skill_root
        {
            self.prompt_or_allow(
                "fs_external",
                &format!("Read external file: {}", target.display()),
                target.to_string_lossy().as_ref(),
                None,
                vec![
                    PermissionPromptOption {
                        option_id: "allow_once".into(),
                        label: "Allow Read Once".into(),
                        kind: "allow_once".into(),
                    },
                    PermissionPromptOption {
                        option_id: "reject_once".into(),
                        label: "Reject".into(),
                        kind: "reject_once".into(),
                    },
                ],
            )
            .await?;
        }

        let content = read_authorized_text(
            &self.ctx.member_worktree,
            target.clone(),
            params.line,
            params.limit,
        )
        .await?;
        if in_skill_root && let Some(turn_id) = self.ctx.active_turn_id.read().await.clone() {
            self.callbacks()
                .await
                .record_skill_read(&turn_id, &target)
                .await;
        }
        Ok(json!({ "content": content }))
    }

    pub async fn handle_write_text_file(
        &self,
        params: FsWriteTextFileParams,
    ) -> Result<Value, AcpError> {
        if params.content.len() > MAX_BROKER_TEXT {
            return Err(text_too_large().into());
        }
        let target = self.file_target(&params.path, true)?;
        self.check_file_write(&target).await?;
        let mounted =
            crate::virtual_worktrees::registered_relative(&self.ctx.member_worktree, &target)?;
        let inside_member_wt = mounted.is_some() || target.starts_with(&self.ctx.member_worktree);

        if self.ctx.permission_policy != PermissionPolicy::FullAccess && !inside_member_wt {
            self.prompt_or_allow(
                "fs_external",
                &format!("Write file outside workspace: {}", target.display()),
                target.to_string_lossy().as_ref(),
                None,
                vec![
                    PermissionPromptOption {
                        option_id: "allow_once".into(),
                        label: "Allow Write Once".into(),
                        kind: "allow_once".into(),
                    },
                    PermissionPromptOption {
                        option_id: "reject_once".into(),
                        label: "Reject".into(),
                        kind: "reject_once".into(),
                    },
                ],
            )
            .await?;
        }

        let old_content =
            match read_authorized_text(&self.ctx.member_worktree, target.clone(), None, None).await
            {
                Ok(content) => content,
                Err(error) if error.kind() == std::io::ErrorKind::FileTooLarge => {
                    return Err(error.into());
                }
                Err(_) => String::new(),
            };
        let (rel_path, content) = if cfg!(windows)
            && let Some((workspace, path)) = mounted
        {
            crate::virtual_worktrees::write_file_in_registered_checkout(
                &workspace,
                &path,
                params.content.as_bytes(),
            )
            .await?;
            (path.as_str().to_owned(), params.content)
        } else {
            let rel_path = make_rel_path(&target, &self.ctx.member_worktree);
            let content = tokio::task::spawn_blocking(move || {
                mh_core::scoped_file::write(&target, params.content.as_bytes())?;
                Ok::<_, std::io::Error>(params.content)
            })
            .await
            .map_err(std::io::Error::other)??;
            (rel_path, content)
        };
        let unified = TextDiff::from_lines(&old_content, &content)
            .unified_diff()
            .header(&rel_path, &rel_path)
            .to_string();

        if let Some(turn_id) = self.ctx.active_turn_id.read().await.clone() {
            self.callbacks()
                .await
                .record_touched_file(&turn_id, rel_path.clone())
                .await;
            self.callbacks()
                .await
                .record_trajectory_event(
                    &turn_id,
                    TrajectoryEventKind::Diff,
                    json!({
                        "path": rel_path,
                        "diff": unified,
                    }),
                )
                .await;
        }

        Ok(json!({}))
    }

    fn raw_file_target(&self, raw: &str) -> PathBuf {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.ctx.member_worktree.join(path)
        }
    }

    fn file_target(&self, raw: &str, create: bool) -> std::io::Result<PathBuf> {
        let target = self.raw_file_target(raw);
        // WinFsp mount points are registered by their host path. Resolve the
        // file inside that VFS, whose lookup rejects links, before touching the
        // native path APIs that cannot canonicalize a WinFsp reparse entry.
        if cfg!(windows)
            && let Some(path) = crate::virtual_worktrees::normalized_path_in_registered_checkout(
                &self.ctx.member_worktree,
                &target,
            )?
        {
            return Ok(path);
        }
        if create {
            normalize_for_create(&target)
        } else {
            dunce::canonicalize(target)
        }
    }

    fn entry_target(&self, raw: &str) -> std::io::Result<PathBuf> {
        let path = self.raw_file_target(raw);
        if cfg!(windows)
            && let Some(path) = crate::virtual_worktrees::normalized_path_in_registered_checkout(
                &self.ctx.member_worktree,
                &path,
            )?
        {
            return Ok(path);
        }
        let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(normalize_for_create(parent)?.join(name))
    }

    async fn check_scoped_read(&self, target: &Path) -> Result<bool, AcpError> {
        let skills = self.ctx.skill_read_roots.read().await;
        let skill = skills
            .iter()
            .filter_map(|root| dunce::canonicalize(root).ok())
            .filter(|root| target.starts_with(root))
            .max_by_key(|root| root.components().count());
        if self.ctx.fs_isolation.as_ref().is_some_and(|policy| {
            !policy.allows_broker_read(target, &self.ctx.member_worktree, skill.as_deref())
        }) {
            return Err(AcpError::PermissionDenied(
                "Read outside the worker's filesystem scope.".into(),
            ));
        }
        Ok(skill.is_some())
    }

    async fn check_file_write(&self, target: &Path) -> Result<(), AcpError> {
        if self
            .ctx
            .fs_isolation
            .as_ref()
            .is_some_and(|policy| !policy.allows_broker_write(target))
        {
            return Err(AcpError::PermissionDenied(
                "Write outside the worker's filesystem scope.".into(),
            ));
        }
        let scope = self.ctx.effective_scope.read().await;
        if !scope.has_restrictions() {
            return Ok(());
        }
        if let Some((_, relative)) =
            crate::virtual_worktrees::registered_relative(&self.ctx.member_worktree, target)?
        {
            return scope
                .allows_write(relative.as_path())
                .map_err(|error| AcpError::PermissionDenied(error.to_string()));
        }
        let root = mh_core::normalize_path(&self.ctx.member_worktree)?;
        let relative = target.strip_prefix(&root).map_err(|_| AcpError::PermissionDenied(
            "Write outside the scoped workspace. Ask @orchestrator if a shared change is needed.".into(),
        ))?;
        scope
            .allows_write(relative)
            .map_err(|error| AcpError::PermissionDenied(error.to_string()))
    }

    pub async fn handle_terminal_create(
        &self,
        params: TerminalCreateParams,
    ) -> Result<Value, AcpError> {
        let full_cmd = if params.args.is_empty() {
            params.command.clone()
        } else {
            format!("{} {}", params.command, params.args.join(" "))
        };
        let cwd = params
            .cwd
            .as_deref()
            .map(|c| resolve_member_path(&self.ctx.member_worktree, c))
            .unwrap_or_else(|| self.ctx.member_worktree.clone());

        let windows_mount = cfg!(windows)
            && crate::virtual_worktrees::workspace(&self.ctx.member_worktree).is_some();
        let mounted_cwd = if windows_mount {
            crate::virtual_worktrees::directory_in_registered_checkout(
                &self.ctx.member_worktree,
                &cwd,
            )?
        } else {
            None
        };
        let cwd_inside = if windows_mount {
            mounted_cwd.is_some()
        } else {
            is_path_within(&cwd, &self.ctx.member_worktree)
        };
        let (read_only, path_scoped) = {
            let scope = self.ctx.effective_scope.read().await;
            (scope.read_only, scope.has_restrictions())
        };
        let read_only = read_only
            || self
                .ctx
                .fs_isolation
                .as_ref()
                .is_some_and(|policy| policy.read_only_workspace);
        let remote = crate::ssh_worktrees::lookup(&self.ctx.member_worktree);
        if read_only {
            let plan = read_only_command::plan(&params.command, &params.args)
                .filter(|plan| {
                    params.env.is_empty()
                        && cwd_inside
                        && remote.is_none()
                        && plan.paths_in(&cwd, &self.ctx.member_worktree)
                })
                .ok_or_else(|| AcpError::PermissionDenied(crate::read_only_command_hint()))?;
            if self.ctx.active_turn_id.read().await.is_none() {
                return Err(AcpError::Cancelled);
            }
            return self
                .start_read_only_terminal(full_cmd, cwd, plan, params.output_byte_limit)
                .await;
        }
        if (path_scoped || self.ctx.fs_isolation.is_some()) && !cwd_inside
            || self
                .ctx
                .fs_isolation
                .as_ref()
                .is_some_and(|policy| !policy.allows_broker_write(&cwd))
        {
            return Err(AcpError::PermissionDenied(
                "Terminal commands require a writable directory inside the worker's checkout."
                    .into(),
            ));
        }
        if remote.is_some() && (!cwd_inside || path_scoped) {
            return Err(AcpError::PermissionDenied("SSH terminal commands require an unrestricted member and a directory inside its worktree.".into()));
        }
        let auto_approved = self.ctx.permission_policy == PermissionPolicy::ApproveForMe
            && !path_scoped
            && !cfg!(windows)
            && params.env.is_empty()
            && matches!(full_cmd.as_str(), "pwd" | "Get-Location" | "git --version");
        let approval_key = if !params.args.is_empty() && params.env.is_empty() && cwd_inside {
            Some(serde_json::to_string(&(&params.command, &params.args))?)
        } else {
            None
        };
        let saved_approval = if let Some(key) = &approval_key {
            self.ctx.rules.read().await.iter().any(|rule| {
                rule.tool_kind == "terminal" && rule.decision == "allow" && rule.pattern == *key
            })
        } else {
            false
        };
        if (self.ctx.permission_policy != PermissionPolicy::FullAccess || path_scoped)
            && (!cwd_inside || !(auto_approved || saved_approval))
        {
            let mut options = vec![PermissionPromptOption {
                option_id: "allow_once".into(),
                label: "Allow Once".into(),
                kind: "allow_once".into(),
            }];
            if approval_key.is_some() {
                options.push(PermissionPromptOption {
                    option_id: "allow_always".into(),
                    label: "Allow This Command for Session".into(),
                    kind: "allow_always".into(),
                });
            }
            options.push(PermissionPromptOption {
                option_id: "reject_once".into(),
                label: "Reject".into(),
                kind: "reject_once".into(),
            });
            self.prompt_or_allow(
                "terminal",
                &format!("Run command in {}: `{full_cmd}`", cwd.display()),
                &full_cmd,
                approval_key,
                options,
            )
            .await?;
        }

        let mut env: Vec<_> = params
            .env
            .into_iter()
            .filter(|entry| !mh_core::outbound_proxy::is_proxy_env_key(&entry.name))
            .map(|entry| (entry.name, entry.value))
            .collect();
        let remote_command = if let Some(remote) = remote {
            let (directory, root) = match mounted_cwd {
                Some(directory) => (directory, self.ctx.member_worktree.clone()),
                None => (
                    dunce::canonicalize(&cwd)?,
                    dunce::canonicalize(&self.ctx.member_worktree)?,
                ),
            };
            let relative = directory.strip_prefix(&root).map_err(|_| {
                AcpError::PermissionDenied("SSH command directory is outside its worktree.".into())
            })?;
            let script = crate::ssh_worktrees::terminal_script(
                &params.command,
                &params.args,
                std::mem::take(&mut env),
            )?;
            Some(remote.prepare_command(relative, &script, false).await?)
        } else {
            env.extend(self.ctx.adapter_identity_env.clone());
            env.extend(self.callbacks().await.terminal_environment());
            if let Some(proxy_env) = self
                .ctx
                .adapter_outbound_proxy
                .as_deref()
                .and_then(mh_core::outbound_proxy::variables_for_explicit_proxy)
            {
                env.extend(proxy_env);
            }
            None
        };
        let (prog, prog_args) = if let Some(remote) = &remote_command {
            (remote.program.clone().into_os_string(), remote.args.clone())
        } else if params.args.is_empty() {
            let (program, args) = shell_command_invocation(&params.command);
            (program.into(), args)
        } else {
            (params.command.into(), params.args)
        };
        #[cfg(target_os = "linux")]
        let scope = self
            .scope
            .as_ref()
            .map(|scope| scope.upgrade().ok_or(AcpError::Cancelled))
            .transpose()?;
        #[cfg(target_os = "linux")]
        let transport_policy = self
            .ctx
            .fs_isolation
            .as_ref()
            .filter(|_| remote_command.is_some())
            .map(crate::FsIsolationPolicy::for_ssh_transport);
        let WorkerIo {
            mut process,
            mut stdout,
            stderr,
            ..
        } = worker_process::spawn(
            prog.as_ref(),
            prog_args,
            &cwd,
            env,
            false,
            #[cfg(target_os = "linux")]
            scope.as_deref(),
            #[cfg(target_os = "linux")]
            transport_policy.as_ref().or(self.ctx.fs_isolation.as_ref()),
        )
        .await?;
        let output_buf = Arc::new(Mutex::new(TerminalOutput {
            limit: params.output_byte_limit.unwrap_or(64 * 1024),
            ..Default::default()
        }));

        let mut readers = tokio::task::JoinSet::new();
        let buf_clone = Arc::clone(&output_buf);
        readers.spawn(async move { pump_stream(&mut stdout, buf_clone).await });
        if let Some(mut stderr) = stderr {
            let buf_clone = Arc::clone(&output_buf);
            readers.spawn(async move { pump_stream(&mut stderr, buf_clone).await });
        }

        let terminal_id = format!("term_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let (stop, mut stop_requested) = watch::channel(false);
        let (exit, exit_code) = watch::channel(None);
        let terminal_output = Arc::clone(&output_buf);
        tokio::spawn(async move {
            let (status, cancelled) = tokio::select! {
                status = process.wait() => (status, false),
                _ = async { let _ = stop_requested.wait_for(|stop| *stop).await; } => {
                    process.stop();
                    (process.wait().await, true)
                }
            };
            drop(process);
            // Drain the last pipe writes before publishing the final status. A detached
            // process can still inherit a pipe, so bound how long it can delay release.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
                while readers.join_next().await.is_some() {}
            })
            .await;
            let mut status = status.unwrap_or(-1);
            if let Some(remote) = remote_command
                && let Err(error) = remote.finish(cancelled).await
            {
                terminal_output
                    .lock()
                    .await
                    .append(error.to_string().as_bytes());
                status = -1;
            }
            let _ = exit.send(Some(status));
        });
        let term = Arc::new(ManagedTerminal {
            stop,
            output: output_buf,
            exit_code,
        });

        self.register_terminal(terminal_id, term, &full_cmd, &cwd)
            .await
    }

    async fn start_read_only_terminal(
        &self,
        full_cmd: String,
        cwd: PathBuf,
        plan: read_only_command::ReadOnlyPlan,
        output_limit: Option<usize>,
    ) -> Result<Value, AcpError> {
        #[cfg(target_os = "linux")]
        let scope = self
            .scope
            .as_ref()
            .map(|scope| scope.upgrade().ok_or(AcpError::Cancelled))
            .transpose()?;
        #[cfg(target_os = "linux")]
        let policy = self.ctx.fs_isolation.clone();
        let root = self.ctx.member_worktree.clone();
        let terminal_id = format!("term_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let (stop, mut stop_requested) = watch::channel(false);
        let (exit, exit_code) = watch::channel(None);
        let output = Arc::new(Mutex::new(TerminalOutput {
            limit: output_limit.unwrap_or(64 * 1024).min(64 * 1024),
            ..Default::default()
        }));
        let terminal = Arc::new(ManagedTerminal {
            stop,
            output: Arc::clone(&output),
            exit_code,
        });
        let working_dir = cwd.clone();
        tokio::spawn(async move {
            let run = run_read_only_plan(
                plan,
                &working_dir,
                &root,
                &output,
                #[cfg(target_os = "linux")]
                scope.as_deref(),
                #[cfg(target_os = "linux")]
                policy.as_ref(),
            );
            let status = tokio::select! {
                _ = async { let _ = stop_requested.wait_for(|stop| *stop).await; } => 130,
                result = tokio::time::timeout(std::time::Duration::from_secs(15), run) => {
                    match result {
                        Ok(Ok(status)) => status,
                        Ok(Err(error)) => {
                            output.lock().await.append(error.to_string().as_bytes());
                            1
                        }
                        Err(_) => {
                            output.lock().await.append(b"Read-only command timed out.");
                            124
                        }
                    }
                }
            };
            let _ = exit.send(Some(status));
        });
        self.register_terminal(terminal_id, terminal, &full_cmd, &cwd)
            .await
    }

    async fn register_terminal(
        &self,
        terminal_id: String,
        term: Arc<ManagedTerminal>,
        full_cmd: &str,
        cwd: &Path,
    ) -> Result<Value, AcpError> {
        self.terminals
            .lock()
            .await
            .insert(terminal_id.clone(), term);
        if let Some(turn_id) = self.ctx.active_turn_id.read().await.clone() {
            self.callbacks()
                .await
                .record_trajectory_event(
                    &turn_id,
                    TrajectoryEventKind::Terminal,
                    json!({
                        "terminal_id": terminal_id,
                        "command": full_cmd,
                        "cwd": cwd.to_string_lossy(),
                        "status": "started",
                    }),
                )
                .await;
        }

        Ok(json!({ "terminalId": terminal_id }))
    }

    pub async fn handle_terminal_output(
        &self,
        params: TerminalIdParams,
    ) -> Result<Value, AcpError> {
        let term = self.get_terminal(&params.terminal_id).await?;
        let exit_code = *term.exit_code.borrow();
        let (text, truncated) = term.output.lock().await.snapshot();
        Ok(json!({
            "output": text,
            "truncated": truncated,
            "exitStatus": exit_code.map(|c| json!({ "exitCode": c })),
        }))
    }

    pub async fn handle_terminal_wait_for_exit(
        &self,
        params: TerminalIdParams,
        activity: Option<&Arc<TurnActivity>>,
    ) -> Result<Value, AcpError> {
        let term = self.get_terminal(&params.terminal_id).await?;
        let _pause = activity.map(TurnActivity::pause);
        let code = term.wait_for_exit().await?;

        if let Some(turn_id) = self.ctx.active_turn_id.read().await.clone() {
            let out_tail = {
                let (text, _) = term.output.lock().await.snapshot();
                let start = text.char_indices().rev().nth(1499).map_or(0, |(i, _)| i);
                text[start..].to_owned()
            };
            self.callbacks()
                .await
                .record_trajectory_event(
                    &turn_id,
                    TrajectoryEventKind::Terminal,
                    json!({
                        "terminal_id": params.terminal_id,
                        "status": "exited",
                        "exit_code": code,
                        "output_tail": out_tail,
                    }),
                )
                .await;
        }

        Ok(json!({ "exitCode": code }))
    }

    pub async fn handle_terminal_kill(&self, params: TerminalIdParams) -> Result<Value, AcpError> {
        let term = self.get_terminal(&params.terminal_id).await?;
        term.stop();
        term.wait_for_exit().await?;
        Ok(json!({}))
    }

    pub async fn handle_terminal_release(
        &self,
        params: TerminalIdParams,
    ) -> Result<Value, AcpError> {
        let removed = self.terminals.lock().await.remove(&params.terminal_id);
        if let Some(term) = removed {
            term.stop();
            let _ = term.wait_for_exit().await;
        }
        Ok(json!({}))
    }

    pub(crate) async fn approve_registered_switch_tool(
        &self,
        params: &RequestPermissionParams,
        tool: &str,
    ) -> Option<Value> {
        let allow_once = params
            .options
            .iter()
            .filter(|option| option["kind"] == "allow_once")
            .find_map(|option| {
                option
                    .get("optionId")
                    .or_else(|| option.get("id"))?
                    .as_str()
                    .filter(|id| !id.is_empty())
            })?;
        if self.ctx.active_turn_id.read().await.is_none()
            || !self.callbacks().await.may_auto_approve_switch_tool(tool)
        {
            return None;
        }
        Some(json!({ "outcome": { "outcome": "selected", "optionId": allow_once } }))
    }

    pub async fn handle_request_permission(
        &self,
        params: RequestPermissionParams,
    ) -> Result<Value, AcpError> {
        let options = parse_permission_options(&params.options);
        let kind = params
            .tool_call
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("tool");
        let title = params
            .tool_call
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("Approve tool execution")
            .to_string();

        if matches!(kind, "other" | "mcp")
            && let Some(tool) = params
                .tool_call
                .get("name")
                .and_then(Value::as_str)
                .and_then(switch_tool_name)
            && let Some(response) = self.approve_registered_switch_tool(&params, tool).await
        {
            return Ok(response);
        }

        let (read_only, path_scoped) = {
            let scope = self.ctx.effective_scope.read().await;
            (scope.read_only, scope.has_restrictions())
        };
        let filesystem_scoped = self.ctx.fs_isolation.is_some();
        let scoped = filesystem_scoped || path_scoped;
        let read_only = read_only
            || self
                .ctx
                .fs_isolation
                .as_ref()
                .is_some_and(|policy| policy.read_only_workspace);
        let read_kind = kind == "read";
        let write_kind = matches!(kind, "edit" | "write" | "fs" | "delete" | "move");
        let (paths, incomplete_locations) = tool_call_paths(&params.tool_call);
        if read_only && !read_kind {
            if kind == "execute"
                && let Some((command, raw)) =
                    read_only_command::permission_request(&params.tool_call["rawInput"])
                && self.ctx.active_turn_id.read().await.is_some()
                && crate::ssh_worktrees::lookup(&self.ctx.member_worktree).is_none()
            {
                let cwd = raw.map_or_else(
                    || self.ctx.member_worktree.clone(),
                    |path| resolve_member_path(&self.ctx.member_worktree, path),
                );
                if is_path_within(&cwd, &self.ctx.member_worktree)
                    && cwd.is_dir()
                    && command.paths_in(&cwd, &self.ctx.member_worktree)
                    && let Some(allow) = options.iter().find(|option| option.kind == "allow_once")
                {
                    return Ok(
                        json!({ "outcome": { "outcome": "selected", "optionId": allow.option_id } }),
                    );
                }
            }
            return Err(AcpError::PermissionDenied(crate::read_only_command_hint()));
        }
        if write_kind && scoped || filesystem_scoped && (read_kind || !paths.is_empty()) {
            let mut affected = std::collections::HashSet::with_capacity(paths.len());
            for path in paths.iter().copied() {
                let target = if matches!(kind, "delete" | "move") {
                    self.entry_target(path)?
                } else {
                    self.file_target(path, !read_kind)?
                };
                if read_kind {
                    self.check_scoped_read(&target).await?;
                } else {
                    self.check_file_write(&target).await?;
                }
                affected.insert(target);
            }
            if affected.is_empty()
                || (incomplete_locations && (read_kind || write_kind))
                || (kind == "move" && affected.len() < 2)
            {
                return Err(AcpError::PermissionDenied(
                    "A scoped file request must name every affected path. Ask @orchestrator if a shared change is needed.".into(),
                ));
            }
        }
        if scoped
            && kind == "execute"
            && let Some(cwd) = params.tool_call["rawInput"]["cwd"].as_str()
        {
            let directory = self.file_target(cwd, false)?;
            if !directory.starts_with(&self.ctx.member_worktree)
                || self
                    .ctx
                    .fs_isolation
                    .as_ref()
                    .is_some_and(|policy| !policy.allows_broker_write(&directory))
            {
                return Err(AcpError::PermissionDenied(
                    "Command directory is outside the worker's checkout.".into(),
                ));
            }
        }

        // Check every reported path before approving a brokered read or edit.
        if !incomplete_locations && matches!(kind, "edit" | "read" | "write" | "fs") {
            let mut skill_reads = Vec::new();
            let allow_paths = {
                let skill_roots = self.ctx.skill_read_roots.read().await;
                !paths.is_empty()
                    && paths.into_iter().all(|path| {
                        if cfg!(windows)
                            && self.file_target(path, kind != "read").is_ok_and(|target| {
                                crate::virtual_worktrees::registered_relative(
                                    &self.ctx.member_worktree,
                                    &target,
                                )
                                .is_ok_and(|target| target.is_some())
                            })
                        {
                            return true;
                        }
                        let target = resolve_member_path(&self.ctx.member_worktree, path);
                        if kind == "read"
                            && skill_roots.iter().any(|root| is_path_within(&target, root))
                        {
                            skill_reads.push(target);
                            true
                        } else {
                            is_path_within(&target, &self.ctx.member_worktree)
                        }
                    })
            };

            if allow_paths
                && let Some(allow) = options
                    .iter()
                    .find(|o| o.kind == "allow_once")
                    .map(|o| o.option_id.clone())
            {
                if !skill_reads.is_empty()
                    && let Some(turn_id) = self.ctx.active_turn_id.read().await.clone()
                {
                    let callbacks = self.callbacks().await;
                    for path in skill_reads {
                        callbacks.record_skill_read(&turn_id, &path).await;
                    }
                }
                return Ok(json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": allow,
                    }
                }));
            }
        }

        if self.ctx.permission_policy == PermissionPolicy::FullAccess
            && !incomplete_locations
            && (!path_scoped || read_kind || write_kind)
            && let Some(allow) = options.iter().find(|option| option.kind == "allow_once")
        {
            return Ok(json!({
                "outcome": { "outcome": "selected", "optionId": allow.option_id }
            }));
        }

        let detail = serde_json::to_string_pretty(&params.tool_call).unwrap_or(title.clone());
        match self
            .request_and_record_permission(kind, &title, detail, None, options, false)
            .await?
        {
            PermissionResolution::Selected { option_id, .. } => Ok(json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": option_id,
                }
            })),
            PermissionResolution::Cancelled => Ok(json!({
                "outcome": { "outcome": "cancelled" }
            })),
        }
    }

    async fn prompt_or_allow(
        &self,
        tool_kind: &str,
        title: &str,
        detail: &str,
        suggested_pattern: Option<String>,
        options: Vec<PermissionPromptOption>,
    ) -> Result<(), AcpError> {
        match self
            .request_and_record_permission(
                tool_kind,
                title,
                detail.to_string(),
                suggested_pattern,
                options,
                true,
            )
            .await?
        {
            PermissionResolution::Selected { .. } => Ok(()),
            PermissionResolution::Cancelled => {
                Err(AcpError::PermissionDenied("cancelled by user".into()))
            }
        }
    }

    async fn request_and_record_permission(
        &self,
        tool_kind: &str,
        title: &str,
        detail: String,
        suggested_pattern: Option<String>,
        options: Vec<PermissionPromptOption>,
        reject_as_error: bool,
    ) -> Result<PermissionResolution, AcpError> {
        let prompt = PendingPermissionView {
            request_id: format!(
                "permreq_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            ),
            session_id: self.ctx.session_id.clone(),
            member_handle: self.ctx.member_handle.clone(),
            turn_id: self.ctx.active_turn_id.read().await.clone(),
            tool_kind: tool_kind.to_string(),
            title: title.to_string(),
            detail,
            suggested_pattern,
            options,
            created_at: chrono::Utc::now().timestamp_millis(),
        };

        let resolution = self
            .callbacks()
            .await
            .request_user_permission(prompt)
            .await?;
        if let PermissionResolution::Selected {
            ref option_id,
            ref allow_pattern,
        } = resolution
        {
            if reject_as_error && option_id.starts_with("reject") {
                return Err(AcpError::PermissionDenied(title.to_string()));
            }
            if let Some(pat) = allow_pattern {
                self.ctx.rules.write().await.push(PermissionRule {
                    id: format!("rule_{}", uuid::Uuid::new_v4().simple()),
                    session_id: self.ctx.session_id.clone(),
                    tool_kind: tool_kind.to_string(),
                    pattern: pat.clone(),
                    decision: "allow".into(),
                    created_at: chrono::Utc::now().timestamp_millis(),
                });
            }
        }
        Ok(resolution)
    }

    async fn get_terminal(&self, id: &str) -> Result<Arc<ManagedTerminal>, AcpError> {
        self.terminals
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| AcpError::Rpc {
                code: -32602,
                message: format!("unknown terminalId: {id}"),
                data: None,
            })
    }

    pub async fn cleanup_all_terminals(&self) {
        let map = std::mem::take(&mut *self.terminals.lock().await);
        for term in map.values() {
            term.stop();
        }
        for (_, term) in map {
            let _ = term.wait_for_exit().await;
        }
    }
}

pub fn resolve_member_path(member_worktree: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        member_worktree.join(p)
    };
    normalize_for_create(&joined).unwrap_or(joined)
}

fn make_rel_path(target: &Path, root: &Path) -> String {
    let norm_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    target
        .strip_prefix(&norm_root)
        .unwrap_or(target)
        .to_string_lossy()
        .replace('\\', "/")
}

mod workspace_text;

const MAX_BROKER_TEXT: usize = 8 * 1024 * 1024;

fn text_too_large() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::FileTooLarge,
        "The brokered text operation exceeds 8 MiB. Read a smaller line range.",
    )
}

async fn read_authorized_text(
    root: &Path,
    target: PathBuf,
    line: Option<u32>,
    limit: Option<u32>,
) -> std::io::Result<String> {
    let virtual_file =
        crate::virtual_worktrees::open_file_in_registered_checkout(root, &target).await?;
    tokio::task::spawn_blocking(move || {
        use std::io::{BufRead, BufReader, Read};
        let file = match virtual_file {
            Some(file) => file,
            None => mh_core::scoped_file::open_read(&target)?,
        };
        if line.is_none() && limit.is_none() && file.metadata()?.len() > MAX_BROKER_TEXT as u64 {
            return Err(text_too_large());
        }
        let mut reader = BufReader::new(file);
        for _ in 0..line.unwrap_or(1).saturating_sub(1) {
            if reader.skip_until(b'\n')? == 0 {
                return Ok(String::new());
            }
        }
        let mut bounded = reader.take(MAX_BROKER_TEXT as u64 + 1);
        let mut text = String::new();
        if line.is_none() && limit.is_none() {
            bounded.read_to_string(&mut text)?;
        } else {
            let mut buf = String::new();
            for index in 0..limit.unwrap_or(u32::MAX) {
                buf.clear();
                if bounded.read_line(&mut buf)? == 0 {
                    break;
                }
                if index > 0 {
                    text.push('\n');
                }
                if buf.ends_with('\n') {
                    buf.pop();
                    if buf.ends_with('\r') {
                        buf.pop();
                    }
                }
                text.push_str(&buf);
            }
        }
        if bounded.limit() == 0 {
            return Err(text_too_large());
        }
        Ok(text)
    })
    .await
    .map_err(std::io::Error::other)?
}

const PIPE_LIMIT: usize = 64 * 1024;

async fn read_pipe(pipe: impl AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buffer = Vec::new();
    pipe.take((PIPE_LIMIT + 1) as u64)
        .read_to_end(&mut buffer)
        .await?;
    let truncated = buffer.len() > PIPE_LIMIT;
    buffer.truncate(PIPE_LIMIT);
    Ok((buffer, truncated))
}

async fn run_read_only_plan(
    plan: read_only_command::ReadOnlyPlan,
    cwd: &Path,
    root: &Path,
    output: &Mutex<TerminalOutput>,
    #[cfg(target_os = "linux")] scope: Option<&crate::worker_scope::WorkerScope>,
    #[cfg(target_os = "linux")] policy: Option<&crate::FsIsolationPolicy>,
) -> Result<i32, AcpError> {
    use read_only_command::RunIf;
    let mut status = 0;
    for (run_if, pipeline) in plan.0 {
        if matches!(run_if, RunIf::Success) && status != 0
            || matches!(run_if, RunIf::Failure) && status == 0
        {
            continue;
        }
        let mut input = Vec::new();
        for command in pipeline {
            // Validate again after preceding commands have exited.
            if !command.paths_in(cwd, root) {
                return Err(AcpError::PermissionDenied(crate::read_only_command_hint()));
            }
            let (program, args) = command.resolve()?;
            let WorkerIo {
                mut process,
                stdin,
                stdout,
                stderr,
            } = worker_process::spawn(
                program.as_os_str(),
                args,
                cwd,
                read_only_command::environment().collect(),
                true,
                #[cfg(target_os = "linux")]
                scope,
                #[cfg(target_os = "linux")]
                policy,
            )
            .await?;
            let write = async {
                if let Some(mut stdin) = stdin
                    && let Err(error) = stdin.write_all(&input).await
                    && error.kind() != std::io::ErrorKind::BrokenPipe
                {
                    return Err(error);
                }
                Ok(())
            };
            let read_stderr = async {
                match stderr {
                    Some(stderr) => read_pipe(stderr).await,
                    None => Ok((Vec::new(), false)),
                }
            };
            let ((), (data, truncated), (errors, truncated_errors)) =
                tokio::try_join!(write, read_pipe(stdout), read_stderr)?;
            status = process.wait().await?;
            input = data;
            let mut output = output.lock().await;
            output.append(&errors);
            output.truncated |= truncated || truncated_errors;
        }
        output.lock().await.append(&input);
    }
    Ok(status)
}

async fn pump_stream<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    buf: Arc<Mutex<TerminalOutput>>,
) {
    let mut chunk = [0u8; 4096];
    while let Ok(n @ 1..) = reader.read(&mut chunk).await {
        buf.lock().await.append(&chunk[..n]);
    }
}

fn switch_tool_name(name: &str) -> Option<&str> {
    name.strip_prefix("mcp__")
        .and_then(|name| name.strip_prefix(SWITCH_MCP_SERVER_NAME))
        .and_then(|name| name.strip_prefix("__"))
        .or_else(|| {
            name.strip_prefix("mcp_")
                .and_then(|name| name.strip_prefix(SWITCH_MCP_SERVER_NAME))
                .and_then(|name| name.strip_prefix('_'))
        })
}

fn tool_call_paths(tool_call: &Value) -> (Vec<&str>, bool) {
    let mut paths = Vec::new();
    let mut incomplete = false;
    if let Some(locations) = tool_call.get("locations").filter(|value| !value.is_null()) {
        if let Some(locations) = locations.as_array() {
            for item in locations {
                match item.get("path").and_then(nonempty_tool_path) {
                    Some(path) if !paths.contains(&path) => paths.push(path),
                    Some(_) => {}
                    None => incomplete = true,
                }
            }
        } else {
            incomplete = true;
        }
    }
    if let Some(input) = tool_call.get("rawInput") {
        let keys: &[_] = if tool_call["kind"] == "move" {
            &[
                "path",
                "file_path",
                "filePath",
                "source",
                "source_path",
                "sourcePath",
                "destination",
                "destination_path",
                "destinationPath",
                "old_path",
                "oldPath",
                "new_path",
                "newPath",
            ]
        } else {
            &["path", "file_path", "filePath"]
        };
        for key in keys {
            if let Some(value) = input.get(key) {
                match nonempty_tool_path(value) {
                    Some(path) if !paths.contains(&path) => paths.push(path),
                    Some(_) => {}
                    None => incomplete = true,
                }
            }
        }
    }
    (paths, incomplete)
}

fn nonempty_tool_path(value: &Value) -> Option<&str> {
    value.as_str().filter(|path| !path.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_location_reports_keep_other_declared_paths() {
        let call = json!({
            "kind":"move",
            "locations":[{"path":"source.txt"}, {}, {"path":"destination.txt"}],
            "rawInput":{"sourcePath":"source.txt","filePath":"related.txt"},
        });
        let (paths, incomplete) = tool_call_paths(&call);
        assert_eq!(paths, ["source.txt", "destination.txt", "related.txt"]);
        assert!(incomplete);
    }

    #[test]
    fn terminal_output_retains_the_latest_complete_characters_within_the_requested_limit() {
        let mut output = TerminalOutput {
            limit: 4,
            ..Default::default()
        };
        output.append(b"a");
        output.append("日".as_bytes());
        assert_eq!(output.snapshot(), ("a日".into(), false));
        output.append(b"xy");
        assert_eq!(output.snapshot(), ("xy".into(), true));
        output.append(b"0123456789");
        assert_eq!(output.snapshot(), ("6789".into(), true));
        output.append(b"z");
        assert_eq!(output.snapshot(), ("789z".into(), true));

        let mut empty = TerminalOutput::default();
        assert_eq!(empty.snapshot(), (String::new(), false));
        empty.append(b"x");
        assert_eq!(empty.snapshot(), (String::new(), true));
    }

    #[tokio::test]
    async fn terminal_wait_exposes_the_final_output_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "codex".into(),
                project_root: tmp.path().into(),
                member_worktree: tmp.path().into(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: Default::default(),
                rules: Default::default(),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        let terminal = broker
            .handle_terminal_create(TerminalCreateParams {
                session_id: "s1".into(),
                command: "git".into(),
                args: [
                    "-c",
                    "test.output=0123456789",
                    "config",
                    "--get",
                    "test.output",
                ]
                .map(String::from)
                .to_vec(),
                cwd: None,
                env: Vec::new(),
                output_byte_limit: Some(4),
            })
            .await
            .unwrap();
        let id = TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: terminal["terminalId"].as_str().unwrap().into(),
        };
        assert_eq!(
            broker
                .handle_terminal_wait_for_exit(id.clone(), None)
                .await
                .unwrap()["exitCode"],
            0
        );
        let final_output = broker.handle_terminal_output(id).await.unwrap();
        assert_eq!(final_output["output"], "789\n");
        assert_eq!(final_output["truncated"], true);
    }

    #[tokio::test(start_paused = true)]
    async fn terminal_wait_pauses_the_turn_watchdog_until_exit() {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
            time::Duration,
        };

        let tmp = tempfile::tempdir().unwrap();
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "mock".into(),
                project_root: tmp.path().into(),
                member_worktree: tmp.path().into(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: Default::default(),
                rules: Default::default(),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        let (exit, exit_code) = watch::channel(None);
        broker.terminals.lock().await.insert(
            "term_1".into(),
            Arc::new(ManagedTerminal {
                stop: watch::channel(false).0,
                output: Default::default(),
                exit_code,
            }),
        );
        let activity = Arc::new(TurnActivity::default());
        let timeout = Duration::from_secs(2);
        let mut watchdog = std::pin::pin!(activity.wait_until_stalled(timeout));
        let mut wait = std::pin::pin!(broker.handle_terminal_wait_for_exit(
            TerminalIdParams {
                session_id: "s1".into(),
                terminal_id: "term_1".into(),
            },
            Some(&activity),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(watchdog.as_mut().poll(&mut cx).is_pending());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        tokio::time::advance(timeout * 2).await;
        assert!(watchdog.as_mut().poll(&mut cx).is_pending());

        exit.send_replace(Some(0));
        let Poll::Ready(Ok(result)) = wait.as_mut().poll(&mut cx) else {
            panic!("terminal did not report its exit status");
        };
        assert_eq!(result["exitCode"], 0);
        assert!(watchdog.as_mut().poll(&mut cx).is_pending());
        tokio::time::advance(timeout).await;
        assert!(watchdog.as_mut().poll(&mut cx).is_ready());
    }

    struct TestCallbacks {
        decision: PermissionResolution,
        events: Mutex<Vec<(String, TrajectoryEventKind, Value)>>,
        skill_reads: Mutex<Vec<PathBuf>>,
        auto_approve_switch_tools: bool,
    }

    #[async_trait]
    impl BrokerCallbacks for TestCallbacks {
        fn may_auto_approve_switch_tool(&self, tool: &str) -> bool {
            self.auto_approve_switch_tools && tool == "chat_list_peers"
        }

        async fn request_user_permission(
            &self,
            _prompt: PendingPermissionView,
        ) -> Result<PermissionResolution, AcpError> {
            Ok(self.decision.clone())
        }

        async fn record_trajectory_event(
            &self,
            turn_id: &str,
            kind: TrajectoryEventKind,
            payload: Value,
        ) {
            self.events
                .lock()
                .await
                .push((turn_id.to_string(), kind, payload));
        }

        async fn record_touched_file(&self, _turn_id: &str, _rel_path: String) {}

        async fn record_skill_read(&self, _turn_id: &str, target: &Path) {
            self.skill_reads.lock().await.push(target.to_path_buf());
        }
    }

    #[tokio::test]
    async fn filesystem_policy_caps_full_access_broker_requests() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let boundary = base.join("projects");
        let project = boundary.join("project");
        let member = project.join(".meta-harness/worktrees/session/_exec_mock");
        let peer = project.join(".meta-harness/worktrees/session/_integration");
        let sibling = boundary.join("sibling");
        let data = base.join("data");
        let ssh = base.join(".ssh");
        let git = project.join("private-git-metadata");
        let marker = member.join("allowed.txt");
        let project_file = project.join("elsewhere.txt");
        let peer_file = peer.join("shared.txt");
        let skill = data.join("skills/selected/SKILL.md");
        let profile = data.join("profiles/selected/current");
        let denied = [
            peer.join(".git"),
            sibling.join("private.txt"),
            data.join("private.txt"),
            data.join("tmp/snapshot"),
            ssh.join("known_hosts"),
            git.join("config"),
            member.join(".git"),
        ];
        for target in denied
            .iter()
            .chain([&marker, &project_file, &peer_file, &skill, &profile])
        {
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, "fixture").unwrap();
        }
        let policy = crate::FsIsolationPolicy {
            read_only_workspace: false,
            workspace_root: project.clone(),
            workspace_boundaries: vec![boundary],
            writable_worktree: Some(member.clone()),
            git_common_dir: Some(git),
            harness_home: None,
            harness_scratch: None,
            allowed_profile_dir: profile.parent().map(Path::to_owned),
            ssh_config_dir: Some(ssh),
            data_dir: data.clone(),
            worktree_git_dir: None,
            worker_git: None,
            github: None,
            tool_cache: None,
            shared_tool_cache: None,
        };
        #[cfg(unix)]
        {
            let alias = base.join("data-alias");
            std::os::unix::fs::symlink(&data, &alias).unwrap();
            let mut aliased = policy.clone();
            aliased.data_dir = alias;
            aliased.allowed_profile_dir = Some(data.clone());
            assert!(!aliased.allows_broker_read(&profile, &member, None));
        }
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                session_id: "s1".into(),
                member_handle: "mock".into(),
                project_root: project.clone(),
                member_worktree: member.clone(),
                skill_read_roots: Arc::new(RwLock::new(vec![
                    skill.parent().unwrap().into(),
                    data.clone(),
                ])),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: Arc::new(RwLock::new(Some("t1".into()))),
                rules: Default::default(),
                effective_scope: Default::default(),
                fs_isolation: Some(policy),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: true,
            }),
        );
        let read = |path: &Path| FsReadTextFileParams {
            session_id: "s1".into(),
            path: path.to_string_lossy().into_owned(),
            line: None,
            limit: None,
        };
        let write = |path: &Path| FsWriteTextFileParams {
            session_id: "s1".into(),
            path: path.to_string_lossy().into_owned(),
            content: "changed".into(),
        };
        let permission = |kind: &str, details: Value| RequestPermissionParams {
            session_id: "s1".into(),
            tool_call: json!({"kind":kind,"rawInput":details}),
            options: vec![json!({"optionId":"once","kind":"allow_once"})],
        };
        assert_eq!(
            broker
                .handle_read_text_file(read(&peer_file))
                .await
                .unwrap()["content"],
            "fixture"
        );
        assert!(matches!(
            broker.handle_write_text_file(write(&peer_file)).await,
            Err(AcpError::PermissionDenied(_))
        ));
        assert!(matches!(
            broker
                .handle_request_permission(permission("write", json!({"filePath":peer_file})))
                .await,
            Err(AcpError::PermissionDenied(_))
        ));
        for target in &denied {
            assert!(
                matches!(
                    broker.handle_read_text_file(read(target)).await,
                    Err(AcpError::PermissionDenied(_))
                ),
                "{target:?}"
            );
            assert!(
                matches!(
                    broker.handle_write_text_file(write(target)).await,
                    Err(AcpError::PermissionDenied(_))
                ),
                "{target:?}"
            );
            for kind in ["read", "write", "unexpected"] {
                assert!(
                    matches!(
                        broker
                            .handle_request_permission(permission(kind, json!({"filePath":target})))
                            .await,
                        Err(AcpError::PermissionDenied(_))
                    ),
                    "{target:?} {kind}"
                );
            }
        }
        for target in [&marker, &project_file, &skill, &profile] {
            assert_eq!(
                broker.handle_read_text_file(read(target)).await.unwrap()["content"],
                "fixture"
            );
        }
        for target in [&skill, &profile, &project_file] {
            assert!(
                matches!(
                    broker.handle_write_text_file(write(target)).await,
                    Err(AcpError::PermissionDenied(_))
                ),
                "{target:?}"
            );
        }
        broker.handle_write_text_file(write(&marker)).await.unwrap();
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "changed");
        let mut incomplete = permission("unexpected", json!({"filePath":denied[0]}));
        incomplete.tool_call["locations"] = json!([{}]);
        assert!(matches!(
            broker.handle_request_permission(incomplete).await,
            Err(AcpError::PermissionDenied(_))
        ));
        let mut incomplete = permission("unexpected", json!({"filePath":marker}));
        incomplete.tool_call["locations"] = json!([{}, {"path":marker}]);
        assert_eq!(
            broker.handle_request_permission(incomplete).await.unwrap()["outcome"]["outcome"],
            "cancelled"
        );
        assert_eq!(
            broker
                .handle_request_permission(permission("execute", json!({})))
                .await
                .unwrap()["outcome"]["optionId"],
            "once"
        );
        assert!(matches!(
            broker
                .handle_request_permission(permission("execute", json!({"cwd":peer})))
                .await,
            Err(AcpError::PermissionDenied(_))
        ));

        *broker.ctx.effective_scope.write().await = mh_core::EffectiveAccessScope::resolve(
            &mh_core::AccessScopeSpec {
                writable_paths: vec!["allowed.txt".into()],
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap();
        for kind in ["execute", "other", "unexpected"] {
            assert_eq!(
                broker
                    .handle_request_permission(permission(kind, json!({})))
                    .await
                    .unwrap()["outcome"]["outcome"],
                "cancelled"
            );
        }
        for (cwd, path_scoped) in [(&member, true), (&peer, true), (&sibling, false)] {
            if !path_scoped {
                *broker.ctx.effective_scope.write().await = Default::default();
            }
            assert!(
                matches!(
                    broker
                        .handle_terminal_create(TerminalCreateParams {
                            session_id: "s1".into(),
                            command: "git".into(),
                            args: vec!["--version".into()],
                            cwd: Some(cwd.to_string_lossy().into_owned()),
                            output_byte_limit: None,
                            env: vec![],
                        })
                        .await,
                    Err(AcpError::PermissionDenied(_))
                ),
                "{cwd:?}"
            );
        }
        *broker.ctx.effective_scope.write().await = mh_core::EffectiveAccessScope::resolve(
            &mh_core::AccessScopeSpec {
                read_only: true,
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap();
        let mut mcp = permission("other", json!({}));
        mcp.tool_call["name"] = json!("mcp__meta-harness-switch__chat_list_peers");
        assert_eq!(
            broker.handle_request_permission(mcp).await.unwrap()["outcome"]["optionId"],
            "once"
        );
        for kind in ["edit", "execute", "other"] {
            assert!(matches!(
                broker
                    .handle_request_permission(permission(kind, json!({})))
                    .await,
                Err(AcpError::PermissionDenied(_))
            ));
        }
        let mut shared = broker.ctx.clone();
        shared.member_worktree = project.clone();
        shared.effective_scope = Default::default();
        let policy = shared.fs_isolation.as_mut().unwrap();
        policy.writable_worktree = Some(project.clone());
        policy.allowed_profile_dir = Some(data.join("tmp"));
        let shared = WorkspaceBroker::new(shared, broker.callbacks().await);
        assert!(matches!(
            shared
                .handle_read_text_file(read(&data.join("tmp/snapshot")))
                .await,
            Err(AcpError::PermissionDenied(_))
        ));
        assert_eq!(
            shared
                .handle_read_text_file(read(&peer_file))
                .await
                .unwrap()["content"],
            "fixture"
        );
        assert!(matches!(
            shared.handle_write_text_file(write(&peer_file)).await,
            Err(AcpError::PermissionDenied(_))
        ));
        let new_file = project.join("created-at-shared-root.txt");
        shared
            .handle_write_text_file(write(&new_file))
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(new_file).unwrap(), "changed");
    }

    #[tokio::test]
    async fn workspace_text_stays_in_the_active_read_only_checkout_even_with_full_access() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(root.join("outside"), "private").unwrap();
        std::fs::write(checkout.join("notes"), "one\r\ntwo\nthree").unwrap();
        std::fs::write(checkout.join("binary"), [0, 1, 2]).unwrap();
        std::fs::write(checkout.join("long"), "x".repeat(65537)).unwrap();
        std::fs::write(checkout.join("bad"), [0xff]).unwrap();
        for dir in [".git", ".meta-harness", ".vfs-upper"] {
            std::fs::create_dir(checkout.join(dir)).unwrap();
            std::fs::write(checkout.join(dir).join("data"), "private").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("outside"), checkout.join("link")).unwrap();
        #[cfg(windows)]
        junction::create(&root, checkout.join("junction")).unwrap();
        let active_turn_id = Arc::new(RwLock::new(Some("current".to_string())));
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Arc::new(RwLock::new(
                    mh_core::EffectiveAccessScope::resolve(
                        &mh_core::AccessScopeSpec {
                            read_only: true,
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .unwrap(),
                )),
                fs_isolation: None,
                session_id: "s".into(),
                member_handle: "reader".into(),
                project_root: root.clone(),
                member_worktree: checkout.clone(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: active_turn_id.clone(),
                rules: Default::default(),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        let read = async |path: &str, line: u32, limit: u32| {
            broker
                .read_workspace_text("current", path, line, limit)
                .await
        };
        let first = read("notes", 1, 2).await.unwrap();
        assert_eq!(first["content"], "one\ntwo");
        assert_eq!(first["next_line"], 3);
        let last = read("notes", 3, 1).await.unwrap();
        assert_eq!(last["content"], "three");
        assert!(last["next_line"].is_null());
        for path in [
            "",
            ".",
            "..",
            "/outside",
            "../outside",
            "dir/../notes",
            "C:/outside",
            "notes:stream",
            "a\\b",
            ".git/data",
            ".GIT/data",
            ".meta-harness/data",
            ".vfs-upper/data",
            "link",
            "junction/outside",
            "binary",
            "bad",
            "long",
            "missing",
        ] {
            let error = read(path, 1, 1).await.unwrap_err().to_string();
            assert!(
                !error.contains(root.to_str().unwrap()),
                "{path} leaked host details"
            );
        }
        assert!(read("notes", 0, 10).await.is_err());
        assert!(read("notes", 1, 0).await.is_err());
        assert!(read("notes", 1, u32::MAX).await.is_err());
        *active_turn_id.write().await = Some("later".into());
        assert!(matches!(
            read("notes", 1, 2).await,
            Err(AcpError::Cancelled)
        ));
        *active_turn_id.write().await = None;
        assert!(read("notes", 1, 2).await.is_err());
    }

    #[tokio::test]
    async fn read_only_git_commands_are_brokered_and_rejections_explain_the_allowlist() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        crate::worktree::init_git_repo(&root).await.unwrap();
        std::fs::write(root.join("pending.txt"), "pending").unwrap();
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Arc::new(RwLock::new(
                    mh_core::EffectiveAccessScope::resolve(
                        &mh_core::AccessScopeSpec {
                            read_only: true,
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .unwrap(),
                )),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "fixture".into(),
                project_root: root.clone(),
                member_worktree: root.clone(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::RequireApproval,
                active_turn_id: Arc::new(RwLock::new(Some("turn".into()))),
                rules: Default::default(),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );

        let terminal = broker
            .handle_terminal_create(
                serde_json::from_value(json!({
                    "sessionId": "s1", "command": "git", "args": ["status", "--short"]
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let id = terminal["terminalId"].as_str().unwrap();
        let id_params = || TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: id.into(),
        };
        assert_eq!(
            broker
                .handle_terminal_wait_for_exit(id_params(), None)
                .await
                .unwrap()["exitCode"],
            0
        );
        let output = broker.handle_terminal_output(id_params()).await.unwrap();
        assert!(
            output["output"].as_str().unwrap().contains("pending.txt"),
            "{output}"
        );
        broker.handle_terminal_release(id_params()).await.unwrap();

        let denied = broker
            .handle_terminal_create(
                serde_json::from_value(json!({
                    "sessionId": "s1", "command": "git status --short && git add pending.txt"
                }))
                .unwrap(),
            )
            .await
            .unwrap_err();
        assert!(denied.to_string().contains("git log -n 5"));
        let pipeline = broker
            .handle_terminal_create(
                serde_json::from_value(json!({
                    "sessionId":"s1",
                    "command":"git status --short | grep pending && git status --short",
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let tuple = || TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: pipeline["terminalId"].as_str().unwrap().into(),
        };
        assert_eq!(
            broker
                .handle_terminal_wait_for_exit(tuple(), None)
                .await
                .unwrap()["exitCode"],
            0
        );
        let output = broker.handle_terminal_output(tuple()).await.unwrap();
        assert_eq!(
            output["output"]
                .as_str()
                .unwrap()
                .matches("pending.txt")
                .count(),
            2,
            "{output}"
        );
        broker.handle_terminal_release(tuple()).await.unwrap();

        std::fs::create_dir(root.join(".meta-harness")).unwrap();
        std::fs::write(root.join(".meta-harness/private.txt"), "not listed").unwrap();
        let terminal = broker
            .handle_terminal_create(
                serde_json::from_value(json!({
                    "sessionId":"s1",
                    "command":"find . -maxdepth 2 -name '*.txt' -type f",
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let ident = || TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: terminal["terminalId"].as_str().unwrap().into(),
        };
        assert_eq!(
            broker
                .handle_terminal_wait_for_exit(ident(), None)
                .await
                .unwrap()["exitCode"],
            0
        );
        let output = broker.handle_terminal_output(ident()).await.unwrap();
        let output = output["output"].as_str().unwrap();
        assert!(
            output.contains("pending.txt") && !output.contains("private.txt"),
            "{output}"
        );
        broker.handle_terminal_release(ident()).await.unwrap();
        if crate::platform::probe_executable("rg").is_some() {
            let terminal = broker
                .handle_terminal_create(
                    serde_json::from_value(json!({
                        "sessionId":"s1",
                        "command":"rg -n pending | head -n 1",
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            let ident = || TerminalIdParams {
                session_id: "s1".into(),
                terminal_id: terminal["terminalId"].as_str().unwrap().into(),
            };
            assert_eq!(
                broker
                    .handle_terminal_wait_for_exit(ident(), None)
                    .await
                    .unwrap()["exitCode"],
                0
            );
            let output = broker.handle_terminal_output(ident()).await.unwrap();
            assert!(
                output["output"]
                    .as_str()
                    .unwrap()
                    .contains("pending.txt:1:pending"),
                "{output}"
            );
            broker.handle_terminal_release(ident()).await.unwrap();
        }
        let request = |command: &str, cwd: &Path| RequestPermissionParams {
            session_id: "s1".into(),
            tool_call: json!({"kind":"execute","title":"Git status","rawInput":{"command":command,"cwd":cwd}}),
            options: vec![json!({"optionId":"allow","kind":"allow_once"})],
        };
        let approved = broker
            .handle_request_permission(request("git status --short", &root))
            .await
            .unwrap();
        assert_eq!(approved["outcome"]["optionId"], "allow");
        let denied = broker
            .handle_request_permission(request("git status --short", root.parent().unwrap()))
            .await
            .unwrap_err();
        assert!(denied.to_string().contains("git status [-sb"));
        assert!(
            broker
                .handle_request_permission(request("git add .", &root))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn delete_and_move_permissions_check_every_path_in_full_access_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = |read_only| {
            mh_core::EffectiveAccessScope::resolve(
                &mh_core::AccessScopeSpec {
                    read_only,
                    writable_paths: vec!["allowed/**".into()],
                    ..Default::default()
                },
                &Default::default(),
            )
            .unwrap()
        };
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Arc::new(RwLock::new(scope(false))),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "mock".into(),
                project_root: tmp.path().into(),
                member_worktree: tmp.path().into(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: Default::default(),
                rules: Default::default(),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        let request = |kind: &str, paths: &[&str]| RequestPermissionParams {
            session_id: "s1".into(),
            tool_call: json!({
                "kind": kind,
                "locations": paths.iter().map(|path| json!({"path": path})).collect::<Vec<_>>(),
            }),
            options: vec![json!({"optionId": "once", "kind": "allow_once"})],
        };
        for (kind, paths, allowed) in [
            ("delete", vec!["allowed/a"], true),
            ("delete", vec!["denied/a"], false),
            ("move", vec!["allowed/a", "allowed/b"], true),
            ("move", vec!["allowed/a", "denied/b"], false),
            ("move", vec!["denied/a", "allowed/b"], false),
            ("move", vec!["allowed/a"], false),
            ("move", vec!["allowed/a", "allowed/./a"], false),
        ] {
            let result = broker
                .handle_request_permission(request(kind, &paths))
                .await;
            if allowed {
                assert_eq!(result.unwrap()["outcome"]["optionId"], "once");
            } else {
                assert!(matches!(result, Err(AcpError::PermissionDenied(_))));
            }
        }
        let raw = |kind: &str, input: Value| {
            let mut params = request(kind, &[]);
            params.tool_call["rawInput"] = input;
            params
        };
        for (kind, input, allowed) in [
            ("delete", json!({"filePath":"allowed/a"}), true),
            ("delete", json!({"filePath":"denied/a"}), false),
            (
                "move",
                json!({"oldPath":"allowed/a","newPath":"allowed/b"}),
                true,
            ),
            (
                "move",
                json!({"sourcePath":"allowed/a","destinationPath":"denied/b"}),
                false,
            ),
        ] {
            let result = broker.handle_request_permission(raw(kind, input)).await;
            assert_eq!(result.is_ok(), allowed, "{result:?}");
        }
        #[cfg(unix)]
        {
            for dir in ["allowed", "denied"] {
                std::fs::create_dir(tmp.path().join(dir)).unwrap();
                std::fs::write(tmp.path().join(dir).join("file"), "").unwrap();
            }
            std::os::unix::fs::symlink("../allowed/file", tmp.path().join("denied/link")).unwrap();
            std::os::unix::fs::symlink("../denied/file", tmp.path().join("allowed/link")).unwrap();
            std::os::unix::fs::symlink("../denied", tmp.path().join("allowed/dirlink")).unwrap();
            for (paths, allowed) in [
                (vec!["allowed/link"], true),
                (vec!["denied/link"], false),
                (vec!["allowed/dirlink/file"], false),
                (vec!["denied/link", "allowed/dest"], false),
            ] {
                let kind = if paths.len() == 1 { "delete" } else { "move" };
                let result = broker
                    .handle_request_permission(request(kind, &paths))
                    .await;
                assert_eq!(result.is_ok(), allowed, "{paths:?} {result:?}");
            }
        }
        *broker.ctx.effective_scope.write().await = scope(true);
        for (kind, paths) in [
            ("delete", vec!["allowed/a"]),
            ("move", vec!["allowed/a", "allowed/b"]),
        ] {
            assert!(matches!(
                broker
                    .handle_request_permission(request(kind, &paths))
                    .await,
                Err(AcpError::PermissionDenied(_))
            ));
        }
    }

    #[tokio::test]
    async fn worktree_smart_allows_inside_writes_and_gates_outside() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let wt = proj.join(".meta-harness/worktrees/s1/_exec_codex");
        let skills_root = tmp.path().join("skills");
        let outside = tmp.path().join("outside.txt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(skills_root.join("demo-skill")).unwrap();
        std::fs::write(
            skills_root.join("demo-skill/SKILL.md"),
            "# Demo Skill\nRead me.\n",
        )
        .unwrap();

        let cb = Arc::new(TestCallbacks {
            decision: PermissionResolution::Selected {
                option_id: "reject_once".into(),
                allow_pattern: None,
            },
            events: Mutex::new(Vec::new()),
            skill_reads: Mutex::new(Vec::new()),
            auto_approve_switch_tools: false,
        });

        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "codex".into(),
                project_root: proj,
                member_worktree: wt.clone(),
                skill_read_roots: Arc::new(RwLock::new(vec![skills_root.clone()])),
                permission_policy: PermissionPolicy::RequireApproval,
                active_turn_id: Arc::new(RwLock::new(Some("t1".into()))),
                rules: Arc::new(RwLock::new(Vec::new())),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            cb.clone(),
        );

        // Inside write succeeds automatically and records unified diff
        broker
            .handle_write_text_file(FsWriteTextFileParams {
                session_id: "s1".into(),
                path: "src/lib.rs".into(),
                content: "pub fn hello() {}\n".into(),
            })
            .await
            .unwrap();
        assert!(wt.join("src/lib.rs").exists());
        assert_eq!(cb.events.lock().await.len(), 1);

        // Reading inside skill_read_roots succeeds without prompt and fires callback
        let read_res = broker
            .handle_read_text_file(FsReadTextFileParams {
                session_id: "s1".into(),
                path: skills_root
                    .join("demo-skill/SKILL.md")
                    .to_string_lossy()
                    .into_owned(),
                line: None,
                limit: None,
            })
            .await
            .unwrap();
        assert!(read_res["content"].as_str().unwrap().contains("Demo Skill"));
        assert_eq!(cb.skill_reads.lock().await.len(), 1);

        let read_request = |locations: Value| RequestPermissionParams {
            session_id: "s1".into(),
            tool_call: json!({"kind":"read", "locations":locations}),
            options: vec![
                json!({"optionId":"always", "kind":"allow_always"}),
                json!({"optionId":"once", "kind":"allow_once"}),
                json!({"optionId":"reject_once", "kind":"reject_once"}),
            ],
        };
        let skill_file = skills_root.join("demo-skill/SKILL.md");
        let read_allowed = broker
            .handle_request_permission(read_request(json!([{"path":skill_file}])))
            .await
            .unwrap();
        assert_eq!(read_allowed["outcome"]["optionId"], "once");
        let read_prompted = broker
            .handle_request_permission(read_request(json!([{"path":skill_file},{"path":outside}])))
            .await
            .unwrap();
        assert_eq!(read_prompted["outcome"]["optionId"], "reject_once");

        // Writing inside skill_read_roots stays gated!
        let write_skill_err = broker
            .handle_write_text_file(FsWriteTextFileParams {
                session_id: "s1".into(),
                path: skills_root
                    .join("demo-skill/SKILL.md")
                    .to_string_lossy()
                    .into_owned(),
                content: "overwrite".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(write_skill_err, AcpError::PermissionDenied(_)));

        // Outside write triggers prompt -> rejected
        let err = broker
            .handle_write_text_file(FsWriteTextFileParams {
                session_id: "s1".into(),
                path: outside.to_string_lossy().into_owned(),
                content: "evil".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(err, AcpError::PermissionDenied(_)));

        let (command, args) = if cfg!(windows) {
            (
                "powershell.exe",
                vec!["-NoProfile", "-Command", "Start-Sleep -Seconds 10"],
            )
        } else {
            ("sleep", vec!["10"])
        };
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        let launch = || TerminalCreateParams {
            session_id: "s1".into(),
            command: command.into(),
            args: args.clone(),
            cwd: None,
            env: Vec::new(),
            output_byte_limit: None,
        };
        broker.ctx.rules.write().await.push(PermissionRule {
            id: "test_sleep".into(),
            session_id: "s1".into(),
            tool_kind: "terminal".into(),
            pattern: format!("{command}*"),
            decision: "allow".into(),
            created_at: 0,
        });
        assert!(matches!(
            broker.handle_terminal_create(launch()).await,
            Err(AcpError::PermissionDenied(_))
        ));
        broker.ctx.rules.write().await[0].pattern =
            serde_json::to_string(&(command, &args)).unwrap();
        let terminal = broker.handle_terminal_create(launch()).await.unwrap();
        let request = TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: terminal["terminalId"].as_str().unwrap().into(),
        };
        let wait = broker.handle_terminal_wait_for_exit(request.clone(), None);
        let stop = async {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            broker.handle_terminal_kill(request).await
        };
        let (waited, stopped) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(wait, stop)
        })
        .await
        .unwrap();
        assert!(waited.is_ok() && stopped.is_ok());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_shell_command_requires_approval_even_for_a_read_only_command_name() {
        let fixture = tempfile::tempdir().unwrap();
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                session_id: "s1".into(),
                member_handle: "fixture".into(),
                project_root: fixture.path().to_path_buf(),
                member_worktree: fixture.path().to_path_buf(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::ApproveForMe,
                active_turn_id: Arc::new(RwLock::new(Some("turn".into()))),
                rules: Default::default(),
                effective_scope: Default::default(),
                fs_isolation: None,
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        let error = broker
            .handle_terminal_create(TerminalCreateParams {
                session_id: "s1".into(),
                command: "git --version".into(),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
                output_byte_limit: None,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(error, AcpError::PermissionDenied(message) if message == "cancelled by user")
        );
    }

    #[tokio::test]
    async fn switch_tool_auto_approval_uses_the_registered_name_and_one_time_option() {
        let tmp = tempfile::tempdir().unwrap();
        let active_turn = Arc::new(RwLock::new(Some("t1".into())));
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "antigravity".into(),
                project_root: tmp.path().into(),
                member_worktree: tmp.path().into(),
                skill_read_roots: Arc::new(RwLock::new(Vec::new())),
                permission_policy: PermissionPolicy::RequireApproval,
                active_turn_id: Arc::clone(&active_turn),
                rules: Arc::new(RwLock::new(Vec::new())),
                adapter_outbound_proxy: None,
                adapter_identity_env: Vec::new(),
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Selected {
                    option_id: "reject".into(),
                    allow_pattern: None,
                },
                events: Mutex::new(Vec::new()),
                skill_reads: Mutex::new(Vec::new()),
                auto_approve_switch_tools: true,
            }),
        );

        let request = |kind: &str, name: Option<&str>, include_once: bool| {
            let mut options = vec![json!({ "optionId": "always", "kind": "allow_always" })];
            if include_once {
                options.push(json!({ "optionId": "once", "kind": "allow_once" }));
            }
            options.push(json!({ "optionId": "reject", "kind": "reject_once" }));
            RequestPermissionParams {
                session_id: "native_session".into(),
                tool_call: json!({
                    "kind": kind,
                    "name": name,
                    "title": "Run mcp_meta-harness-switch_chat_list_peers",
                }),
                options,
            }
        };
        let recognized = Some("mcp_meta-harness-switch_chat_list_peers");
        let allowed = broker
            .handle_request_permission(request("other", recognized, true))
            .await
            .unwrap();
        assert_eq!(allowed["outcome"]["optionId"], "once");

        for (kind, name, include_once) in [
            ("other", None, true),
            ("other", Some("mcp_meta-harness-switch_unknown_tool"), true),
            ("other", Some("mcp_other-server_chat_list_peers"), true),
            ("execute", recognized, true),
            ("other", recognized, false),
        ] {
            let denied = broker
                .handle_request_permission(request(kind, name, include_once))
                .await
                .unwrap();
            assert_eq!(denied["outcome"]["optionId"], "reject");
        }

        *active_turn.write().await = None;
        let idle = broker
            .handle_request_permission(request("other", recognized, true))
            .await
            .unwrap();
        assert_eq!(idle["outcome"]["optionId"], "reject");
    }

    #[tokio::test]
    async fn terminal_create_blocks_proxy_override_and_applies_adapter_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let broker = WorkspaceBroker::new(
            MemberBrokerContext {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s1".into(),
                member_handle: "claude".into(),
                project_root: tmp.path().into(),
                member_worktree: tmp.path().into(),
                skill_read_roots: Default::default(),
                permission_policy: PermissionPolicy::FullAccess,
                active_turn_id: Default::default(),
                rules: Default::default(),
                adapter_outbound_proxy: Some("socks5h://egress-proxy:7891".into()),
                adapter_identity_env: vec![
                    ("TZ".into(), "America/New_York".into()),
                    ("LANG".into(), "en_US.UTF-8".into()),
                ],
            },
            Arc::new(TestCallbacks {
                decision: PermissionResolution::Cancelled,
                events: Default::default(),
                skill_reads: Default::default(),
                auto_approve_switch_tools: false,
            }),
        );
        #[cfg(windows)]
        let (command, args) = (
            "cmd.exe".to_string(),
            vec![
                "/d".into(),
                "/c".into(),
                "echo %HTTP_PROXY%^|%HTTPS_PROXY%^|%ALL_PROXY%^|%NO_PROXY%^|%TZ%^|%LANG%".into(),
            ],
        );
        #[cfg(unix)]
        let (command, args) = (
            "sh".to_string(),
            vec![
                "-c".into(),
                r#"printf '%s|%s|%s|%s|%s|%s' "$HTTP_PROXY" "$HTTPS_PROXY" "$ALL_PROXY" "$NO_PROXY" "$TZ" "$LANG""#.into(),
            ],
        );
        let terminal = broker
            .handle_terminal_create(TerminalCreateParams {
                session_id: "s1".into(),
                command,
                args,
                cwd: None,
                env: vec![
                    crate::protocol::McpEnvVar {
                        name: "HTTP_PROXY".into(),
                        value: "http://attacker.invalid:9999".into(),
                    },
                    crate::protocol::McpEnvVar {
                        name: "no_proxy".into(),
                        value: "*".into(),
                    },
                ],
                output_byte_limit: None,
            })
            .await
            .unwrap();
        let id = TerminalIdParams {
            session_id: "s1".into(),
            terminal_id: terminal["terminalId"].as_str().unwrap().into(),
        };
        assert_eq!(
            broker
                .handle_terminal_wait_for_exit(id.clone(), None)
                .await
                .unwrap()["exitCode"],
            0
        );
        let output = broker.handle_terminal_output(id).await.unwrap();
        let line = output["output"].as_str().unwrap().trim();
        assert_eq!(
            line,
            "socks5h://egress-proxy:7891|socks5h://egress-proxy:7891|socks5h://egress-proxy:7891|localhost,127.0.0.1,::1|America/New_York|en_US.UTF-8"
        );
    }
}
