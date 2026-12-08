use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use axum::{
    Json,
    extract::{Path as AxumPath, Query, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use mh_acp::supervisor::{HarnessConversationAction, update_harness_conversations};
use mh_acp::worktree::{
    CleanupIntent, cleanup_member_checkout, cleanup_session_checkouts,
    quick_workspace_needs_preservation, remove_session_git_refs,
};
use mh_acp::{
    commit_worktree_if_dirty, get_session_diff, init_git_repo, inspect_repo,
    prune_session_worktrees, sync_member_worktree,
};
use mh_core::{
    ChatImage, ChatImageInput, DiffStat, GuidanceMode, IsolationMode, MemberRole, MemberStatus,
    PermissionPolicy, PromoteMode, Session, StorageSummary, TurnModelSelection, WsEvent,
    expand_user_path, is_path_within, normalize_path,
};
use mh_store::{
    CreateSessionParams, PatchSessionParams, TrajectoryCursor, UpsertMemberParams,
    projects::PatchProjectParams,
};
use mh_switch::{SwitchError, execute_mcp_tool, list_switch_tools_for_scope};

use crate::mcp_bridge::BridgeCallPayload;
use crate::{AppState, WebAssets};

pub type ApiResult<T> = Result<Json<T>, (StatusCode, Json<Value>)>;

pub(crate) fn err_resp(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg.into() })))
}

fn map_switch_err(err: SwitchError) -> (StatusCode, Json<Value>) {
    match err {
        SwitchError::NotFound(m) => err_resp(StatusCode::NOT_FOUND, m),
        SwitchError::Validation(_) | SwitchError::CycleDetected(_) => {
            err_resp(StatusCode::BAD_REQUEST, err.to_string())
        }
        SwitchError::Store(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        SwitchError::Io(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        other => err_resp(StatusCode::BAD_REQUEST, other.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct HealthQuery {
    #[serde(default)]
    refresh_git: bool,
}

pub async fn health(
    State(state): State<AppState>,
    Query(query): Query<HealthQuery>,
    request: axum::extract::Request,
) -> Json<Value> {
    if !state.auth.authenticated(&request) {
        return Json(json!({ "status": "ok" }));
    }
    let (active_procs, git) = tokio::join!(state.switch.supervisor.active_process_count(), async {
        if query.refresh_git {
            crate::git_status::refresh().await
        } else {
            crate::git_status::status().await
        }
    });
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "commit": option_env!("MH_BUILD_COMMIT"),
        "release_build": crate::release::is_release_build(),
        "deployment": state.auth.deployment(),
        "active_subprocesses": active_procs,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "git_available": git.git_available,
        "git_inconclusive": git.git_inconclusive,
        "git_version": git.git_version,
    }))
}

#[derive(Debug, Deserialize)]
pub struct FsListQuery {
    pub path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_git_repo: bool,
}

pub(crate) fn selected_folder(
    state: &AppState,
    raw: &str,
) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let Some(root) = &state.auth.workspace_root else {
        return Ok(expand_user_path(raw));
    };
    let path = workspace_path(raw, root);
    let path = normalize_path(&path)
        .ok()
        .filter(|p| p.starts_with(root) && p.is_dir())
        .ok_or_else(|| {
            err_resp(
                StatusCode::FORBIDDEN,
                "Choose a folder in the shared workspace.",
            )
        })?;
    Ok(path)
}

pub(crate) fn workspace_path(raw: &str, root: &Path) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        root.to_path_buf()
    } else if let Some(sub) = raw.strip_prefix("~/") {
        root.join(sub)
    } else {
        PathBuf::from(raw)
    }
}

pub async fn list_fs(
    State(state): State<AppState>,
    Query(q): Query<FsListQuery>,
) -> ApiResult<Value> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let raw = q.path.unwrap_or_default().trim().to_string();

    if raw.is_empty()
        && let Some(root) = &state.auth.workspace_root
    {
        return Ok(Json(
            json!({"root":root, "current":"", "parent":null, "entries":[{"name":"Shared workspace", "path":root,
            "is_dir":true,"is_git_repo":root.join(".git").exists()}]}),
        ));
    }
    if raw.is_empty() {
        let mut entries: Vec<FsEntry> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        let mut push_root = |label: String, p: PathBuf| {
            if !p.is_dir() {
                return;
            }
            let norm = normalize_path(&p).unwrap_or(p);
            let clean = dunce::simplified(&norm).to_string_lossy().into_owned();
            let key = clean.to_lowercase();
            if seen.insert(key) {
                entries.push(FsEntry {
                    name: label,
                    path: clean,
                    is_dir: true,
                    is_git_repo: norm.join(".git").exists(),
                });
            }
        };

        let home_clean = dunce::simplified(&home).to_string_lossy().into_owned();
        push_root(format!("Home ({home_clean})"), home.clone());

        if let Some(desktop) = dirs::desktop_dir() {
            push_root("Desktop".into(), desktop);
        }
        if let Some(docs) = dirs::document_dir() {
            push_root("Documents".into(), docs);
        }
        for sub in ["repos", "projects", "code", "workspace", "dev", "src"] {
            let candidate = home.join(sub);
            if candidate.is_dir() {
                push_root(format!("~/{sub}"), candidate);
            }
        }

        #[cfg(windows)]
        {
            for letter in b'C'..=b'Z' {
                let drive = format!("{}:\\", letter as char);
                let p = Path::new(&drive);
                if p.exists() {
                    let key = drive.to_lowercase();
                    if seen.insert(key) {
                        entries.push(FsEntry {
                            name: format!("Drive ({})", &drive[..2]),
                            path: drive,
                            is_dir: true,
                            is_git_repo: false,
                        });
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            if seen.insert("/".into()) {
                entries.push(FsEntry {
                    name: "/".into(),
                    path: "/".into(),
                    is_dir: true,
                    is_git_repo: false,
                });
            }
        }

        return Ok(Json(json!({
            "current": "",
            "parent": null,
            "entries": entries
        })));
    }

    let dir = selected_folder(&state, &raw)?;
    if !dir.is_dir() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("not a directory: {}", dir.display()),
        ));
    }

    let norm = normalize_path(&dir).unwrap_or(dir);
    let parent = norm
        .parent()
        .filter(|p| {
            state
                .auth
                .workspace_root
                .as_ref()
                .is_none_or(|r| p.starts_with(r))
        })
        .map(|p| dunce::simplified(p).to_string_lossy().into_owned());

    let mut entries = Vec::new();
    let Ok(rd) = std::fs::read_dir(&norm) else {
        return Err(err_resp(StatusCode::FORBIDDEN, "cannot read directory"));
    };
    for entry in rd.flatten().take(400) {
        let p = entry.path();
        if !p.is_dir()
            || state
                .auth
                .workspace_root
                .as_ref()
                .is_some_and(|r| !is_path_within(&p, r))
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            && !matches!(
                name.as_str(),
                ".meta-harness" | ".agents" | ".claude" | ".codex" | ".gemini"
            )
        {
            continue;
        }
        let clean = dunce::simplified(&p).to_string_lossy().into_owned();
        entries.push(FsEntry {
            name,
            path: clean,
            is_dir: true,
            is_git_repo: p.join(".git").exists(),
        });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());

    Ok(Json(json!({
        "root": state.auth.workspace_root,
        "current": dunce::simplified(&norm).to_string_lossy(),
        "parent": parent,
        "entries": entries,
    })))
}

#[derive(Deserialize)]
pub struct CreateFolderRequest {
    parent: String,
    name: String,
}

pub async fn create_fs_folder(
    State(state): State<AppState>,
    Json(body): Json<CreateFolderRequest>,
) -> ApiResult<Value> {
    let name = body.name.trim();
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':'])
        || (cfg!(windows) && name.ends_with('.'))
        || name.chars().any(char::is_control)
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Enter a valid folder name.",
        ));
    }
    let parent = selected_folder(&state, &body.parent)?;
    let parent = if state.auth.workspace_root.is_some() {
        parent
    } else {
        normalize_path(&parent)
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "Choose an existing parent folder."))?
    };
    let path = parent.join(name);
    let created = tokio::task::spawn_blocking(move || {
        mh_core::scoped_file::create_dir(&path)?;
        Ok::<_, std::io::Error>(path)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let path = created.map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => err_resp(
            StatusCode::CONFLICT,
            "A file or folder with that name already exists.",
        ),
        std::io::ErrorKind::PermissionDenied => {
            err_resp(StatusCode::FORBIDDEN, "Cannot create a folder here.")
        }
        _ => err_resp(
            StatusCode::BAD_REQUEST,
            format!("Could not create the folder. {error}"),
        ),
    })?;
    Ok(Json(
        json!({ "path": dunce::simplified(&path).to_string_lossy() }),
    ))
}

pub async fn pick_fs_folder() -> ApiResult<Value> {
    // OS native file picker is disabled for platform consistency; clients use the built-in web browser.
    Ok(Json(json!({
        "supported": false,
        "cancelled": false,
        "path": null,
    })))
}

#[derive(Debug, Deserialize)]
pub struct AdapterListQuery {
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    summary: bool,
}

pub async fn list_adapters(
    State(state): State<AppState>,
    Query(query): Query<AdapterListQuery>,
) -> ApiResult<Value> {
    let cfg = state.switch.config.read().await.clone();
    let prefs = state
        .switch
        .store
        .list_adapter_model_prefs()
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut catalogs = std::collections::BTreeMap::new();
    if query.summary {
        for id in cfg.adapters.keys() {
            catalogs.insert(id.clone(), mh_acp::supervisor::builtin_adapter_catalog(id));
        }
    } else {
        let mut probes = tokio::task::JoinSet::new();
        for (id, adapter) in cfg.adapters.clone() {
            let engine = std::sync::Arc::clone(&state.switch);
            let workspace_root = state.auth.workspace_root.clone();
            probes.spawn(async move {
                let remote_paths = workspace_root
                    .as_deref()
                    .map(|root| (&engine.app_paths, root));
                let catalog = engine
                    .supervisor
                    .resolve_adapter_catalog(&id, &adapter, query.refresh, remote_paths)
                    .await;
                (id, catalog)
            });
        }
        while let Some(result) = probes.join_next().await {
            if let Ok((id, catalog)) = result {
                catalogs.insert(id, catalog);
            }
        }
    }
    let mut defaults = std::collections::BTreeMap::new();
    for p in prefs {
        defaults.insert(p.adapter_id.clone(), p);
    }
    let personas = state
        .switch
        .store
        .list_global_personas()
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let saved_profiles = cfg
        .adapters
        .iter()
        .filter_map(|(id, adapter)| {
            crate::harness_jobs::has_saved_profile(
                &state.switch.app_paths.data_dir,
                id,
                adapter.profile_dir.as_deref(),
            )
            .then_some(id)
        })
        .collect::<Vec<_>>();
    let probes = if query.summary {
        None
    } else {
        Some(state.switch.supervisor.adapter_probe_status(&cfg).await)
    };
    let mut adapters = json!(cfg.adapters);
    for (id, adapter) in &cfg.adapters {
        adapters[id]["outbound_proxy"] = json!(
            adapter
                .outbound_proxy
                .as_deref()
                .and_then(mh_core::outbound_proxy::host_label)
        );
        if mh_acp::profile_config_file(adapter).is_some() {
            adapters[id]["config_file_editable"] = json!(true);
        }
    }
    Ok(Json(json!({
        "adapters": adapters,
        "catalogs": catalogs,
        "probes": probes,
        "defaults": defaults,
        "global_personas": personas,
        "saved_profiles": saved_profiles,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateAdapterDefaultsRequest {
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub default_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub default_effort: Option<Option<String>>,
}

pub async fn update_adapter_defaults(
    State(state): State<AppState>,
    AxumPath(adapter_id): AxumPath<String>,
    Json(body): Json<UpdateAdapterDefaultsRequest>,
) -> ApiResult<Value> {
    let exists = state
        .switch
        .config
        .read()
        .await
        .adapters
        .contains_key(&adapter_id);
    if !exists {
        return Err(err_resp(StatusCode::NOT_FOUND, "unknown adapter"));
    }
    let prev = state
        .switch
        .store
        .get_adapter_model_pref(&adapter_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let model = match body.default_model {
        Some(v) => v,
        None => prev.as_ref().and_then(|p| p.default_model.clone()),
    };
    let effort = match body.default_effort {
        Some(v) => v,
        None => prev.as_ref().and_then(|p| p.default_effort.clone()),
    };
    let pref = state
        .switch
        .store
        .upsert_adapter_model_pref(&adapter_id, model.as_deref(), effort.as_deref())
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "pref": pref })))
}

pub async fn probe_adapters(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.switch.config.read().await.clone();
    let probes = state.switch.supervisor.adapter_probe_status(&cfg).await;
    Json(json!({ "probes": probes }))
}

pub async fn list_quotas(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.switch.config.read().await.clone();
    let snapshots = state.switch.quota.all_snapshots(&cfg).await;
    Json(json!({ "quotas": snapshots }))
}

pub async fn refresh_quotas(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.switch.config.read().await.clone();
    let snapshots = state.switch.quota.refresh_all(&cfg).await;
    for snap in &snapshots {
        let _ = state.switch.events_tx.send(mh_core::WsEvent::QuotaUpdated {
            snapshot: snap.clone(),
        });
    }
    Json(json!({ "quotas": snapshots }))
}

pub async fn shared_antigravity_usage(
    State(state): State<AppState>,
    AxumPath(adapter_id): AxumPath<String>,
) -> ApiResult<Value> {
    let adapter = state
        .switch
        .config
        .read()
        .await
        .adapters
        .get(&adapter_id)
        .cloned()
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Unknown adapter"))?;
    let _activity = state
        .switch
        .supervisor
        .adapter_activity(&adapter_id)
        .await
        .try_read_owned()
        .map_err(|_| {
            err_resp(
                StatusCode::CONFLICT,
                "This harness is undergoing maintenance.",
            )
        })?;
    let windows = state
        .switch
        .quota
        .shared_antigravity_usage(&adapter_id, &adapter)
        .await
        .map_err(|error| match error {
            mh_acp::AcpError::Rpc { message, .. } => err_resp(StatusCode::BAD_REQUEST, message),
            error => err_resp(StatusCode::BAD_REQUEST, error.to_string()),
        })?;
    Ok(Json(json!({ "windows": windows })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateQuotaRequest {
    pub plan_label: Option<String>,
    pub exact_probe_opt_in: Option<bool>,
    pub manual_5h_pct: Option<f32>,
    pub manual_weekly_pct: Option<f32>,
    pub clear_rate_limit: Option<bool>,
}

pub async fn update_adapter_quota(
    State(state): State<AppState>,
    AxumPath(adapter_id): AxumPath<String>,
    Json(body): Json<UpdateQuotaRequest>,
) -> ApiResult<Value> {
    // Keep concurrent partial patches serialized through persistence and runtime configuration.
    let config = state.switch.config.write().await;
    let adapter = config
        .adapters
        .get(&adapter_id)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "unknown adapter"))?;
    let provider = adapter.quota_provider.clone();
    let default_opt_in = adapter.exact_quota_probe_opt_in;
    let prev = state
        .switch
        .store
        .get_adapter_quota_pref(&adapter_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let plan = body
        .plan_label
        .or_else(|| prev.as_ref().and_then(|p| p.plan_label.clone()));
    let opt_in = body.exact_probe_opt_in.unwrap_or_else(|| {
        prev.as_ref()
            .map_or(default_opt_in, |p| p.exact_probe_opt_in)
    });
    let m5 = body
        .manual_5h_pct
        .or_else(|| prev.as_ref().and_then(|p| p.manual_5h_pct));
    let mw = body
        .manual_weekly_pct
        .or_else(|| prev.as_ref().and_then(|p| p.manual_weekly_pct));

    state
        .switch
        .store
        .upsert_adapter_quota_pref(&adapter_id, plan.as_deref(), opt_in, m5, mw)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    state
        .switch
        .quota
        .configure_adapter(&adapter_id, plan, opt_in, m5, mw)
        .await;

    if body.clear_rate_limit.unwrap_or(false) {
        state.switch.quota.clear_rate_limit(&adapter_id).await;
    }
    drop(config);
    let snap = state.switch.quota.snapshot(&adapter_id, &provider).await;
    let _ = state.switch.events_tx.send(mh_core::WsEvent::QuotaUpdated {
        snapshot: snap.clone(),
    });
    Ok(Json(json!({ "quota": snap })))
}

#[derive(Default, Deserialize)]
pub struct RecentProjectsQuery {
    #[serde(default)]
    include_hidden: bool,
}

pub async fn list_projects(
    State(state): State<AppState>,
    Query(query): Query<RecentProjectsQuery>,
) -> ApiResult<Value> {
    Ok(Json(
        json!({ "projects": visible_projects(&state, query.include_hidden)? }),
    ))
}

pub(crate) fn visible_projects(
    state: &AppState,
    include_hidden: bool,
) -> Result<Vec<mh_core::Project>, (StatusCode, Json<Value>)> {
    let store = &state.switch.store;
    let mut projects = if include_hidden {
        store.list_projects()
    } else {
        store.recent_projects()
    }
    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    projects.retain(|project| match project.kind {
        mh_core::ProjectKind::Local => state.switch.project_directory(&project.root_path).is_ok(),
        mh_core::ProjectKind::Ssh => state.switch.allow_ssh_projects().is_ok(),
    });
    Ok(projects)
}

pub(crate) async fn workspace_bootstrap(
    state: &AppState,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let projects = visible_projects(state, true)?;
    let project = projects
        .iter()
        .find(|project| project.in_recents)
        .map(|project| project.id.as_str());
    let sessions = state
        .switch
        .store
        .list_sessions(project, true)
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let chat = if let Some(session) = sessions
        .iter()
        .find(|session| session.archived_at.is_none())
    {
        // A session disappearing during startup can be reconciled after the socket opens.
        get_session(
            State(state.clone()),
            AxumPath(session.id.clone()),
            Query(SessionDetailQuery {
                view: Some("chat".into()),
            }),
        )
        .await
        .ok()
        .map(|Json(detail)| detail)
    } else {
        None
    };
    let Json(adapters) = list_adapters(
        State(state.clone()),
        Query(AdapterListQuery {
            summary: true,
            refresh: false,
        }),
    )
    .await?;
    let cfg = state.switch.config.read().await.clone();
    let (probes, git) = tokio::join!(
        state.switch.supervisor.adapter_probe_status(&cfg),
        crate::git_status::status()
    );
    let activity_summary = session_activity_list(state, &sessions).await;
    Ok(
        json!({"projects": projects, "project_id": project, "sessions": sessions, "activity_summary": activity_summary,
            "chat": chat, "adapters": adapters, "probes": probes,
            "git_available": git.git_available, "git_inconclusive": git.git_inconclusive, "git_version": git.git_version}),
    )
}

pub async fn forget_recent_project(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .forget_recent_project(&id)
        .map_err(|error| match error {
            mh_store::StoreError::NotFound(_) => err_resp(StatusCode::NOT_FOUND, error.to_string()),
            _ => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        })?;
    let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
    Ok(Json(json!({ "removed": true })))
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    pub root_path: Option<String>,
    pub name: Option<String>,
    #[serde(default)]
    pub kind: mh_core::ProjectKind,
    pub ssh_target: Option<String>,
    pub ssh_remote_path: Option<String>,
}

#[derive(Deserialize)]
pub struct CheckSshProjectRequest {
    pub ssh_target: String,
    pub ssh_remote_path: String,
}

#[derive(Deserialize)]
pub struct BrowseSshProjectRequest {
    ssh_target: String,
    ssh_remote_path: Option<String>,
}

pub async fn browse_ssh_project(
    State(state): State<AppState>,
    Json(body): Json<BrowseSshProjectRequest>,
) -> ApiResult<Value> {
    state
        .switch
        .allow_ssh_projects()
        .map_err(|error| err_resp(StatusCode::FORBIDDEN, error.to_string()))?;
    let path = body
        .ssh_remote_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let folders = tokio::time::timeout(
        Duration::from_secs(25),
        mh_acp::ssh_worktrees::list_folders(body.ssh_target.trim(), path, &state.switch.self_exe),
    )
    .await
    .map_err(|_| {
        err_resp(
            StatusCode::REQUEST_TIMEOUT,
            "Reading remote folders timed out.",
        )
    })?
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!(folders)))
}

pub async fn check_ssh_project(
    State(state): State<AppState>,
    Json(body): Json<CheckSshProjectRequest>,
) -> ApiResult<Value> {
    ssh_project_status(&state, &body, None).await
}

#[derive(Deserialize)]
pub struct InitializeSshProjectRequest {
    #[serde(flatten)]
    location: CheckSshProjectRequest,
    action: mh_acp::ssh_worktrees::RepositorySetup,
}

pub async fn initialize_ssh_project(
    State(state): State<AppState>,
    Json(body): Json<InitializeSshProjectRequest>,
) -> ApiResult<Value> {
    ssh_project_status(&state, &body.location, Some(body.action)).await
}

async fn ssh_project_status(
    state: &AppState,
    location: &CheckSshProjectRequest,
    setup: Option<mh_acp::ssh_worktrees::RepositorySetup>,
) -> ApiResult<Value> {
    let (target, probe) = verify_ssh_project(
        state,
        &location.ssh_target,
        &location.ssh_remote_path,
        setup,
    )
    .await?;
    Ok(Json(json!({
        "ssh_target": target, "ssh_remote_path": probe.path,
        "repository_state": probe.state, "repository_message": probe.state.message(),
        "driver": mh_acp::virtual_worktrees::probe_vfs_driver()
    })))
}

async fn verify_ssh_project(
    state: &AppState,
    target: &str,
    path: &str,
    setup: Option<mh_acp::ssh_worktrees::RepositorySetup>,
) -> Result<(String, mh_acp::ssh_worktrees::RepositoryProbe), (StatusCode, Json<Value>)> {
    state
        .switch
        .allow_ssh_projects()
        .map_err(|error| err_resp(StatusCode::FORBIDDEN, error.to_string()))?;
    let target = target.trim();
    let path = tokio::time::timeout(
        Duration::from_secs(25),
        mh_acp::ssh_worktrees::inspect_repository(
            target,
            path.trim(),
            &state.switch.self_exe,
            setup,
        ),
    )
    .await
    .map_err(|_| {
        err_resp(
            StatusCode::REQUEST_TIMEOUT,
            "The SSH repository check timed out.",
        )
    })?
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok((target.to_owned(), path))
}

async fn require_repository_root(path: &Path) -> Result<(), (StatusCode, Json<Value>)> {
    // Stored project paths can use a symlink or a Windows short name for this checkout.
    let selected =
        normalize_path(path).map_err(|e| err_resp(StatusCode::CONFLICT, e.to_string()))?;
    let root = mh_acp::worktree::repository_root(&selected)
        .await
        .map_err(|e| err_resp(StatusCode::CONFLICT, e.to_string()))?;
    if root == selected {
        return Ok(());
    }
    Err(err_resp(
        StatusCode::BAD_REQUEST,
        format!(
            "Git worktrees include the whole repository. Open its root folder: {}",
            root.display()
        ),
    ))
}

pub async fn create_project(
    State(state): State<AppState>,
    Json(body): Json<CreateProjectRequest>,
) -> ApiResult<Value> {
    if body.kind == mh_core::ProjectKind::Ssh {
        state
            .switch
            .allow_ssh_projects()
            .map_err(|error| err_resp(StatusCode::FORBIDDEN, error.to_string()))?;
        let driver = mh_acp::virtual_worktrees::probe_vfs_driver();
        if !driver.available {
            return Err(err_resp(StatusCode::CONFLICT, driver.detail));
        }
        let (target, probe) = verify_ssh_project(
            &state,
            body.ssh_target.as_deref().unwrap_or_default(),
            body.ssh_remote_path.as_deref().unwrap_or_default(),
            None,
        )
        .await?;
        if probe.state != mh_acp::ssh_worktrees::RepositoryState::Ready {
            return Err(err_resp(StatusCode::CONFLICT, probe.state.message()));
        }
        let path = probe.path;
        let _registration = state.switch.workspace_paths_lock.lock().await;
        let parent = mh_core::normalize_for_create(&state.switch.app_paths.workspaces_dir)
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .join("ssh-projects");
        mh_core::scoped_file::create_dir_all(&parent)
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        let workspace = tempfile::Builder::new()
            .prefix("project-")
            .tempdir_in(&parent)
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        let local = dunce::simplified(workspace.path()).to_string_lossy();
        let name = body
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| path.rsplit('/').find(|part| !part.is_empty()))
            .unwrap_or(&target);
        let project = state
            .switch
            .store
            .upsert_ssh_project(name, &local, &target, &path)
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        if project.root_path == local {
            let _ = workspace.keep();
        }
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(map_switch_err)?;
        let repo = inspect_repo(&root).await;
        let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
        return Ok(Json(json!({"project": project, "repo_status": repo})));
    }
    let raw = selected_folder(&state, body.root_path.as_deref().unwrap_or_default())?;
    if !raw.exists() || !raw.is_dir() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("project folder does not exist: {}", raw.display()),
        ));
    }
    let norm =
        normalize_path(&raw).map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    let repo = inspect_repo(&norm).await;
    if repo.is_git_repo {
        require_repository_root(&norm).await?;
    }
    let project = register_project(&state, &norm, body.name.as_deref(), repo.is_git_repo)?;

    Ok(Json(json!({
        "project": project,
        "repo_status": repo,
    })))
}

