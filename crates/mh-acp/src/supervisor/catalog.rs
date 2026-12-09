use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mh_core::{
    AdapterConfig, AdapterModelCatalog, AppPaths, ConfigOptionChoice, DiscoveredConfigOption,
    ModelChoiceDetail, PermissionPolicy,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::RwLock;
use tracing::warn;

use crate::AcpError;
use crate::broker::MemberBrokerContext;
use crate::client::{AcpClient, find_option_by_category_or_id};
use crate::platform::ProcessTreeGuard;

use super::{
    AcpSupervisor, AgyProfileAuth, CachedCatalog, EphemeralCallbacks, codex_app_server_command,
    read_rpc_result, resolve_adapter_command,
};

pub struct RemoteCatalogProbe<'a> {
    pub workspace_root: &'a Path,
    pub worker_executable: &'a Path,
}

impl AcpSupervisor {
    /// Resolves and caches model choices for the selected harness profile.
    pub async fn resolve_adapter_catalog(
        &self,
        adapter_id: &str,
        adapter: &AdapterConfig,
        refresh: bool,
        paths: &AppPaths,
        remote: Option<RemoteCatalogProbe<'_>>,
    ) -> AdapterModelCatalog {
        {
            let cache = self.catalog_cache.lock().await;
            if !refresh
                && let Some(entry) = cache.get(adapter_id)
                && entry.is_current(adapter)
            {
                return entry.catalog.clone();
            }
        }

        let mut catalog = builtin_adapter_catalog(adapter_id);
        let mut agy_auth = None;
        let mut retry_soon = false;
        let Ok(_activity) = self.adapter_activity(adapter_id).await.try_read_owned() else {
            return catalog;
        };
        if adapter.quota_provider == "codex_local" && adapter.enabled {
            if let Some(live) =
                probe_codex_models(adapter, adapter_id, paths, remote.as_ref()).await
            {
                catalog = live;
                catalog.adapter_id = adapter_id.to_string();
            }
            if let Some(cfg_model) = read_codex_configured_model(adapter.profile_dir.as_deref())
                && !catalog
                    .models
                    .iter()
                    .any(|m| m.value.eq_ignore_ascii_case(&cfg_model))
            {
                catalog.models.insert(
                    0,
                    ConfigOptionChoice {
                        value: cfg_model.clone(),
                        label: cfg_model.clone(),
                    },
                );
                catalog.model_details.insert(
                    0,
                    ModelChoiceDetail {
                        value: cfg_model.clone(),
                        label: cfg_model,
                        description: "Configured in the Codex profile".into(),
                        is_default: false,
                        default_effort: None,
                        supported_efforts: catalog.efforts.clone(),
                    },
                );
            }
        }
        if adapter.quota_provider == "claude_local" && adapter.enabled {
            match probe_claude_catalog(
                self,
                adapter,
                adapter_id,
                catalog.default_context_window,
                paths,
                remote.as_ref(),
            )
            .await
            {
                Ok(live) => catalog = live,
                Err(error) => {
                    warn!(adapter_id, %error, "Claude model catalog unavailable");
                    retry_soon = true;
                }
            }
        }
        if adapter.quota_provider == "google_local"
            && let Ok((command, args)) = resolve_adapter_command(adapter)
            && crate::profile::is_agy(&command)
        {
            let live = if adapter.profile_dir.is_some() || remote.is_some() {
                match probe_agy_profile_catalog(
                    self,
                    adapter,
                    adapter_id,
                    &command,
                    args,
                    paths,
                    remote.as_ref(),
                )
                .await
                {
                    Ok(live) => {
                        agy_auth = Some(AgyProfileAuth::Verified);
                        live
                    }
                    Err(AcpError::AuthenticationRequired) => {
                        agy_auth = Some(AgyProfileAuth::SignInRequired);
                        None
                    }
                    Err(_) => {
                        agy_auth = Some(AgyProfileAuth::Unavailable);
                        None
                    }
                }
            } else {
                let agy_env = crate::profile::adapter_network_and_identity_env(adapter);
                crate::antigravity::run_agy(&command, None, &agy_env, &["models"])
                    .await
                    .and_then(|output| crate::antigravity::model_catalog(&output, adapter_id))
            };
            if let Some(live) = live {
                catalog = live;
            }
        }

        self.catalog_cache.lock().await.insert(
            adapter_id.to_string(),
            CachedCatalog {
                checked_at: Instant::now(),
                profile_dir: adapter.profile_dir.clone(),
                catalog: catalog.clone(),
                agy_auth,
                retry_soon,
            },
        );
        catalog
    }
}

async fn probe_claude_catalog(
    supervisor: &AcpSupervisor,
    adapter: &AdapterConfig,
    adapter_id: &str,
    default_context_window: u64,
    paths: &AppPaths,
    remote: Option<&RemoteCatalogProbe<'_>>,
) -> Result<AdapterModelCatalog, AcpError> {
    let (command, mut args) = resolve_adapter_command(adapter)?;
    let cwd = paths.harness_scratch_dir(adapter_id)?;
    let mut env: Vec<_> = adapter
        .extra_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    crate::profile::apply_profile(adapter, &command, &mut args, &mut env).await?;
    env.extend(crate::profile::adapter_network_and_identity_env(adapter));
    let connection = spawn_catalog_agent(
        adapter,
        adapter_id,
        CatalogProcess {
            command: &command,
            args: &args,
            cwd: &cwd,
            env,
        },
        paths,
        remote,
    )
    .await?;
    let client = &connection.client;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        client.initialize().await?;
        let response = client.new_session(&cwd, Vec::new()).await?;
        supervisor.track_one_off(adapter_id, adapter, &response.session_id);
        let options = client.config_options.read().await;
        let mut catalog =
            claude_catalog(&options, adapter_id, default_context_window).ok_or_else(|| {
                AcpError::ModelUnavailable("Claude did not advertise model choices".into())
            })?;
        if let Some(label) = claude_default_description(&response.config_options) {
            catalog.default_model_label = Some(label);
        }
        Ok(catalog)
    })
    .await
    .map_err(|_| AcpError::Timeout("Claude model discovery".into()))
    .and_then(|result| result);
    if let Err(error) = &result {
        let stderr = client.recent_stderr().await;
        if !stderr.is_empty() {
            warn!(adapter_id, %error, stderr = %stderr, "Claude model discovery stderr");
        }
    }
    supervisor
        .cleanup_one_off(adapter_id, adapter, client)
        .await;
    client.shutdown().await;
    result
}