pub(crate) fn register_project(
    state: &AppState,
    folder: &Path,
    name: Option<&str>,
    git: bool,
) -> Result<mh_core::Project, (StatusCode, Json<Value>)> {
    let path = dunce::simplified(folder).to_string_lossy();
    let name = name
        .filter(|name| !name.trim().is_empty())
        .or_else(|| folder.file_name().and_then(|part| part.to_str()))
        .unwrap_or(&path);
    let project = state
        .switch
        .store
        .upsert_project(name, &path, git)
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
    Ok(project)
}

pub async fn git_init_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> ApiResult<Value> {
    let proj = state
        .switch
        .store
        .get_project(&project_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    if proj.kind == mh_core::ProjectKind::Ssh {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH projects already use a remote Git repository.",
        ));
    }
    let root = state
        .switch
        .project_directory(&proj.root_path)
        .map_err(map_switch_err)?;
    let status = init_git_repo(&root)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    let updated = state
        .switch
        .store
        .set_project_git_repo(&project_id, status.is_git_repo)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
    Ok(Json(json!({
        "project": updated,
        "repo_status": status,
    })))
}

pub async fn git_pull_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> ApiResult<Value> {
    // Finish any in-flight checkout update even if the browser disconnects.
    tokio::spawn(async move {
        let project = state
            .switch
            .store
            .get_project(&project_id)
            .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
        if project.kind == mh_core::ProjectKind::Ssh || !project.is_git_repo {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Pull requires a local Git project.",
            ));
        }
        let root = state
            .switch
            .project_directory(&project.root_path)
            .map_err(map_switch_err)?;
        require_repository_root(&root).await?;
        let message =
            mh_acp::worktree::pull_project_checkout(&root, state.auth.workspace_root.is_some())
                .await
                .map_err(|error| match error {
                    mh_acp::AcpError::Timeout(_) => {
                        err_resp(StatusCode::GATEWAY_TIMEOUT, error.to_string())
                    }
                    _ => err_resp(StatusCode::CONFLICT, error.to_string()),
                })?;
        Ok(Json(json!({ "message": message })))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

pub async fn delete_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> ApiResult<Value> {
    tokio::spawn(async move {
        let _workspaces = state.switch.workspace_paths_lock.lock().await;
        let store = &state.switch.store;
        let project = store
            .get_project(&project_id)
            .map_err(|error| match error {
                mh_store::StoreError::NotFound(_) => {
                    err_resp(StatusCode::NOT_FOUND, error.to_string())
                }
                _ => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
            })?;
        let mut warnings = Vec::new();
        loop {
            let sessions = store
                .list_sessions(Some(&project_id), true)
                .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            if sessions.is_empty() {
                break;
            }
            // A fork holds its source lifecycle lock through insertion. Drain children
            // published during this pass before deleting the project row.
            for session in sessions {
                let runtime = match state.switch.runtime(&session.id).await {
                    Ok(runtime) => runtime,
                    Err(SwitchError::NotFound(_)) => continue,
                    Err(error) => return Err(map_switch_err(error)),
                };
                let _lifecycle = runtime.lifecycle_lock.lock().await;
                let session = match store.get_session(&session.id) {
                    Ok(session) => session,
                    Err(mh_store::StoreError::NotFound(_)) => continue,
                    Err(error) => {
                        return Err(err_resp(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            error.to_string(),
                        ));
                    }
                };
                let session_warnings = remove_session(&state, &session)
                    .await
                    .map_err(|error| with_prior_recovery(error, &warnings))?;
                warnings.extend(
                    session_warnings
                        .into_iter()
                        .map(|warning| format!("Session {}. {warning}", session.id)),
                );
            }
        }
        store
            .delete_project(&project_id)
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        if project.kind == mh_core::ProjectKind::Ssh {
            let root = Path::new(&project.root_path);
            mh_acp::ssh_worktrees::unregister(root);
            if let Err(error) =
                remove_managed_ssh_project(&state.switch.app_paths.workspaces_dir, root).await
            {
                warnings.push(format!(
                    "Kept local SSH workspace files in {}. {error}",
                    root.display()
                ));
            }
        }
        let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
        Ok(Json(
            json!({ "deleted": true, "harness_warnings": warnings }),
        ))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn remove_managed_ssh_project(workspaces: &Path, root: &Path) -> std::io::Result<()> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "The directory is outside managed SSH project storage or is a link.",
        )
    };
    let parent = normalize_path(workspaces)?.join("ssh-projects");
    let name = root
        .file_name()
        .filter(|name| {
            name.to_str()
                .and_then(|name| name.strip_prefix("project-"))
                .is_some_and(|suffix| !suffix.is_empty())
        })
        .ok_or_else(invalid)?;
    let path = match normalize_path(root) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if path != parent.join(name)
        || storage_link(&tokio::fs::symlink_metadata(root).await?)
        || storage_link(&tokio::fs::symlink_metadata(&parent).await?)
        || mh_acp::ssh_worktrees::has_checkout_under(&path)
    {
        return Err(invalid());
    }
    let metadata = path.join(".meta-harness");
    for directory in [&metadata, &metadata.join("worktrees")] {
        match tokio::fs::symlink_metadata(directory).await {
            Ok(info) if info.is_dir() && !storage_link(&info) => {}
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for directory in [metadata.join("worktrees"), metadata, path] {
        match tokio::fs::remove_dir(directory).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
pub struct ListSessionsQuery {
    #[serde(default)]
    pub include_archived: bool,
}

async fn session_activity_list(
    state: &AppState,
    sessions: &[Session],
) -> Vec<mh_core::SessionActivity> {
    let mut entries = Vec::with_capacity(sessions.len());
    for session in sessions {
        match state.switch.session_activity(session).await {
            Ok(activity) => entries.push(activity),
            Err(error) => {
                tracing::warn!(%error, session_id = %session.id, "Could not load session activity")
            }
        }
    }
    entries
}

pub async fn list_sessions(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<ListSessionsQuery>,
) -> ApiResult<Value> {
    let sessions = state
        .switch
        .store
        .list_sessions(Some(&project_id), q.include_archived)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let activity_summary = session_activity_list(&state, &sessions).await;
    Ok(Json(
        json!({ "sessions": sessions, "activity_summary": activity_summary }),
    ))
}

pub async fn list_standalone_sessions(
    State(state): State<AppState>,
    Query(q): Query<ListSessionsQuery>,
) -> ApiResult<Value> {
    let sessions = state
        .switch
        .store
        .list_sessions(None, q.include_archived)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let activity_summary = session_activity_list(&state, &sessions).await;
    Ok(Json(
        json!({ "sessions": sessions, "activity_summary": activity_summary }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct CreateMemberInput {
    pub handle: String,
    pub adapter_id: String,
    pub display_name: Option<String>,
    pub role: Option<MemberRole>,
    pub persona_prompt: Option<String>,
    pub active_model: Option<String>,
    pub active_effort: Option<String>,
    #[serde(flatten)]
    pub access: mh_core::AccessScopeSpec,
}

#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub orchestrator_member: Option<String>,
    pub confirm_before_dispatch: Option<bool>,
    pub isolation_mode: Option<IsolationMode>,
    pub permission_policy: Option<PermissionPolicy>,
    pub members: Option<Vec<CreateMemberInput>>,
}

pub async fn create_session(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<CreateSessionRequest>,
) -> ApiResult<Value> {
    create_session_internal(state, Some(project_id), body).await
}

pub async fn create_standalone_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionRequest>,
) -> ApiResult<Value> {
    create_session_internal(state, None, body).await
}

async fn create_session_internal(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
) -> ApiResult<Value> {
    // Finish provisioning or rollback even when the client disconnects during a Git operation.
    tokio::spawn(provision_session(state, project_id, body))
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn provision_session(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
) -> ApiResult<Value> {
    // Finish provisioning or its rollback even if the requesting tab disconnects.
    tokio::spawn(create_session_workspace(state, project_id, body, None))
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

pub(crate) async fn create_session_workspace(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
    imported: Option<crate::native_import::ImportSource>,
) -> ApiResult<Value> {
    let _workspaces = state.switch.workspace_paths_lock.lock().await;
    let cfg = state.switch.config.read().await.clone();
    let sid = format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let managed_workspace;
    let (root_path, git_workspace, cow_seed_dirs, backend_kind) = if let Some(ref pid) = project_id
    {
        let proj = state
            .switch
            .store
            .get_project(pid)
            .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
        let path = state
            .switch
            .project_workspace_root(&proj)
            .map_err(map_switch_err)?;
        if !path.is_dir() {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "The project folder is unavailable.",
            ));
        }
        let git =
            proj.is_git_repo || path.join(".git").exists() || inspect_repo(&path).await.is_git_repo;
        managed_workspace = None;
        (path, git, proj.cow_seed_dirs, proj.workspace_backend)
    } else {
        let parent = &state.switch.app_paths.workspaces_dir;
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        // Own only a freshly created directory. Roll it back if Git setup or session insertion fails.
        let workspace = tempfile::Builder::new()
            .prefix(&sid)
            .rand_bytes(0)
            .tempdir_in(parent)
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let path = workspace.path().to_path_buf();
        let git = which::which("git").is_ok();
        managed_workspace = Some(workspace);
        (path, git, Vec::new(), mh_core::WorkspaceBackendKind::Native)
    };

    let ready = state.switch.chat_adapter_ids(&cfg).await;
    let mut member_inputs = if let Some(members) = body.members {
        if let Some(member) = members.iter().find(|member| {
            !ready.contains(&member.adapter_id)
                && !imported.as_ref().is_some_and(|source| {
                    member.handle == source.adapter_id && member.adapter_id == source.adapter_id
                })
        }) {
            return Err(unavailable_member_adapter(&member.adapter_id));
        }
        members
    } else {
        let mut members = cfg
            .adapters
            .iter()
            .filter(|(id, _)| ready.contains(*id))
            .map(|(id, a)| CreateMemberInput {
                handle: id.clone(),
                adapter_id: id.clone(),
                display_name: Some(a.display_name.clone()),
                role: Some(MemberRole::Executor),
                persona_prompt: None,
                active_model: None,
                active_effort: None,
                access: Default::default(),
            })
            .collect::<Vec<_>>();
        let personas = state
            .switch
            .store
            .list_global_personas()
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for persona in personas {
            if ready.contains(&persona.adapter_id)
                && !members
                    .iter()
                    .any(|m| m.handle.eq_ignore_ascii_case(&persona.handle))
            {
                members.push(CreateMemberInput {
                    handle: persona.handle,
                    adapter_id: persona.adapter_id,
                    display_name: Some(persona.display_name),
                    role: Some(MemberRole::Executor),
                    persona_prompt: Some(persona.persona_prompt),
                    active_model: persona.active_model,
                    active_effort: persona.active_effort,
                    access: persona.access,
                });
            }
        }
        members
    };

    let mut handles = std::collections::HashSet::new();
    for member in &mut member_inputs {
        validate_member_handle(&member.handle)?;
        if !handles.insert(member.handle.as_str()) {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Member handles must be unique.",
            ));
        }
        member.access = std::mem::take(&mut member.access)
            .validate()
            .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    }
    if body
        .orchestrator_member
        .as_deref()
        .is_some_and(|handle| !handles.contains(handle))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Choose an orchestrator from the session members.",
        ));
    }
    let orch = body.orchestrator_member.or_else(|| {
        member_inputs
            .iter()
            .min_by_key(|m| m.handle != "antigravity")
            .map(|m| m.handle.clone())
    });

    let clean_title = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "New session".into());

    let model_prefs = state
        .switch
        .store
        .list_adapter_model_prefs()
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let initial_members = member_inputs
        .into_iter()
        .map(|m| {
            let role = if orch.as_deref() == Some(&m.handle) {
                MemberRole::Both
            } else {
                m.role.unwrap_or(MemberRole::Executor)
            };
            let display_name = m.display_name.unwrap_or_else(|| {
                cfg.adapters
                    .get(&m.adapter_id)
                    .map(|a| a.display_name.clone())
                    .unwrap_or_else(|| m.handle.clone())
            });
            let pref = model_prefs.iter().find(|p| p.adapter_id == m.adapter_id);
            mh_store::sessions::CreateSessionMember {
                active_model: m
                    .active_model
                    .or_else(|| pref.and_then(|p| p.default_model.clone())),
                active_effort: m
                    .active_effort
                    .or_else(|| pref.and_then(|p| p.default_effort.clone())),
                handle: m.handle,
                adapter_id: m.adapter_id,
                display_name,
                role,
                persona_prompt: m.persona_prompt.unwrap_or_default(),
                access: m.access,
            }
        })
        .collect();

    let ssh = mh_acp::ssh_worktrees::is_remote(&root_path);
    if ssh && body.isolation_mode == Some(IsolationMode::SharedCwd) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH sessions require isolated worktrees.",
        ));
    }
    let want_worktree = ssh
        || (imported.is_some() && git_workspace)
        || match body.isolation_mode {
            Some(IsolationMode::WorktreePerMember) => true,
            Some(IsolationMode::SharedCwd) => false,
            None => {
                git_workspace
                    && IsolationMode::parse(&cfg.git.isolation_mode)
                        == IsolationMode::WorktreePerMember
            }
        };
    let integration = if ssh {
        let result = mh_acp::ssh_worktrees::ensure_integration(
            &root_path,
            &sid,
            &state.switch.app_paths.data_dir,
        )
        .await;
        match result {
            Ok(checkout) => Some(checkout),
            Err(error) => {
                let _ = prune_session_worktrees(&root_path, &sid).await;
                return Err(err_resp(StatusCode::CONFLICT, error.to_string()));
            }
        }
    } else if managed_workspace.is_some() && git_workspace {
        mh_acp::worktree::initialize_quick_session(&root_path, &sid, want_worktree)
            .await
            .map_err(|error| {
                err_resp(
                    StatusCode::CONFLICT,
                    format!("Could not prepare the Quick Session repository: {error}"),
                )
            })?
    } else if want_worktree {
        if !git_workspace {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Initialize Git in the project or choose shared-folder mode to create a session.",
            ));
        }
        if project_id.is_some() {
            require_repository_root(&root_path).await?;
        }
        let virtual_options = if backend_kind == mh_core::WorkspaceBackendKind::Vfs {
            let mut options = state
                .switch
                .vfs_options(&sid, "_integration")
                .await
                .map_err(map_switch_err)?;
            options.seed_dirs = cow_seed_dirs.clone();
            Some(options)
        } else {
            None
        };
        Some(
            mh_acp::worktree::create_integration_with_backend(
                &root_path,
                &sid,
                virtual_options.as_ref().map_or(
                    mh_acp::worktree::WorkspaceBackend::Native(
                        mh_acp::worktree::CowWorktreeOptions {
                            enabled: cfg.git.enable_os_cow_reflinks,
                            seed_dirs: &cow_seed_dirs,
                        },
                    ),
                    mh_acp::worktree::WorkspaceBackend::Vfs,
                ),
            )
            .await
            .map_err(|e| {
                err_resp(
                    StatusCode::CONFLICT,
                    format!("Could not create the session's isolated Git worktree: {e}"),
                )
            })?,
        )
    } else {
        None
    };

    let params = CreateSessionParams {
        id: Some(sid.clone()),
        project_id,
        title: clean_title,
        base_branch: integration.as_ref().and_then(|int| int.base_branch.clone()),
        base_commit_sha: integration.as_ref().map(|int| int.base_commit_sha.clone()),
        integration_branch: integration.as_ref().map(|int| int.branch.clone()),
        integration_wt_path: integration
            .as_ref()
            .map(|int| dunce::simplified(&int.path).to_string_lossy().into_owned()),
        isolation_mode: if want_worktree {
            IsolationMode::WorktreePerMember
        } else {
            IsolationMode::SharedCwd
        },
        orchestrator_member: orch,
        confirm_before_dispatch: body.confirm_before_dispatch.unwrap_or(false),
        max_hops: cfg.switch.max_agent_hops_per_user_turn,
        permission_policy: body
            .permission_policy
            .unwrap_or_else(|| PermissionPolicy::parse(&cfg.switch.default_permission_policy)),
    };
    let mut cleanup_adapter = None;
    let history = if let Some(source) = imported {
        let native_id = &source.transcript.session.native_id;
        let fork = state
            .switch
            .fork_native_conversation(
                &params,
                &root_path,
                &source.adapter_id,
                source.adapter.clone(),
                native_id,
            )
            .await;
        let source_reference =
            mh_acp::store_profile_session(source.adapter.profile_dir.as_deref(), native_id);
        let fork_reference = match fork {
            Ok(reference) => {
                cleanup_adapter = Some(source.adapter);
                Some(reference)
            }
            Err(error) => {
                tracing::debug!(adapter = %source.adapter_id, %error, "Native import will use fresh context");
                None
            }
        };
        Some(mh_store::native_import::ImportHistory {
            adapter_id: source.adapter_id,
            source_reference,
            fork_reference,
            transcript: source.transcript,
        })
    } else {
        None
    };
    let created =
        state
            .switch
            .store
            .create_session_with_history(params, initial_members, history.as_ref());
    match created {
        Ok((session, members)) => {
            if let Some(workspace) = managed_workspace {
                let _ = workspace.keep();
            }
            let _ = state.switch.events_tx.send(WsEvent::SessionUpdated {
                session: session.clone(),
            });
            Ok(Json(json!({ "session": session, "members": members })))
        }
        Err(error) => {
            if let (Some(adapter), Some(fork)) = (
                cleanup_adapter,
                history.and_then(|history| history.fork_reference),
            ) {
                mh_acp::supervisor::update_harness_conversations(
                    &adapter,
                    mh_acp::supervisor::HarnessConversationAction::Delete,
                    &[fork],
                )
                .await;
            }
            if managed_workspace.is_none()
                && let Some(int) = integration
                && let Err(cleanup) = if ssh {
                    prune_session_worktrees(&root_path, &sid).await
                } else {
                    mh_acp::worktree::discard_new_integration_worktree(&root_path, &int).await
                }
            {
                return Err(err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("{error}. Could not remove the new session worktree: {cleanup}"),
                ));
            }
            Err(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                error.to_string(),
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct ForkSessionQuery {
    through_seq: Option<i64>,
}

pub async fn fork_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<ForkSessionQuery>,
) -> ApiResult<Value> {
    // Keep the snapshot and its cleanup running if the requesting tab disconnects.
    let session = tokio::spawn(async move {
        let session = state
            .switch
            .fork_group_chat_at(&session_id, query.through_seq)
            .await?;
        let _ = state.switch.events_tx.send(WsEvent::SessionUpdated {
            session: session.clone(),
        });
        Ok(session)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(map_switch_err)?;
    Ok(Json(json!({ "session": session })))
}

#[derive(Deserialize)]
pub struct SessionDetailQuery {
    pub view: Option<String>,
}

pub(crate) fn require_group_chat(
    state: &AppState,
    id: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    let session = state
        .switch
        .store
        .get_session(id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    if session.side_chat_parent_id.is_some() {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Side chats use the group chat’s read-only workspace.",
        ));
    }
    Ok(())
}

pub async fn list_side_chats(
    State(state): State<AppState>,
    AxumPath(parent_id): AxumPath<String>,
) -> ApiResult<Value> {
    let sessions = state
        .switch
        .store
        .list_side_chats(&parent_id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    Ok(Json(json!({"sessions": sessions})))
}

#[derive(Deserialize)]
pub struct CreateSideChatRequest {
    member: Option<String>,
    title: Option<String>,
}

pub async fn create_side_chat(
    State(state): State<AppState>,
    AxumPath(parent_id): AxumPath<String>,
    Json(body): Json<CreateSideChatRequest>,
) -> ApiResult<Value> {
    let runtime = state
        .switch
        .runtime(&parent_id)
        .await
        .map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let store = &state.switch.store;
    let parent = store
        .get_session(&parent_id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    if parent.archived_at.is_some() || parent.side_chat_parent_id.is_some() {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Open an active group chat to start a side chat.",
        ));
    }
    let cfg = state.switch.config.read().await.clone();
    let ready = state.switch.chat_adapter_ids(&cfg).await;
    let mut members = store
        .list_members(&parent_id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    members.retain(|member| ready.contains(&member.adapter_id));
    let member = if let Some(handle) = body.member.as_deref() {
        members
            .iter()
            .find(|member| member.handle == handle.trim_start_matches('@'))
    } else {
        members
            .iter()
            .find(|member| Some(member.handle.as_str()) == parent.orchestrator_member.as_deref())
            .or_else(|| members.first())
    }
    .ok_or_else(|| {
        err_resp(
            StatusCode::CONFLICT,
            "The selected agent is unavailable for a side chat.",
        )
    })?;
    let title: String = body
        .title
        .as_deref()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(70)
        .collect();
    let title = if title.is_empty() {
        format!("Side chat with @{}", member.handle)
    } else {
        title
    };
    let session = store
        .create_side_chat(&parent, member, &title)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    Ok(Json(json!({"session": session})))
}

#[derive(Deserialize)]
pub struct SwitchSideChatMember {
    handle: String,
}

pub async fn switch_side_chat_member(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SwitchSideChatMember>,
) -> ApiResult<Value> {
    let engine = &state.switch;
    let runtime = engine.runtime(&id).await.map_err(map_switch_err)?;
    let _routing = runtime.side_chat_route.lock().await;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let side = engine
        .store
        .get_session(&id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let parent = side
        .side_chat_parent_id
        .as_deref()
        .ok_or_else(|| err_resp(StatusCode::CONFLICT, "Select an agent from a side chat."))?;
    if runtime
        .chains
        .lock()
        .await
        .values()
        .any(|chain| chain.has_pending_turns())
    {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Wait for the current side-chat turn to finish.",
        ));
    }
    let member = engine
        .store
        .get_member(parent, body.handle.trim_start_matches('@'))
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let cfg = engine.config.read().await.clone();
    if !engine
        .chat_adapter_ids(&cfg)
        .await
        .contains(&member.adapter_id)
    {
        return Err(unavailable_member_adapter(&member.adapter_id));
    }
    let adapter_changed = engine
        .store
        .get_member(&id, &member.handle)
        .is_ok_and(|previous| previous.adapter_id != member.adapter_id);
    let session = engine
        .store
        .switch_side_chat_member(&id, &member)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    if adapter_changed {
        engine.supervisor.retire_member(&id, &member.handle).await;
    }
    let _ = engine.events_tx.send(WsEvent::SessionUpdated {
        session: session.clone(),
    });
    let _ = engine
        .events_tx
        .send(WsEvent::SessionRosterChanged { session_id: id });
    Ok(Json(json!({"session": session})))
}

pub async fn get_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<SessionDetailQuery>,
) -> ApiResult<Value> {
    let sess = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    let cfg = state.switch.config.read().await.clone();
    let ready = state.switch.chat_adapter_ids(&cfg).await;
    let mut all_members = state
        .switch
        .store
        .list_members(&session_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Add newly available defaults and preserve the member records and history of signed-out adapters.
    for (id, a) in &cfg.adapters {
        if sess.forked_from.is_none()
            && sess.side_chat_parent_id.is_none()
            && ready.contains(id)
            && !all_members.iter().any(|m| m.handle == *id)
            && let Some(created) = state
                .switch
                .store
                .provision_default_member(&session_id, id, &a.display_name)
                .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        {
            all_members.push(created);
        }
    }

    let members: Vec<_> = all_members
        .into_iter()
        .filter(|m| ready.contains(&m.adapter_id))
        .filter(|m| {
            sess.side_chat_parent_id.is_none()
                || sess
                    .orchestrator_member
                    .as_deref()
                    .is_none_or(|handle| handle == m.handle)
        })
        .collect();

    let rules = state
        .switch
        .store
        .list_permission_rules(&session_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let statuses = state.switch.get_member_statuses(&session_id).await;
    let pending_perms = state.switch.list_pending_permissions(&session_id).await;
    let mut discovered_options = std::collections::BTreeMap::new();
    for m in &members {
        let opts = state
            .switch
            .supervisor
            .get_discovered_options(&session_id, &m.handle)
            .await;
        if !opts.is_empty() {
            discovered_options.insert(m.handle.clone(), opts);
        }
    }
    let runtime = state.switch.get_runtime(&session_id).await;
    let hop_paused = if let Some(runtime) = runtime {
        runtime
            .chains
            .lock()
            .await
            .values()
            .filter(|chain| !chain.cancelled && chain.paused_targets().len() > 0)
            .min_by_key(|chain| &chain.chain_id)
            .map(|chain| {
                json!({
                    "chain_id": chain.chain_id,
                    "hops_used": chain.hops_used,
                    "max_hops": chain.max_hops,
                    "pending_targets": chain.paused_targets().collect::<Vec<_>>()
                })
            })
    } else {
        None
    };
    let mut detail = json!({
        "session": sess,
        "members": members,
        "permission_rules": rules,
        "statuses": statuses,
        "pending_permissions": pending_perms,
        "hop_paused": hop_paused,
        "discovered_options": discovered_options,
    });
    if query.view.as_deref() == Some("chat") {
        detail["messages"] = json!(chat_page(&state, &session_id, None, 150).await?);
        detail["monitor"] = json!(state.switch.monitor_state(&session_id).await.ok());
    } else {
        detail["context"] = json!(state.switch.compute_session_context(&session_id).await.ok());
    }
    Ok(Json(detail))
}

#[derive(Debug, Deserialize)]
pub struct PatchSessionRequest {
    pub title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub orchestrator_member: Option<Option<String>>,
    pub confirm_before_dispatch: Option<bool>,
    pub max_hops: Option<u32>,
    pub permission_policy: Option<PermissionPolicy>,
    pub archived: Option<bool>,
    pub pinned: Option<bool>,
    pub guidance_mode: Option<GuidanceMode>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub check_command_override: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub workspace_backend_override: Option<Option<mh_core::WorkspaceBackendKind>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub active_whiteboard_id: Option<Option<String>>,
}

#[derive(Debug, Deserialize)]
pub struct PatchProjectRequest {
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub check_command: Option<Option<String>>,
    pub cow_seed_dirs: Option<Vec<String>>,
    pub workspace_backend: Option<mh_core::WorkspaceBackendKind>,
}

pub async fn vfs_status() -> Json<Value> {
    Json(json!({"status":mh_acp::virtual_worktrees::probe_vfs_driver()}))
}

fn validate_vfs_backend(
    kind: Option<mh_core::WorkspaceBackendKind>,
    git: bool,
) -> Result<(), (StatusCode, Json<Value>)> {
    if kind == Some(mh_core::WorkspaceBackendKind::Vfs) {
        if !git {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Virtual worktrees require an isolated Git workspace.",
            ));
        }
        let status = mh_acp::virtual_worktrees::probe_vfs_driver();
        if !status.available {
            return Err(err_resp(StatusCode::CONFLICT, status.detail));
        }
    }
    Ok(())
}

fn validate_check_command(
    command: Option<Option<String>>,
) -> Result<Option<Option<String>>, (StatusCode, Json<Value>)> {
    if command
        .as_ref()
        .and_then(Option::as_ref)
        .is_some_and(|command| command.contains('\0'))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Check commands cannot contain NUL.",
        ));
    }
    Ok(command.map(|command| command.map(|command| command.trim().to_owned())))
}