fn claude_default_description(config: &[Value]) -> Option<String> {
    fn from_options(options: &[Value]) -> Option<&str> {
        for option in options {
            if option.get("value").and_then(Value::as_str) == Some("default") {
                return option.get("description").and_then(Value::as_str);
            }
            if let Some(options) = option.get("options").and_then(Value::as_array)
                && let Some(description) = from_options(options)
            {
                return Some(description);
            }
        }
        None
    }

    let option = config.iter().find(|option| {
        ["id", "configId", "category"]
            .into_iter()
            .any(|key| option.get(key).and_then(Value::as_str) == Some("model"))
    })?;
    from_options(option.get("options")?.as_array()?)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn claude_catalog(
    options: &[DiscoveredConfigOption],
    adapter_id: &str,
    default_context_window: u64,
) -> Option<AdapterModelCatalog> {
    let model = find_option_by_category_or_id(options, &["model"], &["model"])?;
    if model.choices.is_empty() {
        return None;
    }
    let efforts: Vec<_> = find_option_by_category_or_id(
        options,
        &["thought_level", "reasoning_effort"],
        &["reasoning_effort", "thought_level", "effort"],
    )
    .into_iter()
    .flat_map(|option| &option.choices)
    .filter(|choice| choice.value != "default")
    .cloned()
    .collect();
    // The picker already exposes the harness default as an unset model preference.
    let models: Vec<_> = model
        .choices
        .iter()
        .filter(|choice| choice.value != "default")
        .cloned()
        .collect();
    let model_details: Vec<_> = models
        .iter()
        .map(|choice| {
            let is_default = model.current_value.as_deref() == Some(choice.value.as_str());
            ModelChoiceDetail {
                value: choice.value.clone(),
                label: choice.label.clone(),
                description: String::new(),
                is_default,
                default_effort: None,
                supported_efforts: if is_default {
                    efforts.clone()
                } else {
                    Vec::new()
                },
            }
        })
        .collect();
    let default_model_label = model
        .choices
        .iter()
        .find(|choice| choice.value == "default" && !choice.label.eq_ignore_ascii_case("default"))
        .map(|choice| choice.label.clone())
        .or_else(|| {
            model_details
                .iter()
                .find(|choice| choice.is_default)
                .map(|choice| choice.label.clone())
        });
    Some(AdapterModelCatalog {
        adapter_id: adapter_id.to_string(),
        live_catalog: true,
        default_model_label,
        models,
        model_details,
        efforts,
        default_context_window,
    })
}

async fn probe_agy_profile_catalog(
    supervisor: &AcpSupervisor,
    adapter: &AdapterConfig,
    adapter_id: &str,
    command: &str,
    mut args: Vec<String>,
    paths: &AppPaths,
    remote: Option<&RemoteCatalogProbe<'_>>,
) -> Result<Option<AdapterModelCatalog>, AcpError> {
    // Windows agy can authenticate through Credential Manager without a profile token file.
    let cwd = paths.harness_scratch_dir(adapter_id)?;
    let mut env = vec![
        ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
        ("AGY_CLI_NONINTERACTIVE_HEADLESS".into(), "true".into()),
    ];
    crate::profile::apply_profile(adapter, command, &mut args, &mut env).await?;
    env.extend(crate::profile::adapter_network_and_identity_env(adapter));
    let connection = spawn_catalog_agent(
        adapter,
        adapter_id,
        CatalogProcess {
            command,
            args: &args,
            cwd: &cwd,
            env,
        },
        paths,
        remote,
    )
    .await?;
    let client = &connection.client;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        client.initialize().await?;
        let response = client.new_session(&cwd, Vec::new()).await?;
        supervisor.track_one_off(adapter_id, adapter, &response.session_id);
        Ok::<_, AcpError>(response)
    })
    .await;
    supervisor
        .cleanup_one_off(adapter_id, adapter, client)
        .await;
    client.shutdown().await;
    let response =
        result.map_err(|_| AcpError::Timeout("Antigravity profile verification".into()))??;
    let catalog = response.models.and_then(|models| {
        let rows = models
            .get("availableModels")?
            .as_array()?
            .iter()
            .filter_map(|model| {
                Some(format!(
                    "{}\t{}",
                    model.get("modelId")?.as_str()?,
                    model.get("name")?.as_str()?
                ))
            })
            .collect::<Vec<_>>()
            .join("\n");
        crate::antigravity::model_catalog(&rows, adapter_id)
    });
    Ok(catalog)
}

fn catalog_policy(
    cwd: &Path,
    paths: &AppPaths,
    remote: Option<&RemoteCatalogProbe<'_>>,
) -> Option<crate::FsIsolationPolicy> {
    remote.map(|remote| crate::FsIsolationPolicy {
        read_only_workspace: true,
        workspace_root: cwd.to_path_buf(),
        workspace_boundaries: vec![
            remote.workspace_root.to_path_buf(),
            paths.workspaces_dir.clone(),
        ],
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: None,
        harness_scratch: Some(cwd.to_path_buf()),
        harness_home: None,
        ssh_config_dir: None,
        data_dir: paths.data_dir.clone(),
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
    })
}

struct CatalogProcess<'a> {
    command: &'a str,
    args: &'a [String],
    cwd: &'a Path,
    env: Vec<(String, String)>,
}

struct CatalogConnection {
    client: Arc<AcpClient>,
    #[cfg(target_os = "linux")]
    _scope: Option<Arc<crate::worker_scope::WorkerScope>>,
}