pub async fn patch_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<PatchProjectRequest>,
) -> ApiResult<Value> {
    let project = state
        .switch
        .store
        .get_project(&project_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    state
        .switch
        .project_workspace_root(&project)
        .map_err(map_switch_err)?;
    validate_vfs_backend(body.workspace_backend, project.is_git_repo)?;
    if project.kind == mh_core::ProjectKind::Ssh
        && (body.workspace_backend == Some(mh_core::WorkspaceBackendKind::Native)
            || body
                .cow_seed_dirs
                .as_ref()
                .is_some_and(|dirs| !dirs.is_empty()))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH projects use virtual worktrees with no local seed directories.",
        ));
    }
    let cow_seed_dirs = body
        .cow_seed_dirs
        .as_deref()
        .map(mh_core::normalize_cow_seed_dirs)
        .transpose()
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    let project = state
        .switch
        .store
        .patch_project(
            &project_id,
            PatchProjectParams {
                check_command: validate_check_command(body.check_command)?,
                cow_seed_dirs,
                workspace_backend: body.workspace_backend,
            },
        )
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let _ = state.switch.events_tx.send(WsEvent::ProjectsChanged);
    Ok(Json(json!({"project":project})))
}

fn deserialize_orchestrator_patch<'de, D, T>(value: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(value).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_handles_accept_only_the_roster_namespace() {
        assert!(validate_member_handle("review-bot_2").is_ok());
        for handle in [
            "",
            "all",
            "orchestrator",
            "ReviewBot",
            "vfs:_integration",
            "peer/bot",
            &"a".repeat(49),
        ] {
            assert_eq!(
                validate_member_handle(handle).unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn orphan_fork_ids_are_only_managed_inside_project_worktree_roots() {
        assert!(is_managed_workspace_name("s_abcdef123456", false));
        assert!(!is_managed_workspace_name("s_abcdef123456", true));
        assert!(is_managed_workspace_name("s_ab12345678", true));
        assert!(!is_managed_workspace_name("s_pers_onal_1", false));
        assert!(!StorageScan::Caches.includes(Some(false)));
        assert!(!StorageScan::Archived.includes(Some(false)));
    }

    #[test]
    fn orchestrator_patch_can_leave_set_or_clear_the_member() {
        for (body, expected) in [
            (json!({}), None),
            (json!({"orchestrator_member": null}), Some(None)),
            (
                json!({"orchestrator_member": "codex"}),
                Some(Some("codex".into())),
            ),
        ] {
            let patch: PatchSessionRequest = serde_json::from_value(body).unwrap();
            assert_eq!(patch.orchestrator_member, expected);
        }
    }
}

pub async fn patch_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<PatchSessionRequest>,
) -> ApiResult<Value> {
    require_group_chat(&state, &session_id)?;
    let check_command_override = validate_check_command(body.check_command_override)?;
    let runtime = state
        .switch
        .runtime(&session_id)
        .await
        .map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    if let Some(Some(handle)) = body.orchestrator_member.as_ref() {
        state
            .switch
            .store
            .get_member(&session_id, handle)
            .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    }
    let existing = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;

    if body.workspace_backend_override.flatten() == Some(mh_core::WorkspaceBackendKind::Native)
        && let Some(project) = &existing.project_id
        && state
            .switch
            .store
            .get_project(project)
            .is_ok_and(|project| project.kind == mh_core::ProjectKind::Ssh)
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH projects require virtual worktrees.",
        ));
    }
    validate_vfs_backend(
        body.workspace_backend_override.flatten(),
        existing.isolation_mode == IsolationMode::WorktreePerMember,
    )?;
    if let Some(Some(wb_id)) = body.active_whiteboard_id.as_ref() {
        let board = state
            .switch
            .store
            .get_whiteboard(wb_id)
            .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
        let same_owner = if let Some(pid) = existing.project_id.as_deref() {
            board.summary.project_id.as_deref() == Some(pid) && board.summary.session_id.is_none()
        } else {
            board.summary.project_id.is_none()
                && board.summary.session_id.as_deref() == Some(existing.id.as_str())
        };
        if !same_owner || board.summary.archived_at.is_some() {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Selected whiteboard is not active in this workspace.",
            ));
        }
    }
    let mut archived_at_patch: Option<Option<i64>> = None;
    let mut recovery_warnings = Vec::new();
    let _shell_cleanup;
    let _reservations;
    if let Some(archive) = body.archived {
        if archive && existing.archived_at.is_none() {
            for child in state
                .switch
                .store
                .list_side_chats(&session_id)
                .map_err(SwitchError::from)
                .map_err(map_switch_err)?
            {
                state.switch.cancel_all_in_session(&child.id).await;
            }
            let repo_root = state
                .switch
                .resolve_session_repo_root(&existing)
                .map_err(map_switch_err)?;
            _shell_cleanup = close_session_processes(&state, &session_id).await?;
            _reservations = match reserve_worktree_cleanup(&state, &session_id, &runtime).await {
                Ok(reservations) => reservations,
                Err(error) => {
                    state.switch.supervisor.reopen_session(&session_id).await;
                    return Err(error);
                }
            };
            match cleanup_session_checkouts(
                &repo_root,
                &session_id,
                &state.switch.app_paths.data_dir,
                CleanupIntent::Archive(&existing.title),
            )
            .await
            {
                Ok(locations) => recovery_warnings = locations,
                Err(error) => {
                    state.switch.supervisor.reopen_session(&session_id).await;
                    return Err(err_resp(
                        StatusCode::CONFLICT,
                        format!("Could not archive the session: {error}"),
                    ));
                }
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            archived_at_patch = Some(Some(now_ms));
        } else if !archive && existing.archived_at.is_some() {
            if existing.isolation_mode == IsolationMode::WorktreePerMember {
                let repo_root = state
                    .switch
                    .resolve_session_repo_root(&existing)
                    .map_err(map_switch_err)?;
                let mut restored = existing.clone();
                if let Some(kind) = body.workspace_backend_override {
                    restored.workspace_backend_override = kind;
                }
                let vfs = if state
                    .switch
                    .workspace_backend_kind(&restored)
                    .map_err(map_switch_err)?
                    == mh_core::WorkspaceBackendKind::Vfs
                {
                    Some(
                        state
                            .switch
                            .vfs_options(&session_id, "_integration")
                            .await
                            .map_err(map_switch_err)?,
                    )
                } else {
                    None
                };
                let int = if mh_acp::ssh_worktrees::is_remote(&repo_root) {
                    mh_acp::ssh_worktrees::ensure_integration(
                        &repo_root,
                        &session_id,
                        &state.switch.app_paths.data_dir,
                    )
                    .await
                } else {
                    mh_acp::worktree::ensure_integration_with_backend(
                        &repo_root,
                        &session_id,
                        vfs.as_ref().map_or(
                            mh_acp::worktree::WorkspaceBackend::Native(Default::default()),
                            mh_acp::worktree::WorkspaceBackend::Vfs,
                        ),
                    )
                    .await
                }
                .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
                let int_wt = dunce::simplified(&int.path).to_string_lossy().into_owned();
                state
                    .switch
                    .store
                    .update_session_git_state(
                        &session_id,
                        existing
                            .base_branch
                            .as_deref()
                            .or(int.base_branch.as_deref()),
                        existing
                            .base_commit_sha
                            .as_deref()
                            .or(Some(int.base_commit_sha.as_str())),
                        Some(&int.branch),
                        Some(&int_wt),
                        existing.isolation_mode,
                    )
                    .map_err(|error| {
                        err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                    })?;
            }
            archived_at_patch = Some(None);
        }
    }

    let patched = state.switch.store.patch_session(
        &session_id,
        PatchSessionParams {
            title: body.title,
            orchestrator_member: body.orchestrator_member,
            confirm_before_dispatch: body.confirm_before_dispatch,
            max_hops: body.max_hops,
            permission_policy: body.permission_policy,
            working_summary: None,
            archived_at: archived_at_patch,
            pinned: body.pinned,
            guidance_mode: body.guidance_mode,
            check_command_override,
            workspace_backend_override: body.workspace_backend_override,
            active_whiteboard_id: body.active_whiteboard_id,
        },
    );
    if matches!(archived_at_patch, Some(Some(_))) && patched.is_err() {
        state.switch.supervisor.reopen_session(&session_id).await;
    }
    let sess = patched.map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    recovery_warnings.extend(match archived_at_patch {
        Some(Some(_)) => {
            sync_harness_conversations(&state, &session_id, HarnessConversationAction::Archive)
                .await
        }
        Some(None) => {
            let warnings =
                sync_harness_conversations(&state, &session_id, HarnessConversationAction::Restore)
                    .await;
            state.switch.supervisor.reopen_session(&session_id).await;
            warnings
        }
        None => Vec::new(),
    });
    let _ = state.switch.events_tx.send(WsEvent::SessionUpdated {
        session: sess.clone(),
    });
    Ok(Json(
        json!({ "session": sess, "harness_warnings": recovery_warnings }),
    ))
}

async fn sync_harness_conversations(
    state: &AppState,
    session_id: &str,
    action: HarnessConversationAction,
) -> Vec<String> {
    let verb = match action {
        HarnessConversationAction::Archive => "archive",
        HarnessConversationAction::Restore => "restore",
        HarnessConversationAction::Delete => "delete",
    };
    let references = match state.switch.store.list_harness_conversations(session_id) {
        Ok(references) => references,
        Err(error) => {
            tracing::warn!(%error, session_id, "Could not load recorded harness conversations");
            return vec![format!(
                "Couldn’t find the harness conversations to {verb}."
            )];
        }
    };
    let mut by_adapter = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (adapter, reference) in references {
        by_adapter.entry(adapter).or_default().push(reference);
    }
    let adapters = state.switch.config.read().await.adapters.clone();
    let mut warnings = Vec::new();
    for (id, references) in by_adapter {
        let Some(adapter) = adapters.get(&id) else {
            warnings.push(format!("Couldn’t {verb} conversations for @{id}."));
            continue;
        };
        if matches!(
            adapter.quota_provider.as_str(),
            "codex_local" | "claude_local"
        ) || (adapter.quota_provider == "google_local"
            && matches!(action, HarnessConversationAction::Delete))
        {
            let _activity = state
                .switch
                .supervisor
                .adapter_activity(&id)
                .await
                .read_owned()
                .await;
            if !update_harness_conversations(adapter, action, &references).await {
                warnings.push(format!(
                    "{} couldn’t {verb} all linked conversations.",
                    adapter.display_name
                ));
            }
        } else if adapter.quota_provider == "google_local" {
            if matches!(action, HarnessConversationAction::Archive) {
                warnings.push(format!("The group chat was archived in Meta-Harness. {} keeps its native conversation available for restore.", adapter.display_name));
            }
        } else {
            warnings.push(format!(
                "{} keeps its own conversation history.",
                adapter.display_name
            ));
        }
    }
    warnings
}

#[derive(Debug, Deserialize)]
pub struct PatchMemberConfigRequest {
    pub display_name: Option<String>,
    pub persona_prompt: Option<String>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub active_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub active_effort: Option<Option<String>>,
    pub read_only: Option<bool>,
    pub writable_paths: Option<Vec<String>>,
    pub read_only_paths: Option<Vec<String>>,
}

pub async fn patch_member_config(
    State(state): State<AppState>,
    AxumPath((session_id, handle)): AxumPath<(String, String)>,
    Json(body): Json<PatchMemberConfigRequest>,
) -> ApiResult<Value> {
    let store = &state.switch.store;
    let display_name = body.display_name.as_deref().map(str::trim);
    let persona_prompt = body.persona_prompt.as_deref().map(str::trim);
    let identity_changed = display_name.is_some() || persona_prompt.is_some();
    if identity_changed {
        require_group_chat(&state, &session_id)?;
        if display_name.is_some_and(|name| {
            name.is_empty() || name.len() > 128 || name.chars().any(char::is_control)
        }) || persona_prompt.is_some_and(|prompt| prompt.len() > 16_000 || prompt.contains('\0'))
        {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Enter a valid display name and guidance.",
            ));
        }
    }
    let settings = if body.read_only.is_some()
        || body.writable_paths.is_some()
        || body.read_only_paths.is_some()
    {
        require_group_chat(&state, &session_id)?;
        let mut access = store
            .get_member(&session_id, &handle)
            .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?
            .access;
        if let Some(value) = body.read_only {
            access.read_only = value;
        }
        if let Some(value) = body.writable_paths {
            access.writable_paths = value;
        }
        if let Some(value) = body.read_only_paths {
            access.read_only_paths = value;
        }
        Some(
            access
                .validate()
                .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?,
        )
    } else {
        None
    };
    if identity_changed {
        store
            .update_member_identity(&session_id, &handle, display_name, persona_prompt)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
    }
    if let Some(access) = &settings {
        store
            .update_member_access(&session_id, &handle, access)
            .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    }
    let final_member = state
        .switch
        .store
        .update_member_model_effort(
            &session_id,
            &handle,
            body.active_model.as_ref().map(|o| o.as_deref()),
            body.active_effort.as_ref().map(|o| o.as_deref()),
        )
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;

    let statuses = state.switch.get_member_statuses(&session_id).await;
    if settings.is_some() || identity_changed {
        let _ = state.switch.events_tx.send(WsEvent::SessionRosterChanged {
            session_id: session_id.clone(),
        });
    }
    let (status, turn_id) = statuses
        .get(&handle)
        .cloned()
        .unwrap_or((MemberStatus::Hibernated, None));
    let _ = state.switch.events_tx.send(WsEvent::MemberStatusChanged {
        session_id: session_id.clone(),
        handle: handle.clone(),
        status,
        active_model: final_member.active_model.clone(),
        active_effort: final_member.active_effort.clone(),
        turn_id,
    });
    Ok(Json(json!({ "member": final_member })))
}

pub async fn get_session_context_handler(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
) -> ApiResult<Value> {
    let report = state
        .switch
        .compute_session_context(&session_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "context": report })))
}

#[derive(Deserialize)]
pub struct DraftContextRequest {
    text: String,
    model: Option<String>,
}

pub async fn estimate_draft_context(Json(body): Json<DraftContextRequest>) -> ApiResult<Value> {
    if body.text.len() > 128 * 1024 {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Draft exceeds the token count limit.",
        ));
    }
    let tokens = tokio::task::spawn_blocking(move || {
        mh_core::TokenizerFamily::for_model(body.model.as_deref()).estimate(&body.text)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(Json(json!({ "tokens": tokens })))
}

pub async fn compact_session_handler(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
) -> ApiResult<Value> {
    let msg = state
        .switch
        .compact_session(&session_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "message": msg })))
}

pub async fn delete_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
) -> ApiResult<Value> {
    // Closing the browser or abandoning the request must not interrupt cleanup.
    tokio::spawn(async move {
        let runtime = state
            .switch
            .runtime(&session_id)
            .await
            .map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = state
            .switch
            .store
            .get_session(&session_id)
            .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
        let warnings = remove_session(&state, &session).await?;
        Ok(Json(
            json!({ "deleted": true, "harness_warnings": warnings }),
        ))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn remove_session(
    state: &AppState,
    session: &Session,
) -> Result<Vec<String>, (StatusCode, Json<Value>)> {
    let session_id = &session.id;
    let children = state
        .switch
        .store
        .list_side_chats(session_id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    for child in &children {
        state.switch.cancel_all_in_session(&child.id).await;
    }
    let runtime = state
        .switch
        .runtime(session_id)
        .await
        .map_err(map_switch_err)?;
    let _shell_cleanup = close_session_processes(state, session_id).await?;
    let _reservations = match reserve_worktree_cleanup(state, session_id, &runtime).await {
        Ok(reservations) => reservations,
        Err(error) => {
            state.switch.supervisor.reopen_session(session_id).await;
            return Err(error);
        }
    };
    let preserved = async {
        if session.side_chat_parent_id.is_some() {
            return Ok(Vec::new());
        }
        let root = state.switch.resolve_session_repo_root(session)?;
        let mut warnings = cleanup_session_checkouts(
            &root,
            session_id,
            &state.switch.app_paths.data_dir,
            CleanupIntent::Delete,
        )
        .await
        .map_err(SwitchError::from)?;
        if session.project_id.is_none() {
            let retain = !warnings.is_empty()
                || quick_workspace_needs_preservation(
                    &root,
                    session_id,
                    session.base_branch.as_deref(),
                )
                .await?;
            if let Some(path) = finish_quick_workspace(
                &root,
                &state.switch.app_paths.workspaces_dir,
                session_id,
                retain,
            )
            .await?
            {
                warnings.push(format!(
                    "Preserved the Quick Session workspace at {}.",
                    path.display()
                ));
            }
        } else {
            remove_session_git_refs(&root, session_id)
                .await
                .map_err(SwitchError::from)?;
        }
        Ok::<_, SwitchError>(warnings)
    }
    .await;
    let mut warnings = match preserved {
        Ok(warnings) => warnings,
        Err(error) => {
            state.switch.supervisor.reopen_session(session_id).await;
            return Err(err_resp(
                StatusCode::CONFLICT,
                format!("Could not delete the session safely: {error}"),
            ));
        }
    };
    warnings.extend(
        sync_harness_conversations(state, session_id, HarnessConversationAction::Delete).await,
    );
    for child in &children {
        state.switch.supervisor.shutdown_session(&child.id).await;
        warnings.extend(
            sync_harness_conversations(state, &child.id, HarnessConversationAction::Delete).await,
        );
    }
    if let Err(error) = state.switch.delete_session_state(session_id).await {
        state.switch.supervisor.reopen_session(session_id).await;
        for child in &children {
            state.switch.supervisor.reopen_session(&child.id).await;
        }
        return Err(with_prior_recovery(map_switch_err(error), &warnings));
    }
    let _ = state.switch.events_tx.send(WsEvent::SessionDeleted {
        session_id: session_id.clone(),
    });
    for child in children {
        let _ = state.switch.events_tx.send(WsEvent::SessionDeleted {
            session_id: child.id,
        });
    }
    Ok(warnings)
}

const WEB_SHELL_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

// Callers hold the lifecycle lock. Cancel ACP first so an SSH shell can
// finish synchronizing even when an agent still holds the remote checkout.
async fn close_session_processes(
    state: &AppState,
    session_id: &str,
) -> Result<crate::pty::PtyCloseGuard, (StatusCode, Json<Value>)> {
    state.switch.cancel_all_in_session(session_id).await;
    let (shells, ()) = tokio::join!(
        state
            .terminals
            .close_session(session_id, WEB_SHELL_CLOSE_TIMEOUT),
        state.switch.supervisor.shutdown_session(session_id),
    );
    match shells {
        Ok(guard) => Ok(guard),
        Err(error) => {
            state.switch.supervisor.reopen_session(session_id).await;
            Err(err_resp(StatusCode::CONFLICT, error.to_string()))
        }
    }
}

fn with_prior_recovery(
    (status, Json(mut body)): (StatusCode, Json<Value>),
    warnings: &[String],
) -> (StatusCode, Json<Value>) {
    if !warnings.is_empty() {
        let message = body["error"]
            .as_str()
            .unwrap_or("Workspace cleanup failed.");
        body["error"] = json!(format!("{message}\n{}", warnings.join("\n")));
        body["harness_warnings"] = json!(warnings);
    }
    (status, Json(body))
}

async fn reserve_worktree_cleanup<'a>(
    state: &AppState,
    session_id: &str,
    runtime: &'a mh_switch::router::SessionRuntime,
) -> Result<mh_switch::router::CheckoutCleanupGuard<'a>, (StatusCode, Json<Value>)> {
    let members = state
        .switch
        .store
        .list_members(session_id)
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    runtime.wait_for_checkout_cleanup(
        members.iter().map(|member| member.handle.as_str()),
        tokio::time::Instant::now() + Duration::from_secs(8),
    ).await.map_err(|blocker| {
        tracing::debug!(%session_id, %blocker, "Timed out waiting for worktree cleanup");
        err_resp(
            StatusCode::CONFLICT,
            format!("A turn is still finishing workspace changes. Try again after it finishes. Waiting for {blocker}."),
        )
    })
}

fn worktree_cleanup_busy() -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::CONFLICT,
        "A turn is still finishing workspace changes. Try again after it finishes.",
    )
}

async fn finish_quick_workspace(
    root: &Path,
    workspace_root: &Path,
    session: &str,
    retain: bool,
) -> Result<Option<PathBuf>, SwitchError> {
    let root = root.to_owned();
    let base = workspace_root.to_owned();
    let session = session.to_owned();
    tokio::task::spawn_blocking(move || {
        let base = dunce::canonicalize(base)?;
        let actual = match dunce::canonicalize(&root) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if actual.parent() != Some(base.as_path())
            || actual.file_name() != Some(session.as_ref())
            || root.symlink_metadata()?.is_symlink()
        {
            return Err(SwitchError::Validation(
                "The Quick Session path no longer identifies its managed workspace.".into(),
            ));
        }
        if !retain {
            std::fs::remove_dir_all(&actual)?;
            return Ok(None);
        }
        let recovery = base.join(".mh-recovered");
        mh_core::scoped_file::create_dir_all(&recovery)?;
        let saved = recovery.join(format!("{session}-{}", uuid::Uuid::new_v4().simple()));
        mh_core::scoped_file::rename(&actual, &saved)?;
        Ok(Some(saved))
    })
    .await
    .map_err(std::io::Error::other)?
}

pub(crate) fn unavailable_member_adapter(id: &str) -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::BAD_REQUEST,
        format!("Harness '{id}' is unavailable. Check its installation and sign-in in Settings."),
    )
}