async fn spawn_catalog_agent(
    adapter: &AdapterConfig,
    adapter_id: &str,
    process: CatalogProcess<'_>,
    paths: &AppPaths,
    remote: Option<&RemoteCatalogProbe<'_>>,
) -> Result<CatalogConnection, AcpError> {
    let CatalogProcess {
        command,
        args,
        cwd,
        mut env,
    } = process;
    let mut fs_isolation = catalog_policy(cwd, paths, remote);
    if let Some(policy) = &mut fs_isolation {
        crate::profile::configure_worker_profile(policy, adapter_id, adapter, command, &mut env)?;
    }
    #[cfg(target_os = "linux")]
    let scope = remote
        .map(|remote| crate::worker_scope::WorkerScope::start(remote.worker_executable))
        .transpose()?
        .map(Arc::new);
    let client = AcpClient::spawn_in_scope(
        command,
        args,
        cwd,
        &env,
        catalog_probe_context(adapter, adapter_id, cwd, fs_isolation),
        Arc::new(EphemeralCallbacks),
        #[cfg(target_os = "linux")]
        scope.as_ref(),
    )
    .await?;
    Ok(CatalogConnection {
        client,
        #[cfg(target_os = "linux")]
        _scope: scope,
    })
}

fn catalog_probe_context(
    adapter: &AdapterConfig,
    adapter_id: &str,
    cwd: &Path,
    fs_isolation: Option<crate::FsIsolationPolicy>,
) -> MemberBrokerContext {
    MemberBrokerContext {
        effective_scope: Default::default(),
        fs_isolation,
        session_id: "catalog".into(),
        member_handle: adapter_id.into(),
        project_root: cwd.to_path_buf(),
        member_worktree: cwd.to_path_buf(),
        skill_read_roots: Arc::new(RwLock::new(Vec::new())),
        permission_policy: PermissionPolicy::RequireApproval,
        active_turn_id: Arc::new(RwLock::new(None)),
        rules: Arc::new(RwLock::new(Vec::new())),
        adapter_outbound_proxy: adapter.outbound_proxy.clone(),
        adapter_identity_env: crate::profile::adapter_identity_env(adapter),
    }
}

fn format_effort_label(val: &str) -> String {
    match val.to_ascii_lowercase().as_str() {
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra High".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        other => other.to_string(),
    }
}