fn validate_member_handle(handle: &str) -> Result<(), (StatusCode, Json<Value>)> {
    if !(1..=48).contains(&handle.len())
        || !handle
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
        || matches!(handle, "all" | "orchestrator")
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Use a non-reserved handle of up to 48 lowercase letters, numbers, hyphens, or underscores.",
        ));
    }
    Ok(())
}

pub async fn upsert_session_member(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<CreateMemberInput>,
) -> ApiResult<Value> {
    require_group_chat(&state, &session_id)?;
    let handle = body.handle.trim_start_matches('@').to_string();
    validate_member_handle(&handle)?;
    let cfg = state.switch.config.read().await.clone();
    if !state
        .switch
        .chat_adapter_ids(&cfg)
        .await
        .contains(&body.adapter_id)
    {
        return Err(unavailable_member_adapter(&body.adapter_id));
    }
    let member = state
        .switch
        .store
        .upsert_member(UpsertMemberParams {
            session_id,
            handle: handle.clone(),
            adapter_id: body.adapter_id,
            display_name: body.display_name.unwrap_or(handle),
            role: body.role.unwrap_or(MemberRole::Executor),
            persona_prompt: body.persona_prompt.unwrap_or_default(),
            worktree_branch: None,
            worktree_path: None,
            access: body
                .access
                .validate()
                .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?,
        })
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    let member = if body.active_model.is_some() || body.active_effort.is_some() {
        state
            .switch
            .store
            .update_member_model_effort(
                &member.session_id,
                &member.handle,
                body.active_model.as_deref().map(Some),
                body.active_effort.as_deref().map(Some),
            )
            .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?
    } else {
        member
    };
    let _ = state.switch.events_tx.send(WsEvent::SessionRosterChanged {
        session_id: member.session_id.clone(),
    });
    Ok(Json(json!({ "member": member })))
}

pub async fn delete_session_member(
    State(state): State<AppState>,
    AxumPath((session_id, handle)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    require_group_chat(&state, &session_id)?;
    let runtime = state
        .switch
        .runtime(&session_id)
        .await
        .map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let member_lock = {
        let mut locks = runtime.member_locks.lock().await;
        std::sync::Arc::clone(locks.entry(handle.clone()).or_default())
    };
    let _idle = member_lock.try_lock().map_err(|_| {
        err_resp(
            StatusCode::CONFLICT,
            "Stop this persona's turn before removing it.",
        )
    })?;
    let session = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    state
        .switch
        .store
        .get_member(&session_id, &handle)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    let _shell_cleanup = state
        .terminals
        .close_member(&session_id, &handle, WEB_SHELL_CLOSE_TIMEOUT)
        .await
        .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
    let mut recovery = Vec::new();
    if session.isolation_mode == IsolationMode::WorktreePerMember {
        let _integration = runtime
            .integration_checkout
            .try_write()
            .map_err(|_| worktree_cleanup_busy())?;
        state
            .switch
            .supervisor
            .remove_member(&session_id, &handle)
            .await;
        let root = state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(map_switch_err)?;
        recovery = cleanup_member_checkout(
            &root,
            &session_id,
            &handle,
            &state.switch.app_paths.data_dir,
        )
        .await
        .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
    }
    state
        .switch
        .store
        .delete_member(&session_id, &handle)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    state
        .switch
        .supervisor
        .remove_member(&session_id, &handle)
        .await;
    runtime.member_statuses.write().await.remove(&handle);
    runtime.active_member_chain.write().await.remove(&handle);
    let _ = state
        .switch
        .events_tx
        .send(WsEvent::SessionRosterChanged { session_id });
    Ok(Json(
        json!({ "deleted": true, "harness_warnings": recovery }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    pub before_seq: Option<i64>,
    pub limit: Option<u32>,
}

pub async fn session_reference(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
) -> ApiResult<Value> {
    let session = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    Ok(Json(
        json!({ "id": session.id, "title": session.title, "project_id": session.project_id,
            "side_chat_parent_id": session.side_chat_parent_id }),
    ))
}

#[derive(Deserialize)]
pub struct SearchMessagesQuery {
    q: String,
    project_id: Option<String>,
    session_id: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

pub async fn search_messages(
    State(state): State<AppState>,
    Query(query): Query<SearchMessagesQuery>,
) -> ApiResult<Value> {
    if query.q.len() > 512 {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Search is limited to 512 bytes.",
        ));
    }
    let store = state.switch.store.clone();
    let matches = tokio::task::spawn_blocking(move || {
        store.search_messages(
            &query.q,
            query.project_id.as_deref(),
            query.session_id.as_deref(),
            query.limit.unwrap_or(30),
            query.offset.unwrap_or(0),
        )
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(Json(json!({"results": matches})))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SessionExportFormat {
    #[default]
    Json,
    Markdown,
}

#[derive(Deserialize)]
pub struct SessionExportQuery {
    #[serde(default)]
    format: SessionExportFormat,
}

pub async fn export_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<SessionExportQuery>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let store = state.switch.store.clone();
    let session = store
        .get_session(&session_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    let export = tokio::task::spawn_blocking(move || -> Result<Response, mh_store::StoreError> {
        let members = store.list_members(&session_id)?;
        let rules = store.list_permission_rules(&session_id)?;
        let mut pages = Vec::new();
        let mut before = None;
        loop {
            let page = store.list_messages(&session_id, before, 500)?;
            let complete = page.len() < 500;
            before = page.first().map(|message| message.seq);
            pages.push(page);
            if complete { break; }
        }
        let messages: Vec<_> = pages.into_iter().rev().flatten().collect();
        if matches!(query.format, SessionExportFormat::Markdown) {
            use std::fmt::Write;
            let title = session.title.replace(['\r', '\n'], " ");
            let mut markdown = format!("# {title}\n");
            for message in &messages {
                let author = if message.sender_kind == mh_core::SenderKind::User { "You".into() }
                    else { format!("@{}", message.sender_id.replace(['\r', '\n'], " ")) };
                let _ = write!(markdown, "\n## {author}\n\n{}\n", message.content.trim_end());
            }
            return Ok(([
                (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
                (header::CONTENT_DISPOSITION, "attachment; filename=\"meta-harness-session.md\""),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ], markdown).into_response());
        }
        let mut images = Vec::new();
        for message in &messages {
            let count = message.metadata.get("images").and_then(Value::as_array).map_or(0, Vec::len);
            for index in 0..count {
                if let Some(image) = store.get_message_image(&session_id, &message.id, index as u32)? {
                    images.push(json!({
                        "message_id": message.id, "index": index, "mime_type": image.mime_type, "data": image.encode()
                    }));
                }
            }
        }
        let mut trajectories = Vec::new();
        for trajectory in store.all_session_trajectories(&session_id)? {
            let events = store.list_trajectory_events(&trajectory.turn_id)?;
            trajectories.push(json!({ "turn": trajectory, "events": events }));
        }
        let value = json!({
            "format": "meta-harness.session", "version": 1, "session": session,
            "members": members, "permission_rules": rules, "messages": messages,
            "trajectories": trajectories, "images": images
        });
        Ok(([
            (header::CONTENT_DISPOSITION, "attachment; filename=\"meta-harness-session.json\""),
            (header::CACHE_CONTROL, "no-store"),
        ], Json(value)).into_response())
    }).await.map_err(|_| err_resp(StatusCode::INTERNAL_SERVER_ERROR, "Session export was interrupted."))?
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(export)
}

pub async fn list_messages(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(q): Query<MessagesQuery>,
) -> ApiResult<Value> {
    Ok(Json(
        json!({"messages": chat_page(&state, &session_id, q.before_seq, q.limit.unwrap_or(150)).await?}),
    ))
}

async fn chat_page(
    state: &AppState,
    session_id: &str,
    before: Option<i64>,
    limit: u32,
) -> Result<Vec<mh_core::ChatMessage>, (StatusCode, Json<Value>)> {
    let mut messages = state
        .switch
        .store
        .list_messages(session_id, before, limit)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    state
        .switch
        .mark_inactive_questions(session_id, &mut messages)
        .await;
    Ok(messages)
}

pub async fn answer_question(
    State(state): State<AppState>,
    AxumPath((session_id, question_id)): AxumPath<(String, String)>,
    Json(answer): Json<mh_core::QuestionResponse>,
) -> ApiResult<Value> {
    let message = state
        .switch
        .answer_question(&session_id, &question_id, answer)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "message": message })))
}

#[derive(Deserialize)]
pub struct PostMessageRequest {
    pub content: String,
    pub client_message_id: Option<uuid::Uuid>,
    pub client_time_zone: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub recipient_overrides: HashMap<String, TurnModelSelection>,
    #[serde(default)]
    pub images: Vec<ChatImageInput>,
    #[serde(default)]
    pub attachments: Vec<mh_core::ChatAttachmentInput>,
}

pub async fn post_message(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<PostMessageRequest>,
) -> ApiResult<Value> {
    if body.images.len() > mh_core::MAX_CHAT_IMAGES || body.content.len() > 2 * 1024 * 1024 {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "A message can contain up to four images and 2 MiB of text.",
        ));
    }
    let images = body
        .images
        .into_iter()
        .map(ChatImage::decode)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error))?;
    if body.attachments.len() > mh_core::MAX_CHAT_ATTACHMENTS {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Attach up to four files.",
        ));
    }
    let mut bytes = 0usize;
    let attachments = body
        .attachments
        .into_iter()
        .map(|input| {
            let file = mh_core::ChatAttachment::decode(input)
                .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error))?;
            bytes += file.bytes.len();
            if bytes > mh_core::MAX_TOTAL_ATTACHMENT_BYTES {
                return Err(err_resp(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Files can total up to 15 MiB.",
                ));
            }
            let sha256 = hex::encode(ring::digest::digest(&ring::digest::SHA256, &file.bytes));
            Ok((file, sha256))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // An accepted send must finish routing even if the browser loses its HTTP response.
    let msg = tokio::spawn(async move {
        state
            .switch
            .handle_user_message_with_overrides(
                &session_id,
                body.content,
                TurnModelSelection {
                    model: body.model,
                    effort: body.effort,
                },
                body.recipient_overrides,
                images,
                mh_switch::UserMessageContext {
                    id: body.client_message_id,
                    time_zone: body.client_time_zone,
                    check_fix: false,
                    attachments,
                },
            )
            .await
    })
    .await
    .map_err(|_| {
        err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not process the message",
        )
    })?
    .map_err(map_switch_err)?;
    Ok(Json(json!({ "message": msg })))
}

pub async fn get_message_image(
    State(state): State<AppState>,
    AxumPath((session_id, message_id, index)): AxumPath<(String, String, u32)>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let image = state
        .switch
        .store
        .get_message_image(&session_id, &message_id, index)
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Image not found"))?;
    Ok(([(header::CONTENT_TYPE, image.mime_type)], image.bytes).into_response())
}

pub async fn download_attachment(
    State(state): State<AppState>,
    AxumPath((session, message, attachment)): AxumPath<(String, String, String)>,
) -> Response {
    let store = state.switch.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.download_attachment(&session, &message, &attachment)
    })
    .await;
    match result {
        Ok(Ok(Some((_filename, bytes)))) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CONTENT_DISPOSITION, "attachment"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "sandbox; default-src 'none'",
                ),
                (header::CACHE_CONTROL, "private, no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Ok(None)) => StatusCode::NOT_FOUND.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
pub struct CancelSessionRequest {
    handle: Option<String>,
}

pub async fn cancel_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    body: Option<Json<CancelSessionRequest>>,
) -> ApiResult<Value> {
    let cancelled = if let Some(handle) = body.and_then(|Json(request)| request.handle) {
        state
            .switch
            .cancel_member_turn(&session_id, &handle)
            .await
            .map_err(map_switch_err)?
    } else {
        state.switch.cancel_all_in_session(&session_id).await;
        true
    };
    Ok(Json(json!({ "cancelled": cancelled })))
}

pub async fn resume_turn(
    State(state): State<AppState>,
    AxumPath((session_id, message_id)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    let message = state
        .switch
        .resume_turn(&session_id, &message_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "message": message })))
}

#[derive(Debug, Deserialize)]
pub struct ContinueChainRequest {
    pub extra_hops: Option<u32>,
}

pub async fn continue_chain(
    State(state): State<AppState>,
    AxumPath((session_id, chain_id)): AxumPath<(String, String)>,
    Json(body): Json<ContinueChainRequest>,
) -> ApiResult<Value> {
    state
        .switch
        .continue_chain(&session_id, &chain_id, body.extra_hops.unwrap_or(6))
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "continued": true })))
}

pub async fn confirm_dispatch(
    State(state): State<AppState>,
    AxumPath((session_id, dispatch_id)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    state
        .switch
        .confirm_dispatch(&session_id, &dispatch_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "dispatched": true })))
}

pub async fn cancel_dispatch(
    State(state): State<AppState>,
    AxumPath((session_id, dispatch_id)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    state
        .switch
        .cancel_dispatch(&session_id, &dispatch_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "cancelled": true })))
}

#[derive(Debug, Deserialize)]
pub struct ResolvePermissionRequest {
    pub option_id: String,
    pub allow_pattern: Option<String>,
}

pub async fn resolve_permission(
    State(state): State<AppState>,
    AxumPath((session_id, req_id)): AxumPath<(String, String)>,
    Json(body): Json<ResolvePermissionRequest>,
) -> ApiResult<Value> {
    state
        .switch
        .resolve_permission(&session_id, &req_id, body.option_id, body.allow_pattern)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "resolved": true })))
}

pub async fn delete_permission_rule(
    State(state): State<AppState>,
    AxumPath((session_id, rule_id)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    let deleted = state
        .switch
        .store
        .delete_permission_rule(&session_id, &rule_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !deleted {
        return Err(err_resp(
            StatusCode::NOT_FOUND,
            "Permission rule not found.",
        ));
    }
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Default, Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    summary: bool,
}

pub async fn get_session_diff_handler(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<DiffQuery>,
) -> ApiResult<Value> {
    let sess = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    let repo_root = state
        .switch
        .resolve_session_repo_root(&sess)
        .map_err(map_switch_err)?;
    if sess.archived_at.is_none() && sess.isolation_mode == IsolationMode::WorktreePerMember {
        state
            .switch
            .session_workspace(&sess)
            .await
            .map_err(map_switch_err)?;
    }
    let (Some(wt), Some(br)) = (
        sess.integration_wt_path.as_deref(),
        sess.integration_branch.as_deref(),
    ) else {
        return Ok(Json(json!({
            "diff": null,
            "isolation_mode": sess.isolation_mode
        })));
    };
    if query.summary {
        let summary = mh_acp::get_session_diff_summary(
            &repo_root,
            Path::new(wt),
            sess.base_branch.as_deref(),
            sess.base_commit_sha.as_deref(),
            br,
        )
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
        return Ok(Json(json!({ "diff": summary })));
    }
    let report = get_session_diff(
        &repo_root,
        Path::new(wt),
        sess.base_branch.as_deref(),
        sess.base_commit_sha.as_deref(),
        br,
    )
    .await
    .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "diff": report })))
}

#[derive(Deserialize)]
pub struct FileDiffQuery {
    path: String,
}

pub async fn get_file_diff_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FileDiffQuery>,
) -> ApiResult<Value> {
    let (session, root) = browser_workspace(&state, &id).await?;
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(map_switch_err)?;
    let integration = session.integration_branch.as_deref().ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "This chat has no integration branch.",
        )
    })?;
    let diff = mh_acp::worktree::get_file_diff(
        &repo,
        &root,
        session.base_branch.as_deref(),
        session.base_commit_sha.as_deref(),
        integration,
        &query.path,
    )
    .await
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!({"diff": diff})))
}

#[derive(Deserialize)]
pub struct WorkspaceDirectoryQuery {
    path: Option<String>,
}

#[derive(Deserialize)]
pub struct WorkspaceIndexQuery {
    q: Option<String>,
    limit: Option<usize>,
}

async fn browser_workspace(
    state: &AppState,
    id: &str,
) -> Result<(Session, PathBuf), (StatusCode, Json<Value>)> {
    let session = state
        .switch
        .store
        .get_session(id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let workspace = active_session_workspace(state, &session)
        .await
        .map_err(|(status, error)| err_resp(status, error))?;
    Ok((session, workspace))
}

async fn resolve_local_project_root(
    state: &AppState,
    project_id: &str,
) -> Result<(mh_core::Project, PathBuf), (StatusCode, Json<Value>)> {
    let project = state
        .switch
        .store
        .get_project(project_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    if project.kind == mh_core::ProjectKind::Ssh {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Start a chat to browse files in an SSH project.",
        ));
    }
    let root = state
        .switch
        .project_directory(&project.root_path)
        .map_err(map_switch_err)?;
    Ok((project, root))
}

pub async fn list_project_directory(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<WorkspaceDirectoryQuery>,
) -> ApiResult<Value> {
    let (_, root) = resolve_local_project_root(&state, &id).await?;
    let relative = query.path.unwrap_or_default();
    let entries = tokio::task::spawn_blocking(move || {
        mh_acp::worktree::workspace_directory(&root, &relative)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!({ "entries": entries })))
}

pub async fn project_files_index(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<WorkspaceIndexQuery>,
) -> ApiResult<Value> {
    let (_, root) = resolve_local_project_root(&state, &id).await?;
    let paths = mh_acp::worktree::workspace_file_index(
        &root,
        &root,
        query.q.as_deref().unwrap_or_default(),
        query.limit.unwrap_or(50),
    )
    .await
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!({ "paths": paths })))
}

pub(crate) async fn serve_project_file(
    State(state): State<AppState>,
    AxumPath((project_id, rel_path)): AxumPath<(String, String)>,
    Query(query): Query<SessionFileQuery>,
    method: Method,
) -> Response {
    let (_, root) = match resolve_local_project_root(&state, &project_id).await {
        Ok(found) => found,
        Err((status, Json(err))) => {
            let msg = err["error"]
                .as_str()
                .unwrap_or("project not found")
                .to_owned();
            return (status, msg).into_response();
        }
    };
    let access = if query.preview {
        FileAccess::Preview
    } else {
        FileAccess::Download
    };
    read_directory_file(root, false, &rel_path, access, method).await
}