async fn probe_codex_models(
    adapter: &AdapterConfig,
    adapter_id: &str,
    paths: &AppPaths,
    remote: Option<&RemoteCatalogProbe<'_>>,
) -> Option<AdapterModelCatalog> {
    let mut cmd = codex_app_server_command(adapter, adapter.profile_dir.as_deref())?;
    let cwd = paths.harness_scratch_dir(adapter_id).ok()?;
    #[cfg(target_os = "linux")]
    if let Some(remote) = remote {
        match probe_scoped_codex(&cmd, adapter, adapter_id, &cwd, paths, remote).await {
            Ok(catalog) => return catalog,
            Err(error) => {
                warn!(adapter_id, %error, "Codex model catalog unavailable");
                return None;
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = remote;

    let mut child = cmd.current_dir(cwd).spawn().ok()?;
    let mut guard = ProcessTreeGuard::attach(&child);
    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let catalog = query_codex_models(stdin, stdout).await;
    guard.kill_tree();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    catalog
}

#[cfg(target_os = "linux")]
async fn probe_scoped_codex(
    cmd: &tokio::process::Command,
    adapter: &AdapterConfig,
    adapter_id: &str,
    cwd: &Path,
    paths: &AppPaths,
    remote: &RemoteCatalogProbe<'_>,
) -> Result<Option<AdapterModelCatalog>, AcpError> {
    let command = cmd.as_std();
    let mut env = command
        .get_envs()
        .filter_map(|(key, value)| {
            value.map(|value| {
                (
                    key.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
        })
        .collect();
    let mut policy = catalog_policy(cwd, paths, Some(remote)).expect("remote policy");
    crate::profile::configure_worker_profile(
        &mut policy,
        adapter_id,
        adapter,
        &command.get_program().to_string_lossy(),
        &mut env,
    )?;
    let scope = crate::worker_scope::WorkerScope::start(remote.worker_executable)?;
    let worker = scope
        .spawn_with_policy(
            command.get_program(),
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cwd.to_path_buf(),
            &env,
            Some(&policy),
        )
        .await?;
    let mut stderr = worker.stderr;
    let drain =
        tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
    let catalog = query_codex_models(worker.stdin, worker.stdout).await;
    worker.child.stop();
    drain.abort();
    Ok(catalog)
}

async fn query_codex_models(
    mut stdin: impl AsyncWrite + Unpin,
    stdout: impl AsyncRead + Unpin,
) -> Option<AdapterModelCatalog> {
    let rpc_fut = async {
        stdin
            .write_all(crate::protocol::CODEX_APP_SERVER_INITIALIZE.as_bytes())
            .await
            .ok()?;
        stdin.flush().await.ok()?;

        let mut lines = BufReader::new(stdout).lines();
        read_rpc_result(&mut lines, 1).await.ok()?;

        stdin
            .write_all(
                br#"{"jsonrpc":"2.0","method":"initialized"}
"#,
            )
            .await
            .ok()?;
        stdin.flush().await.ok()?;

        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        for id in 2..=17 {
            let request = json!({"jsonrpc":"2.0", "id":id, "method":"model/list", "params":{"cursor":cursor, "limit":100, "includeHidden":false}});
            stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .ok()?;
            stdin.flush().await.ok()?;
            let mut page = read_rpc_result(&mut lines, id).await.ok()?;
            models.append(page.get_mut("data")?.as_array_mut()?);
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            match &cursor {
                None => return parse_codex_models_result(&json!({"data": models})),
                Some(next) if !seen.insert(next.clone()) => return None,
                _ => {}
            }
        }
        None
    };

    tokio::time::timeout(Duration::from_secs(8), rpc_fut)
        .await
        .ok()
        .flatten()
}

fn parse_codex_models_result(result: &Value) -> Option<AdapterModelCatalog> {
    let data = result.get("data")?.as_array()?;
    let mut models = Vec::new();
    let mut model_details = Vec::new();
    let mut effort_union: Vec<ConfigOptionChoice> = Vec::new();
    let mut seen_efforts: HashSet<String> = HashSet::new();
    let mut seen_models = HashSet::new();

    for entry in data {
        if entry.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(id) = ["model", "id"].into_iter().find_map(|key| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        }) else {
            continue;
        };
        if !seen_models.insert(id.to_string()) {
            continue;
        }
        let id = id.to_string();
        let display = entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_default = entry
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_effort = entry
            .get("defaultReasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut supported = Vec::new();
        if let Some(arr) = entry
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
        {
            for e in arr {
                if let Some(val) = e.get("reasoningEffort").and_then(Value::as_str) {
                    let ch = ConfigOptionChoice {
                        value: val.to_string(),
                        label: format_effort_label(val),
                    };
                    if seen_efforts.insert(val.to_string()) {
                        effort_union.push(ch.clone());
                    }
                    supported.push(ch);
                }
            }
        }

        models.push(ConfigOptionChoice {
            value: id.clone(),
            label: display.clone(),
        });
        model_details.push(ModelChoiceDetail {
            value: id,
            label: display,
            description,
            is_default,
            default_effort,
            supported_efforts: supported,
        });
    }

    if models.is_empty() {
        return None;
    }
    if effort_union.is_empty() {
        effort_union = ["low", "medium", "high", "xhigh", "max", "ultra"]
            .into_iter()
            .map(|e| ConfigOptionChoice {
                value: e.into(),
                label: format_effort_label(e),
            })
            .collect();
    }

    Some(AdapterModelCatalog {
        adapter_id: "codex".into(),
        live_catalog: true,
        default_model_label: model_details
            .iter()
            .find(|choice| choice.is_default)
            .map(|choice| choice.label.clone()),
        models,
        model_details,
        efforts: effort_union,
        default_context_window: 200_000,
    })
}

pub fn builtin_adapter_catalog(adapter_id: &str) -> AdapterModelCatalog {
    let codex_efforts: Vec<ConfigOptionChoice> = ["low", "medium", "high", "xhigh", "max", "ultra"]
        .into_iter()
        .map(|v| ConfigOptionChoice {
            value: v.into(),
            label: format_effort_label(v),
        })
        .collect();

    let (models, model_details, efforts) = match adapter_id {
        "codex" => {
            let entries = [
                ("gpt-6-astra", "GPT-6-Astra", true, Some("medium")),
                ("gpt-5.6-sol", "GPT-5.6-Sol", false, Some("low")),
                ("gpt-5.6-terra", "GPT-5.6-Terra", false, Some("medium")),
                ("gpt-5.6-luna", "GPT-5.6-Luna", false, Some("medium")),
            ];
            let m = entries
                .iter()
                .map(|(v, l, _, _)| ConfigOptionChoice {
                    value: (*v).into(),
                    label: (*l).into(),
                })
                .collect();
            let d = entries
                .iter()
                .map(|(v, l, def, de)| ModelChoiceDetail {
                    value: (*v).into(),
                    label: (*l).into(),
                    description: String::new(),
                    is_default: *def,
                    default_effort: de.map(str::to_string),
                    supported_efforts: codex_efforts.clone(),
                })
                .collect();
            (m, d, codex_efforts)
        }
        "claude" => {
            let effs: Vec<ConfigOptionChoice> = ["low", "medium", "high"]
                .into_iter()
                .map(|v| ConfigOptionChoice {
                    value: v.into(),
                    label: format_effort_label(v),
                })
                .collect();
            let entries = [
                ("opus", "Claude Opus", false),
                ("sonnet", "Claude Sonnet", false),
                ("haiku", "Claude Haiku", false),
                ("fable", "Claude Fable", false),
            ];
            let m = entries
                .iter()
                .map(|(v, l, _)| ConfigOptionChoice {
                    value: (*v).into(),
                    label: (*l).into(),
                })
                .collect();
            let d = entries
                .iter()
                .map(|(v, l, def)| ModelChoiceDetail {
                    value: (*v).into(),
                    label: (*l).into(),
                    description: String::new(),
                    is_default: *def,
                    default_effort: Some("medium".into()),
                    supported_efforts: effs.clone(),
                })
                .collect();
            (m, d, effs)
        }
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };

    let default_context_window = match adapter_id {
        "antigravity" => 1_000_000,
        _ => 200_000,
    };

    AdapterModelCatalog {
        adapter_id: adapter_id.to_string(),
        live_catalog: false,
        default_model_label: None,
        models,
        model_details,
        efforts,
        default_context_window,
    }
}

fn read_codex_configured_model(profile: Option<&Path>) -> Option<String> {
    let codex_dir = crate::profile::profile_home(profile, "CODEX_HOME", ".codex")?;
    let raw = std::fs::read_to_string(codex_dir.join("config.toml")).ok()?;
    let val: toml::Value = toml::from_str(&raw).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_catalog_preserves_acp_model_ids_and_handles_harness_defaults() {
        let response = serde_json::from_value(json!({
            "sessionId": "test",
            "configOptions": [{
                "id": "model",
                "category": "model",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "opus", "name": "Opus"},
                    {"value": "sonnet[1m]", "name": "Sonnet (1M context)"}
                ]
            }, {
                "id": "effort",
                "currentValue": "default",
                "options": ["default", "high", "max"]
            }]
        }))
        .unwrap();
        let options = crate::protocol::parse_new_session_options(&response);
        let catalog = claude_catalog(&options, "claude", 200_000).unwrap();

        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].value, "opus");
        assert_eq!(catalog.models[1].value, "sonnet[1m]");
        assert!(catalog.model_details.iter().all(|model| !model.is_default));
        assert_eq!(catalog.efforts.len(), 2);
        assert_eq!(catalog.efforts[1].value, "max");
    }

    #[test]
    fn claude_catalog_accepts_legacy_acp_model_state() {
        let response = serde_json::from_value(json!({
            "sessionId": "test",
            "models": {
                "currentModelId": "sonnet",
                "availableModels": [{"modelId": "sonnet", "name": "Sonnet"}]
            }
        }))
        .unwrap();
        let options = crate::protocol::parse_new_session_options(&response);
        let catalog = claude_catalog(&options, "claude", 200_000).unwrap();
        assert_eq!(catalog.models[0].value, "sonnet");
        assert!(catalog.model_details[0].is_default);
    }

    #[test]
    fn codex_catalog_keeps_public_model_slugs_and_skips_invalid_rows() {
        let catalog = parse_codex_models_result(&json!({"data":[
            {"hidden":true,"model":"internal"},
            {"description":"missing model"},
            {"id":"legacy-id","model":"latest-slug","displayName":"Latest","isDefault":true,
            "supportedReasoningEfforts":[{"reasoningEffort":"medium"}]},
            {"model":"latest-slug"}
        ]}))
        .unwrap();
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].value, "latest-slug");
        assert!(catalog.model_details[0].is_default);
    }
}