pub async fn list_workspace_directory(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<WorkspaceDirectoryQuery>,
) -> ApiResult<Value> {
    let (session, root) = browser_workspace(&state, &id).await?;
    let relative = query.path.unwrap_or_default();
    let directory = (root.clone(), relative.clone());
    let mut entries = tokio::task::spawn_blocking(move || {
        mh_acp::worktree::workspace_directory(&directory.0, &directory.1)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(map_switch_err)?;
    if let Err(error) =
        mh_acp::worktree::add_workspace_tree_status(&repo, &root, &relative, &mut entries).await
    {
        tracing::debug!(%error, "Could not load Git status for the file tree");
    }
    Ok(Json(json!({"entries": entries})))
}

#[derive(Deserialize)]
pub struct WorkspaceTreeRequest {
    path: String,
    #[serde(flatten)]
    operation: mh_acp::worktree::WorkspaceFileOperation,
}

pub async fn mutate_workspace_tree(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<WorkspaceTreeRequest>,
) -> ApiResult<Value> {
    tokio::spawn(async move {
        let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let busy = || {
            err_resp(
                StatusCode::CONFLICT,
                "Wait for this workspace’s active turns to finish.",
            )
        };
        let _shared = runtime.try_lock_shared_workspace().map_err(|_| busy())?;
        let _checkout = runtime
            .integration_checkout
            .try_write()
            .map_err(|_| busy())?;
        let _git = runtime.git_merge_lock.lock().await;
        let (session, root) = browser_workspace(&state, &id).await?;
        if session.side_chat_parent_id.is_some() {
            return Err(err_resp(
                StatusCode::FORBIDDEN,
                "Side chats use a read-only workspace.",
            ));
        }
        let repo = state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(map_switch_err)?;
        if mh_acp::ssh_worktrees::is_remote(&repo) {
            return Err(err_resp(
                StatusCode::FORBIDDEN,
                "File tree changes are available in local workspaces.",
            ));
        }
        let path = mh_acp::worktree::mutate_workspace_tree(&root, &body.path, body.operation)
            .await
            .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
        Ok(Json(json!({ "renamed_path": path })))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

pub async fn workspace_files_index(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<WorkspaceIndexQuery>,
) -> ApiResult<Value> {
    let (session, root) = browser_workspace(&state, &id).await?;
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(map_switch_err)?;
    let paths = mh_acp::worktree::workspace_file_index(
        &repo,
        &root,
        query.q.as_deref().unwrap_or_default(),
        query.limit.unwrap_or(50),
    )
    .await
    .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!({"paths": paths})))
}

pub(crate) async fn serve_session_worktree_file(
    State(state): State<AppState>,
    axum::Extension(login): axum::Extension<crate::auth::SessionAccess>,
    AxumPath((session_id, rel_path)): AxumPath<(String, String)>,
    Query(query): Query<SessionFileQuery>,
    uri: axum::http::Uri,
    headers: header::HeaderMap,
    method: Method,
) -> Response {
    if query.edit {
        return editable_workspace_file(&state, &session_id, &rel_path)
            .await
            .unwrap_or_else(IntoResponse::into_response);
    }
    let access = if query.preview {
        FileAccess::Preview
    } else {
        FileAccess::Download
    };
    let mut response =
        read_session_worktree_file(&state, &session_id, &rel_path, access, method).await;
    if query.preview
        && response.status().is_success()
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().starts_with(b"text/html"))
        && let Some(host) = crate::auth::authority_from(&uri, &headers)
        && let Ok(grant) = header::HeaderValue::from_str(&crate::web_preview::issue(
            &session_id,
            &rel_path,
            host.as_str(),
            &login,
        ))
    {
        response
            .headers_mut()
            .insert(crate::web_preview::GRANT_HEADER, grant);
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

pub(crate) enum FileAccess<'a> {
    Download,
    Preview,
    SharedPreview { entry: &'a str },
}

pub(crate) async fn read_session_worktree_file(
    state: &AppState,
    session_id: &str,
    rel_path: &str,
    access: FileAccess<'_>,
    method: Method,
) -> Response {
    let Ok(sess) = state.switch.store.get_session(session_id) else {
        return (StatusCode::NOT_FOUND, "session not found").into_response();
    };
    if state.switch.resolve_session_repo_root(&sess).is_err() {
        return (StatusCode::NOT_FOUND, "session workspace not found").into_response();
    }
    let root = match active_session_workspace(state, &sess).await {
        Ok(root) => root,
        Err(error) => return error.into_response(),
    };
    let uses_direct_vfs = cfg!(windows) && mh_acp::virtual_worktrees::workspace(&root).is_some();
    read_directory_file(root, uses_direct_vfs, rel_path, access, method).await
}

async fn read_directory_file(
    root: PathBuf,
    uses_direct_vfs: bool,
    rel_path: &str,
    access: FileAccess<'_>,
    method: Method,
) -> Response {
    use tokio::io::AsyncReadExt;
    use tokio_util::io::ReaderStream;

    let canonical_root = if uses_direct_vfs {
        root.clone()
    } else {
        let Ok(root) = dunce::canonicalize(&root) else {
            return (StatusCode::NOT_FOUND, "session workspace not found").into_response();
        };
        root
    };
    let cleaned = rel_path.trim_start_matches(['/', '\\']);
    if cleaned.is_empty() {
        return (StatusCode::BAD_REQUEST, "empty path").into_response();
    }
    let resolve_file = |path: PathBuf| {
        if uses_direct_vfs {
            mh_acp::virtual_worktrees::normalized_path_in_registered_checkout(&root, &path)
                .ok()
                .flatten()
        } else {
            dunce::canonicalize(path).ok()
        }
    };
    let Some(candidate) = resolve_file(canonical_root.join(cleaned))
        .filter(|path| path.starts_with(&canonical_root) && (uses_direct_vfs || path.is_file()))
    else {
        return (StatusCode::NOT_FOUND, "file not found").into_response();
    };
    let mime = guess_mime(&candidate.to_string_lossy());
    if let FileAccess::SharedPreview { entry } = access {
        let entry = canonical_root.join(entry.trim_start_matches(['/', '\\']));
        let scoped = resolve_file(entry)
            .and_then(|entry| {
                Some((
                    entry.strip_prefix(&canonical_root).ok()?.to_path_buf(),
                    candidate.strip_prefix(&canonical_root).ok()?,
                ))
            })
            .is_some_and(|(entry, file)| crate::web_preview::permits_file(&entry, file, mime));
        if !scoped {
            return (StatusCode::NOT_FOUND, "file is outside the preview scope").into_response();
        }
    }
    let file = match mh_acp::virtual_worktrees::open_file_in_registered_checkout(&root, &candidate)
        .await
    {
        Ok(Some(file)) => file,
        Ok(None) if !uses_direct_vfs => {
            let Ok(Ok(file)) =
                tokio::task::spawn_blocking(move || mh_core::scoped_file::open_read(&candidate))
                    .await
            else {
                return (StatusCode::FORBIDDEN, "cannot read file").into_response();
            };
            file
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (StatusCode::NOT_FOUND, "file not found").into_response();
        }
        _ => return (StatusCode::FORBIDDEN, "cannot read file").into_response(),
    };
    let file = tokio::fs::File::from_std(file);
    let Ok(metadata) = file.metadata().await else {
        return (StatusCode::FORBIDDEN, "cannot read file").into_response();
    };
    if !metadata.is_file() {
        return (StatusCode::NOT_FOUND, "file not found").into_response();
    }
    let size = metadata.len();
    let limit = match access {
        FileAccess::Download => None,
        FileAccess::Preview
            if !mime.starts_with("text/html")
                && !mime.starts_with("image/")
                && mime != "application/pdf" =>
        {
            // The workspace renders other file types through its 1 MiB text viewer.
            Some(1024 * 1024)
        }
        FileAccess::Preview | FileAccess::SharedPreview { .. } => Some(24 * 1024 * 1024),
    };
    if limit.is_some_and(|limit| size > limit) {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "File is too large to preview.",
        )
            .into_response();
    }
    let preview = limit.is_some();
    let content_policy = if preview && mime.starts_with("text/html") {
        "sandbox allow-scripts; default-src 'none'; script-src 'self' 'unsafe-inline' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; form-action 'none'; base-uri 'none'; frame-ancestors 'self'"
    } else {
        "sandbox; default-src 'none'; base-uri 'none'; frame-ancestors 'self'"
    };
    let body = if method == Method::HEAD {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from_stream(ReaderStream::new(file.take(size)))
    };
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_SECURITY_POLICY, content_policy),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_DISPOSITION,
                if preview { "inline" } else { "attachment" },
            ),
        ],
        body,
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, header::HeaderValue::from(size));
    response
}

#[derive(Deserialize)]
pub struct SessionFileQuery {
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    edit: bool,
}

const INLINE_EDIT_LIMIT: usize = 2 * 1024 * 1024;

fn file_etag(bytes: &[u8]) -> String {
    format!(
        "\"{}\"",
        hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes))
    )
}

async fn editable_file_text(root: &Path, path: &str) -> Result<String, (StatusCode, Json<Value>)> {
    use tokio::io::AsyncReadExt;

    let file = mh_acp::worktree::open_workspace_file(root, path)
        .await
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    let mut buffer = Vec::new();
    tokio::fs::File::from_std(file)
        .take((INLINE_EDIT_LIMIT + 1) as u64)
        .read_to_end(&mut buffer)
        .await
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    if buffer.len() > INLINE_EDIT_LIMIT {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This file exceeds the inline editor limit.",
        ));
    }
    if buffer.contains(&0) {
        return Err(err_resp(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Open a UTF-8 text file to edit.",
        ));
    }
    String::from_utf8(buffer).map_err(|_| {
        err_resp(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Open a UTF-8 text file to edit.",
        )
    })
}

async fn editable_workspace_file(
    state: &AppState,
    id: &str,
    path: &str,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let (session, root) = browser_workspace(state, id).await?;
    let content = editable_file_text(&root, path).await?;
    let etag = file_etag(content.as_bytes());
    let writable = session.side_chat_parent_id.is_none();
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/json; charset=utf-8".to_owned(),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::ETAG, etag.clone()),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'".to_owned(),
            ),
        ],
        Json(json!({"content": content, "etag": etag, "writable": writable})),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct SaveWorkspaceFileRequest {
    content: String,
    expected_etag: Option<String>,
}

pub async fn save_workspace_file(
    State(state): State<AppState>,
    AxumPath((id, path)): AxumPath<(String, String)>,
    Json(body): Json<SaveWorkspaceFileRequest>,
) -> ApiResult<Value> {
    if body.content.len() > INLINE_EDIT_LIMIT {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This file exceeds the inline editor limit.",
        ));
    }
    if body.content.as_bytes().contains(&0) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Save UTF-8 text in the inline editor.",
        ));
    }
    tokio::spawn(async move {
        let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let busy = || err_resp(StatusCode::CONFLICT, "Wait for this workspace’s active turns to finish.");
        let _shared = runtime.try_lock_shared_workspace().map_err(|_| busy())?;
        let _checkout = runtime.integration_checkout.try_write().map_err(|_| busy())?;
        let _git = runtime.git_merge_lock.lock().await;
        let (session, root) = browser_workspace(&state, &id).await?;
        if session.side_chat_parent_id.is_some() {
            return Err(err_resp(
                StatusCode::FORBIDDEN,
                "Side chats use a read-only workspace.",
            ));
        }
        let previous = editable_file_text(&root, &path).await?;
        let current_etag = file_etag(previous.as_bytes());
        if body
            .expected_etag
            .is_some_and(|expected| expected != current_etag)
        {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "This file changed since you opened it.", "current_etag": current_etag
                })),
            ));
        }
        if previous == body.content {
            return Ok(Json(json!({"etag": current_etag})));
        }
        let repo = state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(map_switch_err)?;
        let etag = file_etag(body.content.as_bytes());
        let commit = if mh_acp::ssh_worktrees::is_remote(&repo) {
            Some(mh_acp::ssh_worktrees::commit_remote_file_edit(&root, &path, previous.as_bytes(), body.content.as_bytes())
                .await.map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?)
        } else {
        let verified = mh_acp::worktree::prepare_file_edit(&repo, &root, &path)
            .await
            .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
        let current = editable_file_text(&root, &path).await?;
        if current != previous {
            return Err((StatusCode::CONFLICT, Json(json!({
                "error": "This file changed since you opened it.", "current_etag": file_etag(current.as_bytes())
            }))));
        }
        mh_acp::worktree::replace_workspace_file(&root, &path, body.content.as_bytes().to_vec())
            .await.map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
        if let Some(verified) = verified {
            let head = match mh_acp::worktree::commit_file_edit(&verified, &path).await {
                Ok(head) => head,
                Err(error) => {
                    if editable_file_text(&root, &path)
                        .await
                        .is_ok_and(|text| text == body.content)
                    {
                        mh_acp::worktree::replace_workspace_file(&root, &path, previous.into_bytes())
                            .await.map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                    }
                    return Err(err_resp(StatusCode::CONFLICT, error.to_string()));
                }
            };
            Some(head)
        } else { None }
        };
        if let (Some(head), Some(branch)) = (commit.as_ref(), session.integration_branch.as_deref()) {
                if let Ok(report) = mh_acp::get_session_diff_summary(
                    &repo,
                    &root,
                    session.base_branch.as_deref(),
                    session.base_commit_sha.as_deref(),
                    branch,
                )
                .await
                {
                    let _ = state.switch.events_tx.send(WsEvent::GitBranchUpdated {
                        session_id: id.clone(),
                        integration_branch: branch.to_owned(),
                        ahead_commits: report.ahead_commits,
                        diff_stat: report.diff_stat,
                    });
                }
                state
                    .switch
                    .after_integration_commit(
                        &session,
                        "user-edit",
                        &root,
                        branch,
                        head.clone(),
                        "user",
                    )
                    .await;
            }
        Ok(Json(json!({"etag": etag, "commit": commit})))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

pub(crate) async fn active_session_workspace(
    state: &AppState,
    sess: &Session,
) -> Result<PathBuf, (StatusCode, String)> {
    if sess.archived_at.is_some() {
        return Err((
            StatusCode::CONFLICT,
            "Restore the session before opening its workspace.".into(),
        ));
    }
    state
        .switch
        .session_workspace(sess)
        .await
        .map_err(|error| match error {
            SwitchError::NotFound(_) => (StatusCode::NOT_FOUND, error.to_string()),
            _ => (StatusCode::CONFLICT, error.to_string()),
        })
}

#[derive(Debug, Deserialize)]
pub struct RunCommandRequest {
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
}

pub(crate) async fn run_session_preview_command(
    State(state): State<AppState>,
    axum::Extension(access): axum::Extension<crate::auth::SessionAccess>,
    axum::Extension(slots): axum::Extension<std::sync::Arc<tokio::sync::Semaphore>>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<RunCommandRequest>,
) -> ApiResult<Value> {
    require_group_chat(&state, &session_id)?;
    let _slot = slots.try_acquire_owned().map_err(|_| {
        err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "All command slots are in use.",
        )
    })?;
    let sess = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    let base_root_owned = active_session_workspace(&state, &sess)
        .await
        .map_err(|(status, error)| err_resp(status, error))?;
    let uses_direct_vfs =
        cfg!(windows) && mh_acp::virtual_worktrees::workspace(&base_root_owned).is_some();
    let base_root = if uses_direct_vfs {
        base_root_owned
    } else {
        normalize_path(&base_root_owned)
            .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?
    };
    let base_root = base_root.as_path();
    let resolve_directory = |path: &Path| {
        if uses_direct_vfs {
            mh_acp::virtual_worktrees::directory_in_registered_checkout(base_root, path)
                .ok()
                .flatten()
        } else {
            dunce::canonicalize(path)
                .ok()
                .filter(|path| path.starts_with(base_root) && path.is_dir())
        }
    };
    let cwd = body
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .and_then(|path| resolve_directory(Path::new(path)))
        .unwrap_or_else(|| base_root.to_path_buf());

    let trimmed = body.command.trim();
    if trimmed == "cd" || trimmed.starts_with("cd ") {
        let arg = trimmed
            .strip_prefix("cd")
            .unwrap_or("")
            .trim()
            .trim_matches(|c| c == '"' || c == '\'');
        let target = if arg.is_empty() {
            base_root.to_path_buf()
        } else {
            let p = PathBuf::from(arg);
            if p.is_absolute() { p } else { cwd.join(p) }
        };
        let Some(clean) = resolve_directory(&target) else {
            return Ok(Json(json!({
                "cwd": dunce::simplified(&cwd).to_string_lossy(),
                "exit_code": 1,
                "stdout": "",
                "stderr": format!("cd: cannot access directory inside session workspace: {}", arg),
            })));
        };
        return Ok(Json(json!({
            "cwd": dunce::simplified(&clean).to_string_lossy(),
            "exit_code": 0,
            "stdout": "",
            "stderr": "",
        })));
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let remote_command = if let Some(remote) = mh_acp::ssh_worktrees::lookup(base_root) {
        let relative = cwd.strip_prefix(base_root).map_err(|_| {
            err_resp(
                StatusCode::FORBIDDEN,
                "Command directory is outside the SSH worktree.",
            )
        })?;
        let script = mh_acp::ssh_worktrees::terminal_script(&body.command, &[], [])
            .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
        Some(tokio::select! {
            () = access.clone().expires() => return Err(err_resp(StatusCode::UNAUTHORIZED, "Authentication expired.")),
            result = tokio::time::timeout_at(deadline, remote.prepare_command(relative, &script, false)) => result
                .map_err(|_| err_resp(StatusCode::REQUEST_TIMEOUT, "The shell command timed out."))?
                .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?,
        })
    } else {
        if let Some(project_id) = &sess.project_id
            && state
                .switch
                .store
                .get_project(project_id)
                .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?
                .kind
                == mh_core::ProjectKind::Ssh
        {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "The SSH worktree is unavailable.",
            ));
        }
        None
    };
    let (program, args) = match &remote_command {
        Some(remote) => (remote.program.clone(), remote.args.clone()),
        None => {
            let (program, args) = mh_acp::platform::shell_command_invocation(&body.command);
            (PathBuf::from(program), args)
        }
    };
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    mh_acp::platform::prepare_isolated_command(&mut command);
    let outcome = tokio::select! {
        () = access.clone().expires() => Err(err_resp(StatusCode::UNAUTHORIZED, "Authentication expired.")),
        result = tokio::time::timeout_at(deadline, collect_preview_command(command)) => {
            result.unwrap_or_else(|_| Err(err_resp(StatusCode::REQUEST_TIMEOUT, "The shell command timed out.")))
        },
    };
    let (status, (stdout, stdout_truncated), (stderr, stderr_truncated)) = outcome?;
    if let Some(remote) = remote_command {
        tokio::select! {
            () = access.expires() => return Err(err_resp(StatusCode::UNAUTHORIZED, "Authentication expired.")),
            result = tokio::time::timeout_at(deadline, remote.finish(false)) => result
                .map_err(|_| err_resp(StatusCode::REQUEST_TIMEOUT, "The shell command timed out."))?
                .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?,
        }
    }
    Ok(Json(json!({
        "cwd": dunce::simplified(&cwd).to_string_lossy(),
        "exit_code": status.code().unwrap_or(-1),
        "stdout": stdout,
        "stderr": stderr,
        "stdout_truncated": stdout_truncated,
        "stderr_truncated": stderr_truncated,
    })))
}

type PreviewCommandOutput = (std::process::ExitStatus, (String, bool), (String, bool));

async fn collect_preview_command(
    mut command: tokio::process::Command,
) -> Result<PreviewCommandOutput, (StatusCode, Json<Value>)> {
    let mut child = command
        .spawn()
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    let _tree = mh_acp::platform::ProcessTreeGuard::attach(&child);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| err_resp(StatusCode::INTERNAL_SERVER_ERROR, "Missing stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| err_resp(StatusCode::INTERNAL_SERVER_ERROR, "Missing stderr"))?;
    tokio::try_join!(child.wait(), bounded_output(stdout), bounded_output(stderr))
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))
}

async fn bounded_output(
    mut reader: impl tokio::io::AsyncRead + Unpin,
) -> std::io::Result<(String, bool)> {
    use tokio::io::AsyncReadExt;
    const LIMIT: usize = 256 * 1024;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(LIMIT - bytes.len());
        bytes.extend_from_slice(&chunk[..keep]);
        truncated |= keep != n;
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

pub async fn open_session_terminal() -> ApiResult<Value> {
    Err(err_resp(
        StatusCode::BAD_REQUEST,
        "OS terminal launching is disabled; use the built-in Web Shell.",
    ))
}

#[derive(Debug, Deserialize)]
pub struct PromoteRequest {
    pub mode: PromoteMode,
    pub expected_target_sha: Option<String>,
}

#[derive(Deserialize)]
pub struct CheckFixRequest {
    pub commit_sha: String,
}

pub async fn request_check_fix(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(request): Json<CheckFixRequest>,
) -> ApiResult<Value> {
    let message = state
        .switch
        .request_check_fix(&session_id, &request.commit_sha)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({"message":message})))
}

pub async fn promote_session_handler(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<PromoteRequest>,
) -> ApiResult<Value> {
    // Finish the checkout transaction and session baseline update if the browser disconnects.
    tokio::spawn(promote_session_changes(state, session_id, body))
        .await
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn promote_session_changes(
    state: AppState,
    session_id: String,
    body: PromoteRequest,
) -> ApiResult<Value> {
    let runtime = state
        .switch
        .runtime(&session_id)
        .await
        .map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let (_checkout, _merge) = tokio::time::timeout(Duration::from_secs(5), async {
        let checkout = runtime.integration_checkout.write().await;
        (checkout, runtime.git_merge_lock.lock().await)
    })
    .await
    .map_err(|_| {
        err_resp(
            StatusCode::CONFLICT,
            "The integration worktree is busy. Try promotion after the active turn finishes.",
        )
    })?;
    let sess = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    if sess.project_id.is_none() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Standalone sessions do not have a parent repository branch to promote into.",
        ));
    }
    let repo_root = state
        .switch
        .resolve_session_repo_root(&sess)
        .map_err(map_switch_err)?;
    let int_br = sess
        .integration_branch
        .as_deref()
        .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "session has no integration branch"))?;
    let base_br = sess.base_branch.as_deref().ok_or_else(|| {
        err_resp(
            StatusCode::CONFLICT,
            "This session started on a detached HEAD and has no target branch.",
        )
    })?;
    let base_sha = sess.base_commit_sha.as_deref().unwrap_or(base_br);

    state
        .switch
        .session_workspace(&sess)
        .await
        .map_err(map_switch_err)?;
    if let Some(wt) = sess.integration_wt_path.as_deref() {
        commit_worktree_if_dirty(Path::new(wt), "session", &sess.title)
            .await
            .map_err(|error| {
                err_resp(
                    StatusCode::CONFLICT,
                    format!("Could not save the integration worktree: {error}"),
                )
            })?;
    }

    let res = mh_acp::worktree::promote_reviewed_session(
        &repo_root,
        base_br,
        base_sha,
        int_br,
        body.mode,
        body.expected_target_sha.as_deref(),
    )
    .await
    .map_err(|e| err_resp(StatusCode::CONFLICT, e.to_string()))?;

    // The target branch has already moved at this point. A failed session sync
    // is reported as a warning so the client does not treat the promotion as
    // undone; promoting again retries the sync without changing the target.
    if let Some(new_sha) = res.new_head_sha.as_deref() {
        if let Some(wt) = sess.integration_wt_path.as_deref()
            && let Err(error) = mh_acp::worktree::sync_promoted_integration(
                Path::new(wt),
                int_br,
                &res.integration_commit_sha,
                new_sha,
            )
            .await
        {
            tracing::warn!(%session_id, %error, "Could not update the session after promotion");
            let warning = format!(
                "Promoted changes to {base_br}, but could not update the session worktree: {error} Promote again to retry the update."
            );
            return Ok(Json(json!({ "result": res, "warning": warning })));
        }
        state
            .switch
            .store
            .update_session_git_state(
                &session_id,
                Some(base_br),
                Some(new_sha),
                Some(int_br),
                sess.integration_wt_path.as_deref(),
                sess.isolation_mode,
            )
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        if let Ok(members) = state.switch.store.list_members(&session_id) {
            for m in members {
                if let Some(p_wt) = m.worktree_path.as_deref()
                    && Some(p_wt) != sess.integration_wt_path.as_deref()
                    && m.worktree_branch.as_deref() != Some(int_br)
                {
                    let member_lock = {
                        let mut locks = runtime.member_locks.lock().await;
                        std::sync::Arc::clone(locks.entry(m.handle.clone()).or_default())
                    };
                    if let Ok(_idle) = member_lock.try_lock()
                        && let Err(error) = sync_member_worktree(Path::new(p_wt), int_br).await
                    {
                        tracing::warn!(%session_id, member = %m.handle, %error, "Could not sync member after promotion");
                    }
                }
            }
        }
        let _ = state.switch.events_tx.send(WsEvent::GitBranchUpdated {
            session_id,
            integration_branch: int_br.to_string(),
            ahead_commits: 0,
            diff_stat: DiffStat::default(),
        });
    }

    Ok(Json(json!({ "result": res })))
}

#[derive(Debug, Deserialize)]
pub struct TrajectoryListQuery {
    pub session_id: String,
    pub member: Option<String>,
    pub limit: Option<u32>,
}

pub async fn list_trajectories(
    State(state): State<AppState>,
    Query(q): Query<TrajectoryListQuery>,
) -> ApiResult<Value> {
    let list = state
        .switch
        .store
        .list_trajectories(&q.session_id, q.member.as_deref(), q.limit.unwrap_or(40))
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "trajectories": list })))
}

#[derive(Debug, Deserialize)]
pub struct TrajectoryPageQuery {
    pub before_id: Option<i64>,
    pub after_id: Option<i64>,
    pub limit: Option<u32>,
    #[serde(default)]
    pub omit_total: bool,
}

pub async fn get_trajectory(
    State(state): State<AppState>,
    AxumPath(turn_id): AxumPath<String>,
    Query(q): Query<TrajectoryPageQuery>,
) -> ApiResult<Value> {
    let cursor = match (q.before_id, q.after_id) {
        (None, None) => TrajectoryCursor::Latest,
        (Some(id), None) if id > 0 => TrajectoryCursor::Before(id),
        (None, Some(id)) if id >= 0 => TrajectoryCursor::After(id),
        _ => {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Use a valid before_id or after_id cursor.",
            ));
        }
    };
    let traj = state
        .switch
        .store
        .get_trajectory(&turn_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    let page = state
        .switch
        .store
        .list_trajectory_page(&turn_id, cursor, q.limit.unwrap_or(150), q.omit_total)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let resolved_questions = state
        .switch
        .store
        .list_resolved_turn_questions(&traj.session_id, &turn_id)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "trajectory": traj,
        "events": page.events,
        "resolved_questions": resolved_questions,
        "has_more": page.has_more,
        "oldest_id": page.oldest_id,
        "total_events": page.total_events,
    })))
}

#[derive(Debug, Deserialize)]
pub struct MemoryQuery {
    pub q: Option<String>,
    pub limit: Option<u32>,
}

pub async fn get_project_memory(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<MemoryQuery>,
) -> ApiResult<Value> {
    let jobs = state
        .switch
        .store
        .recall_jobs(&project_id, q.q.as_deref(), q.limit.unwrap_or(30))
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let facts = state
        .switch
        .store
        .recall_facts(&project_id, q.q.as_deref(), 50)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "jobs": jobs, "facts": facts })))
}

#[derive(Debug, Deserialize)]
pub struct CreateFactRequest {
    pub category: Option<String>,
    pub summary: String,
}

pub async fn create_project_fact(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<CreateFactRequest>,
) -> ApiResult<Value> {
    let fact = state
        .switch
        .store
        .record_fact(
            &project_id,
            body.category.as_deref().unwrap_or("architecture"),
            &body.summary,
            "user",
        )
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = state
        .switch
        .events_tx
        .send(WsEvent::MemoryFactUpdated { fact: fact.clone() });
    Ok(Json(json!({ "fact": fact })))
}

#[derive(Debug, Deserialize)]
pub struct ReviseFactRequest {
    category: Option<String>,
    summary: String,
    expected_updated_at: i64,
}

pub async fn revise_project_fact(
    State(state): State<AppState>,
    AxumPath((project_id, fact_id)): AxumPath<(String, String)>,
    Json(body): Json<ReviseFactRequest>,
) -> ApiResult<Value> {
    let fact = state
        .switch
        .store
        .revise_fact(
            &project_id,
            &fact_id,
            body.category.as_deref(),
            &body.summary,
            None,
            body.expected_updated_at,
        )
        .map_err(|error| match error {
            mh_store::StoreError::NotFound(_) => err_resp(StatusCode::NOT_FOUND, error.to_string()),
            mh_store::StoreError::Conflict(_) => err_resp(StatusCode::CONFLICT, error.to_string()),
            error => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        })?;
    let _ = state
        .switch
        .events_tx
        .send(WsEvent::MemoryFactUpdated { fact: fact.clone() });
    Ok(Json(json!({ "fact": fact })))
}

pub async fn delete_project_fact(
    State(state): State<AppState>,
    AxumPath((project_id, fact_id)): AxumPath<(String, String)>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .delete_fact(&project_id, &fact_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Debug, Deserialize)]
pub struct PatchJobRequest {
    pub pinned: bool,
}

pub async fn patch_memory_job(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
    Json(body): Json<PatchJobRequest>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .set_job_pinned(&job_id, body.pinned)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "updated": true })))
}

pub async fn delete_memory_job(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .delete_job(&job_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "deleted": true })))
}

pub(crate) fn storage_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

fn dir_size_bytes(root: PathBuf) -> u64 {
    let mut total = 0u64;
    if !std::fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir() && !storage_link(&m)) {
        return 0;
    }
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        if dir.file_name().is_some_and(|name| {
            name == "_integration" || name.to_string_lossy().starts_with("_exec_")
        }) && mh_acp::virtual_worktrees::workspace(&dir).is_some()
        {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            // DirEntry supplies metadata from the enumeration on Windows.
            let Ok(meta) = entry.metadata() else { continue };
            if storage_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StorageScan {
    All,
    Caches,
    Archived,
}

impl StorageScan {
    fn includes(self, archived: Option<bool>) -> bool {
        match self {
            Self::All => true,
            Self::Caches => archived.is_none(),
            Self::Archived => archived == Some(true),
        }
    }

    fn bytes(self, summary: &StorageSummary) -> u64 {
        match self {
            Self::All => summary.total_bytes,
            Self::Caches => summary
                .cache_and_orphans_bytes
                .saturating_add(summary.database_bytes),
            Self::Archived => summary
                .archived_bytes
                .saturating_add(summary.database_bytes),
        }
    }
}

async fn compute_storage_summary(
    switch: &Arc<mh_switch::SwitchEngine>,
    scan: StorageScan,
) -> Result<StorageReport, mh_store::StoreError> {
    let switch = Arc::clone(switch);
    let revocation_pending =
        scan != StorageScan::Archived && switch.supervisor.agent_github_revocation_pending().await;
    tokio::task::spawn_blocking(move || scan_storage(&switch, scan, revocation_pending))
        .await
        .map_err(std::io::Error::other)?
}

struct StorageReport {
    storage: StorageSummary,
    backup_bytes: u64,
    quick_recovery: Vec<(String, u64)>,
}

impl StorageReport {
    fn recovery_entries(&self) -> impl Iterator<Item = (&str, u64)> {
        self.quick_recovery
            .iter()
            .map(|(id, bytes)| (id.as_str(), *bytes))
            .chain(
                self.storage
                    .workspace_recovery_bundles
                    .iter()
                    .map(|bundle| (bundle.id.as_str(), bundle.bytes)),
            )
    }

    fn newly_preserved_bytes(
        &self,
        before: &Self,
        session_ids: &std::collections::BTreeSet<String>,
    ) -> u64 {
        let existing: std::collections::HashSet<_> =
            before.recovery_entries().map(|(id, _)| id).collect();
        self.recovery_entries()
            .filter(|(id, _)| {
                id.split_once('-')
                    .is_some_and(|(session, _)| session_ids.contains(session))
                    && !existing.contains(id)
            })
            .fold(0u64, |total, (_, bytes)| total.saturating_add(bytes))
    }
}

#[cfg(test)]
#[test]
fn storage_cleanup_only_attributes_recovery_for_its_sessions() {
    let report = |quick_recovery| StorageReport {
        storage: StorageSummary::default(),
        backup_bytes: 0,
        quick_recovery,
    };
    let before = report(vec![("s_fixture-existing".into(), 10)]);
    let after = report(vec![
        ("s_fixture-existing".into(), 10),
        ("s_fixture-new".into(), 40),
        ("s_other-concurrent".into(), 100),
    ]);
    assert_eq!(
        after.newly_preserved_bytes(&before, &["s_fixture".into()].into()),
        40
    );
}

fn scan_storage(
    switch: &mh_switch::SwitchEngine,
    scan: StorageScan,
    revocation_pending: bool,
) -> Result<StorageReport, mh_store::StoreError> {
    let db_path = switch.app_paths.db_path();
    let mut database_bytes = 0u64;
    for candidate in [
        db_path.clone(),
        PathBuf::from(format!("{}-wal", db_path.display())),
        PathBuf::from(format!("{}-shm", db_path.display())),
    ] {
        if let Ok(meta) = std::fs::metadata(&candidate) {
            database_bytes = database_bytes.saturating_add(meta.len());
        }
    }
    let backups = switch.store.backup_inventory();
    let backup_bytes = backups.as_ref().map_or(0, |backup| backup.bytes);
    database_bytes = database_bytes.saturating_add(backup_bytes);
    let projects = switch.store.list_projects()?;
    let sessions = switch.store.session_archive_states()?;
    let mut active_worktrees_bytes = 0u64;
    let mut active_worktrees_count = 0u32;
    let mut standalone_workspaces_bytes = 0u64;
    let mut standalone_count = 0u32;
    let mut archived_bytes = 0u64;
    let mut cache_and_orphans_bytes = 0u64;
    let mut orphan_dirs_count = 0u32;

    let ws_root = &switch.app_paths.workspaces_dir;
    let roots = projects
        .iter()
        .filter_map(|project| {
            Some((
                switch
                    .project_local_storage_root(project)
                    .ok()?
                    .join(".meta-harness/worktrees"),
                false,
            ))
        })
        .chain(std::iter::once((ws_root.clone(), true)));
    for (root, standalone) in roots {
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in rd {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let state = sessions.get(name.as_ref()).copied();
            if !scan.includes(state)
                || (state.is_none() && !is_managed_workspace_name(&name, standalone))
                || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                continue;
            }
            let path = entry.path();
            if !is_path_within(&path, &root) {
                continue;
            }
            let bytes = dir_size_bytes(path);
            match state {
                Some(false) if standalone => {
                    standalone_count += 1;
                    standalone_workspaces_bytes = standalone_workspaces_bytes.saturating_add(bytes);
                }
                Some(false) => {
                    active_worktrees_count += 1;
                    active_worktrees_bytes = active_worktrees_bytes.saturating_add(bytes);
                }
                Some(true) => archived_bytes = archived_bytes.saturating_add(bytes),
                None => {
                    orphan_dirs_count += 1;
                    cache_and_orphans_bytes = cache_and_orphans_bytes.saturating_add(bytes);
                }
            }
        }
    }
    let data = &switch.app_paths.data_dir;
    let mut retained_cache_bytes = 0u64;
    if scan != StorageScan::Archived {
        for sub in ["cache", "logs"] {
            cache_and_orphans_bytes = cache_and_orphans_bytes
                .saturating_add(dir_size_bytes(switch.app_paths.data_dir.join(sub)));
        }
        let (worker_bytes, reclaimable_worker_bytes) =
            switch.agent_tool_cache_usage(revocation_pending)?;
        cache_and_orphans_bytes = cache_and_orphans_bytes.saturating_add(worker_bytes);
        retained_cache_bytes = worker_bytes.saturating_sub(reclaimable_worker_bytes);
    }

    // macOS temporary directories and configured workspace roots can be
    // aliases. Resolve the workspace root before opening its private child.
    let quick_inventory = mh_core::normalize_for_create(ws_root).and_then(|root| {
        let quick_root = root.join(".mh-recovered");
        mh_core::scoped_file::read_dir_names(&quick_root).map(|entries| (quick_root, entries))
    });
    let quick_incomplete = quick_inventory
        .as_ref()
        .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound);
    let quick_recovery: Vec<_> = quick_inventory
        .ok()
        .into_iter()
        .flat_map(|(root, entries)| {
            entries.into_iter().filter_map(move |name| {
                let id = name.to_str()?.to_owned();
                Some((id, dir_size_bytes(root.join(name))))
            })
        })
        .collect();
    let recovered_quick_bytes = quick_recovery
        .iter()
        .fold(0u64, |total, (_, bytes)| total.saturating_add(*bytes));
    let inventory = crate::storage_recovery::inventory(data).unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the workspace recovery inventory");
        crate::storage_recovery::RecoveryInventory {
            bundles: Vec::new(),
            incomplete: true,
        }
    });
    let workspace_recovery_bundles = inventory.bundles;
    let workspace_recovery_bytes = workspace_recovery_bundles
        .iter()
        .fold(0u64, |total, bundle| total.saturating_add(bundle.bytes));
    let status_page_bytes = switch.store.status_page_bytes()?;
    let total_bytes = database_bytes
        .saturating_add(status_page_bytes)
        .saturating_add(active_worktrees_bytes)
        .saturating_add(standalone_workspaces_bytes)
        .saturating_add(archived_bytes)
        .saturating_add(cache_and_orphans_bytes)
        .saturating_add(recovered_quick_bytes)
        .saturating_add(workspace_recovery_bytes);
    let blob_cache_bytes = if scan == StorageScan::Archived {
        0
    } else {
        dir_size_bytes(data.join("cache/blobs"))
    };
    if scan != StorageScan::Archived {
        if mh_acp::virtual_worktrees::blob_cache_in_use(data).unwrap_or(true) {
            retained_cache_bytes = retained_cache_bytes.saturating_add(blob_cache_bytes);
        }
        if mh_acp::ssh_worktrees::manifest_cache_in_use(data).unwrap_or(true) {
            retained_cache_bytes = retained_cache_bytes
                .saturating_add(dir_size_bytes(data.join("cache/ssh-manifests")));
        }
    }

    let storage = StorageSummary {
        status_page_bytes,
        total_bytes,
        database_bytes,
        active_worktrees_bytes,
        active_worktrees_count,
        standalone_workspaces_bytes,
        standalone_count,
        archived_sessions_count: sessions.values().filter(|&&archived| archived).count() as u32,
        archived_bytes,
        cache_and_orphans_bytes,
        blob_cache_bytes,
        recovered_workspace_bytes: recovered_quick_bytes,
        workspace_recovery_bytes,
        workspace_recovery_bundles,
        reclaimable_cache_bytes: cache_and_orphans_bytes.saturating_sub(retained_cache_bytes),
        retained_cache_bytes,
        accounting_incomplete: backups.is_err() || inventory.incomplete || quick_incomplete,
        orphan_dirs_count,
        data_dir: dunce::simplified(&switch.app_paths.data_dir)
            .to_string_lossy()
            .into_owned(),
        workspaces_dir: dunce::simplified(&switch.app_paths.workspaces_dir)
            .to_string_lossy()
            .into_owned(),
    };
    Ok(StorageReport {
        storage,
        backup_bytes,
        quick_recovery,
    })
}

pub(crate) async fn storage_summary(
    switch: &Arc<mh_switch::SwitchEngine>,
) -> Result<StorageSummary, mh_store::StoreError> {
    Ok(compute_storage_summary(switch, StorageScan::All)
        .await?
        .storage)
}

pub async fn get_storage_handler(State(state): State<AppState>) -> ApiResult<Value> {
    let report = compute_storage_summary(&state.switch, StorageScan::All)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(
        json!({ "storage": report.storage, "accounting_incomplete": report.storage.accounting_incomplete }),
    ))
}

fn is_managed_workspace_name(name: &str, standalone: bool) -> bool {
    name.strip_prefix("s_").is_some_and(|id| {
        // Forks use 12 digits and exist only in a project's managed worktree directory.
        (id.len() == 10 || (!standalone && id.len() == 12))
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    })
}

#[derive(Debug, Deserialize)]
pub struct CleanupStorageRequest {
    pub action: String,
}

pub async fn cleanup_storage_handler(
    State(state): State<AppState>,
    Json(body): Json<CleanupStorageRequest>,
) -> ApiResult<Value> {
    let action = body.action.trim().to_string();
    if action != "clear_caches" && action != "delete_archived" {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "action must be 'clear_caches' or 'delete_archived'",
        ));
    }

    // Count only candidates before cleanup. The final report scans active checkouts once.
    let scan = if action == "clear_caches" {
        StorageScan::Caches
    } else {
        StorageScan::Archived
    };
    let before = compute_storage_summary(&state.switch, scan)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut removed_sessions = 0usize;
    let mut removed_dirs = 0usize;
    let mut harness_warnings = std::collections::BTreeSet::new();
    let mut recovery_sessions = std::collections::BTreeSet::new();

    if action == "clear_caches" {
        let _workspaces = state.switch.workspace_paths_lock.lock().await;
        let sessions = state
            .switch
            .store
            .session_archive_states()
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        let projects = state
            .switch
            .store
            .list_projects()
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        for proj in &projects {
            let Ok(project_root) = state.switch.project_workspace_root(proj) else {
                continue;
            };
            let wt_root = project_root.join(".meta-harness").join("worktrees");
            if let Ok(mut rd) = tokio::fs::read_dir(&wt_root).await {
                while let Ok(Some(entry)) = rd.next_entry().await {
                    let p = entry.path();
                    if !entry.file_type().await.is_ok_and(|kind| kind.is_dir())
                        || !is_path_within(&p, &wt_root)
                    {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if is_managed_workspace_name(&name, false) && !sessions.contains_key(&name) {
                        recovery_sessions.insert(name.clone());
                        let cleanup = async {
                            let warnings = cleanup_session_checkouts(
                                &project_root,
                                &name,
                                &state.switch.app_paths.data_dir,
                                CleanupIntent::Delete,
                            )
                            .await?;
                            harness_warnings.extend(warnings);
                            remove_session_git_refs(&project_root, &name).await
                        }
                        .await;
                        match cleanup {
                            Ok(()) if !tokio::fs::try_exists(&p).await.unwrap_or(true) => {
                                removed_dirs += 1
                            }
                            Ok(()) => {
                                harness_warnings.insert(format!(
                                    "Retained unrecognized files under {}.",
                                    p.display()
                                ));
                            }
                            Err(error) => {
                                harness_warnings.insert(format!(
                                    "Could not finish cleaning {}: {error}",
                                    p.display()
                                ));
                            }
                        }
                    }
                }
            }
        }
        let ws_root = &state.switch.app_paths.workspaces_dir;
        if let Ok(mut rd) = tokio::fs::read_dir(ws_root).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                let p = entry.path();
                if !entry.file_type().await.is_ok_and(|kind| kind.is_dir())
                    || !is_path_within(&p, ws_root)
                {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_managed_workspace_name(&name, true) && !sessions.contains_key(&name) {
                    recovery_sessions.insert(name.clone());
                    let cleanup = async {
                        let warnings = cleanup_session_checkouts(
                            &p,
                            &name,
                            &state.switch.app_paths.data_dir,
                            CleanupIntent::Delete,
                        )
                        .await?;
                        let has_preserved_checkout = !warnings.is_empty();
                        harness_warnings.extend(warnings);
                        let retain = has_preserved_checkout
                            || quick_workspace_needs_preservation(&p, &name, Some("main")).await?;
                        finish_quick_workspace(&p, ws_root, &name, retain).await
                    }
                    .await;
                    match cleanup {
                        Ok(Some(saved)) => {
                            removed_dirs += 1;
                            harness_warnings.insert(format!(
                                "Preserved the orphaned Quick Session workspace at {}.",
                                saved.display()
                            ));
                        }
                        Ok(None) => removed_dirs += 1,
                        Err(error) => {
                            harness_warnings.insert(format!(
                                "Could not finish cleaning {}: {error}",
                                p.display()
                            ));
                        }
                    }
                }
            }
        }
        clear_storage_caches(&state.switch.app_paths.data_dir)
            .await
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        state
            .switch
            .clear_stale_agent_tool_caches()
            .await
            .map_err(map_switch_err)?;
    } else {
        let archived = state
            .switch
            .store
            .list_all_sessions(true)
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for session in archived
            .iter()
            .filter(|session| session.archived_at.is_some())
        {
            let runtime = match state.switch.runtime(&session.id).await {
                Ok(runtime) => runtime,
                Err(SwitchError::NotFound(_)) => continue,
                Err(error) => return Err(map_switch_err(error)),
            };
            let _lifecycle = runtime.lifecycle_lock.lock().await;
            let Ok(session) = state.switch.store.get_session(&session.id) else {
                continue;
            };
            if session.archived_at.is_some() {
                recovery_sessions.insert(session.id.clone());
                let prior = harness_warnings.iter().cloned().collect::<Vec<_>>();
                let warnings = remove_session(&state, &session)
                    .await
                    .map_err(|error| with_prior_recovery(error, &prior))?;
                removed_sessions += 1;
                removed_dirs += 1;
                harness_warnings.extend(warnings);
            }
        }
    }

    let switch = state.switch.clone();
    match tokio::task::spawn_blocking(move || switch.store.vacuum()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            harness_warnings.insert(format!("Database cleanup: {error}"));
        }
        Err(error) => {
            harness_warnings.insert(format!("Database cleanup was interrupted: {error}"));
        }
    }
    let after = compute_storage_summary(&state.switch, StorageScan::All)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let recovered_delta = after.newly_preserved_bytes(&before, &recovery_sessions);
    let freed_bytes = scan
        .bytes(&before.storage)
        .saturating_sub(before.backup_bytes)
        .saturating_sub(
            scan.bytes(&after.storage)
                .saturating_sub(after.backup_bytes),
        )
        .saturating_sub(recovered_delta);
    let cache_freed_bytes = before
        .storage
        .cache_and_orphans_bytes
        .saturating_sub(after.storage.cache_and_orphans_bytes)
        .saturating_sub(recovered_delta);
    let accounting_incomplete =
        before.storage.accounting_incomplete || after.storage.accounting_incomplete;
    if accounting_incomplete {
        harness_warnings.insert("Storage totals may omit database backups or workspace recovery files that could not be read.".into());
    }
    Ok(Json(json!({
        "result": {
            "action": action,
            "removed_sessions": removed_sessions,
            "removed_dirs": removed_dirs,
            "freed_bytes": freed_bytes,
            "recovered_bytes": recovered_delta,
            "cache_freed_bytes": cache_freed_bytes,
            "remaining_cache_bytes": after.storage.cache_and_orphans_bytes,
            "retained_cache_bytes": after.storage.retained_cache_bytes,
            "harness_warnings": harness_warnings,
            "accounting_incomplete": accounting_incomplete,
        },
        "storage": after.storage,
    })))
}

async fn clear_storage_caches(data: &Path) -> Result<(), mh_acp::AcpError> {
    let data = data.to_owned();
    tokio::task::spawn_blocking(move || -> Result<(), mh_acp::AcpError> {
        let data = mh_core::normalize_for_create(&data)?;
        let cache = data.join("cache");
        if std::fs::symlink_metadata(&cache)
            .is_ok_and(|info| info.is_dir() && !storage_link(&info))
        {
            mh_acp::virtual_worktrees::clear_blob_cache(&data)?;
            mh_acp::ssh_worktrees::clear_manifest_cache(&data)?;
            for entry in std::fs::read_dir(&cache)? {
                let entry = entry?;
                if matches!(entry.file_name().to_str(), Some("blobs" | "ssh-manifests")) {
                    continue;
                }
                let path = entry.path();
                let info = std::fs::symlink_metadata(&path)?;
                if !storage_link(&info) && is_path_within(&path, &cache) {
                    if info.is_dir() {
                        if let Err(error) = std::fs::remove_dir_all(&path) {
                            tracing::warn!(%error, path = %path.display(), "Could not remove cache directory");
                        }
                    } else if info.is_file()
                        && let Err(error) = std::fs::remove_file(&path)
                    {
                        tracing::warn!(%error, path = %path.display(), "Could not remove cache file");
                    }
                }
            }
        }
        let logs = data.join("logs");
        if std::fs::symlink_metadata(&logs)
            .is_ok_and(|info| info.is_dir() && !storage_link(&info))
            && let Err(error) = std::fs::remove_dir_all(&logs)
        {
            tracing::warn!(%error, path = %logs.display(), "Could not remove log directory");
        }
        Ok(())
    })
    .await
    .map_err(std::io::Error::other)?
}

pub async fn internal_mcp_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<BridgeCallPayload>,
) -> Response {
    if headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let expected = state
        .switch
        .member_bridge_token(&payload.session_id, &payload.caller);
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if mh_switch::mcp::is_monitor_caller(&payload.caller) {
        let Ok(session) = state.switch.store.get_session(&payload.session_id) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        if !supplied.is_some_and(|token| crate::auth::tokens_equal(token, &expected))
            || session.archived_at.is_some()
            || !state
                .switch
                .monitor_caller_active(&payload.session_id, &payload.caller)
                .await
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if payload.action == "list" {
            return Json(json!({ "tools": mh_switch::mcp::list_monitor_tools(&session) }))
                .into_response();
        }
        let name = payload.tool_name.as_deref().unwrap_or_default();
        return match mh_switch::mcp::execute_monitor_tool(
            &state.switch,
            &payload.session_id,
            &payload.caller,
            name,
            payload.arguments,
        )
        .await
        {
            Ok(result) => Json(result).into_response(),
            Err(error) => {
                Json(json!({ "isError": true, "error": error.to_string() })).into_response()
            }
        };
    }
    if !supplied.is_some_and(|token| crate::auth::tokens_equal(token, &expected))
        || !state
            .switch
            .store
            .get_session(&payload.session_id)
            .is_ok_and(|session| session.archived_at.is_none())
        || state
            .switch
            .store
            .get_member(&payload.session_id, &payload.caller)
            .is_err()
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid bridge token" })),
        )
            .into_response();
    }

    if payload.action == "list" {
        return match state
            .switch
            .tool_scope_for_member(&payload.session_id, &payload.caller)
            .await
        {
            Ok(scope) => {
                Json(json!({ "tools": list_switch_tools_for_scope(scope) })).into_response()
            }
            Err(_) => StatusCode::UNAUTHORIZED.into_response(),
        };
    }

    let tool = payload.tool_name.as_deref().unwrap_or_default();
    match execute_mcp_tool(
        &state.switch,
        &payload.session_id,
        &payload.caller,
        tool,
        payload.arguments,
    )
    .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => Json(json!({ "isError": true, "error": e.to_string() })).into_response(),
    }
}

fn accepts_gzip(headers: &header::HeaderMap) -> bool {
    let mut wildcard = false;
    for entry in headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
    {
        let mut parts = entry.split(';');
        let name = parts.next().unwrap_or_default().trim();
        let allowed = parts.all(|p| {
            p.trim().split_once('=').is_some_and(|(name, q)| {
                name.trim().eq_ignore_ascii_case("q")
                    && q.trim().parse::<f32>().is_ok_and(|q| q > 0.0 && q <= 1.0)
            })
        });
        if name.eq_ignore_ascii_case("gzip") {
            return allowed;
        }
        if name == "*" {
            wildcard = allowed;
        }
    }
    wildcard
}

fn app_document(uri: &axum::http::Uri, headers: &header::HeaderMap) -> Response {
    let Some(index) = WebAssets::get("index.html") else {
        return (
            StatusCode::NOT_FOUND,
            "Meta-Harness frontend bundle (web/dist) not found.",
        )
            .into_response();
    };
    let nonce = crate::auth::generate_random_hex_token();
    let html = String::from_utf8_lossy(&index.data).replace("MH_DOCUMENT_NONCE", &nonce);
    let sockets = crate::auth::authority_from(uri, headers)
        .filter(|a| {
            a.as_str()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
        })
        .map_or_else(String::new, |a| format!(" ws://{a} wss://{a}"));
    let policy = format!(
        "default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'self'; script-src 'nonce-{nonce}' 'strict-dynamic' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' blob:{sockets}; worker-src 'self' blob:; frame-src 'self' https: http: blob:"
    );
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, &policy),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        html,
    )
        .into_response()
}

pub async fn serve_embedded_spa(
    method: Method,
    uri: axum::http::Uri,
    headers: header::HeaderMap,
) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if !matches!(method, Method::GET | Method::HEAD)
        || ["api", "internal", "preview"].contains(&raw_path.split('/').next().unwrap_or_default())
    {
        return (StatusCode::NOT_FOUND, "route not found").into_response();
    }
    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if path == "index.html" {
        return app_document(&uri, &headers);
    }
    let asset = path.starts_with("assets/");
    let gzip = asset && (path.ends_with(".js") || path.ends_with(".css")) && accepts_gzip(&headers);
    let compressed = gzip
        .then(|| WebAssets::get(&format!("{path}.gz")))
        .flatten();
    let encoded = compressed.is_some();
    if let Some(file) = compressed.or_else(|| WebAssets::get(path)) {
        if guess_mime(path).starts_with("text/html") {
            return app_document(&uri, &headers);
        }
        let bytes = match file.data {
            std::borrow::Cow::Borrowed(b) => axum::body::Bytes::from_static(b),
            std::borrow::Cow::Owned(b) => axum::body::Bytes::from(b),
        };
        let mut response = ([(header::CONTENT_TYPE, guess_mime(path))], bytes).into_response();
        if asset {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
            response.headers_mut().insert(
                header::VARY,
                header::HeaderValue::from_static("Accept-Encoding"),
            );
        }
        if encoded {
            response.headers_mut().insert(
                header::CONTENT_ENCODING,
                header::HeaderValue::from_static("gzip"),
            );
        }
        return response;
    }

    if asset {
        return StatusCode::NOT_FOUND.into_response();
    }
    app_document(&uri, &headers)
}

pub(crate) fn guess_mime(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".ttf") {
        "font/ttf"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".md") || lower.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod output_limit_tests {
    use super::*;
    #[tokio::test]
    async fn command_capture_drains_the_stream_and_marks_truncation() {
        let input = vec![b'a'; 256 * 1024 + 1];
        let (text, truncated) = bounded_output(input.as_slice()).await.unwrap();
        assert!(truncated);
        assert_eq!(text.len(), 256 * 1024);
        assert_eq!(
            bounded_output(&b"done"[..]).await.unwrap(),
            ("done".into(), false)
        );
    }
}

#[cfg(test)]
mod ssh_storage_tests {
    use super::*;

    #[tokio::test]
    async fn deleting_ssh_storage_removes_only_the_exact_managed_empty_tree() {
        let fixture = tempfile::tempdir().unwrap();
        let workspaces = fixture.path().join("workspaces");
        let managed = workspaces.join("ssh-projects/project-registered");
        let sibling = workspaces.join("ssh-projects/project-other");
        let outside = fixture.path().join("project-unmanaged");
        let occupied = workspaces.join("ssh-projects/project-occupied");
        for root in [&managed, &sibling, &outside, &occupied] {
            tokio::fs::create_dir_all(root.join(".meta-harness/worktrees"))
                .await
                .unwrap();
        }
        tokio::fs::write(occupied.join("notes"), "user content")
            .await
            .unwrap();

        remove_managed_ssh_project(&workspaces, &managed)
            .await
            .unwrap();
        assert!(!managed.exists());
        assert!(sibling.is_dir());
        assert!(
            remove_managed_ssh_project(&workspaces, &outside)
                .await
                .is_err()
        );
        assert!(outside.join(".meta-harness/worktrees").is_dir());
        assert!(
            remove_managed_ssh_project(&workspaces, &occupied)
                .await
                .is_err()
        );
        assert_eq!(
            tokio::fs::read_to_string(occupied.join("notes"))
                .await
                .unwrap(),
            "user content"
        );
    }
}
