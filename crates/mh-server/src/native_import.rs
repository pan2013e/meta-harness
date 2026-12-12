use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
};
use mh_core::{
    AdapterConfig, Project, ProjectKind,
    native_import::{
        NATIVE_ADAPTERS, NativeContent, NativeProfile, NativeSession, NativeTranscript,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    harness_jobs::{has_saved_profile, managed_profile},
    routes::{
        ApiResult, CreateMemberInput, CreateSessionRequest, create_session_workspace, err_resp,
        register_project, visible_projects,
    },
};

pub(crate) struct ImportSource {
    pub adapter_id: String,
    pub adapter: Option<AdapterConfig>,
    pub transcript: NativeTranscript,
}

type ApiError = (StatusCode, Json<Value>);

#[derive(Default, Deserialize)]
pub struct ImportQuery {
    adapter: Option<String>,
    profile: Option<NativeProfile>,
    #[serde(default)]
    include_managed: bool,
    #[serde(default)]
    q: String,
}

#[derive(Clone, Default, Serialize)]
struct WorkspaceTarget {
    matched_project: Option<Project>,
    new_project_root: Option<String>,
}

#[derive(Serialize)]
struct Candidate {
    #[serde(flatten)]
    session: NativeSession,
    adapter_id: String,
    profile: NativeProfile,
    already_managed: bool,
    #[serde(flatten)]
    target: WorkspaceTarget,
}

fn internal(error: impl ToString) -> ApiError {
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn profiles(
    state: &AppState,
    id: &str,
    active: &AdapterConfig,
) -> Vec<(NativeProfile, Option<PathBuf>)> {
    let active_profile = if active.profile_dir.is_some() {
        NativeProfile::Separate
    } else {
        NativeProfile::Default
    };
    let separate = active.profile_dir.clone().or_else(|| {
        let data = &state.switch.app_paths.data_dir;
        has_saved_profile(data, id, None)
            .then(|| managed_profile(data, id))
            .flatten()
    });
    let mut profiles = vec![(active_profile, active.profile_dir.clone())];
    if state.auth.workspace_root.is_none()
        && let Some(separate) = separate
    {
        profiles.push(if active_profile == NativeProfile::Default {
            (NativeProfile::Separate, Some(separate))
        } else {
            (NativeProfile::Default, None)
        });
    }
    profiles
}

async fn selected_adapter(
    state: &AppState,
    id: &str,
    profile: Option<NativeProfile>,
) -> Result<(NativeProfile, AdapterConfig), ApiError> {
    let config = state.switch.config.read().await;
    let mut adapter = config
        .adapters
        .get(id)
        .filter(|_| NATIVE_ADAPTERS.contains(&id))
        .cloned()
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Unknown native harness"))?;
    let (profile, directory) = profiles(state, id, &adapter)
        .into_iter()
        .find(|(variant, _)| profile.is_none_or(|profile| *variant == profile))
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Harness profile is unavailable"))?;
    adapter.profile_dir = directory;
    Ok((profile, adapter))
}

async fn load(
    state: &AppState,
    id: String,
    native_id: String,
    profile: Option<NativeProfile>,
) -> Result<(NativeProfile, AdapterConfig, NativeTranscript), ApiError> {
    let (profile, adapter) = selected_adapter(state, &id, profile).await?;
    let selected = adapter.clone();
    let transcript = tokio::task::spawn_blocking(move || {
        mh_acp::native_import::read(&id, &selected, &native_id)
    })
    .await
    .map_err(internal)?
    .map_err(internal)?
    .ok_or_else(|| {
        err_resp(
            StatusCode::NOT_FOUND,
            "The native transcript is unavailable.",
        )
    })?;
    if hidden_from_import(state, &transcript.session) {
        return Err(err_resp(
            StatusCode::NOT_FOUND,
            "The native transcript is unavailable.",
        ));
    }
    Ok((profile, adapter, transcript))
}

fn hidden_from_import(state: &AppState, session: &NativeSession) -> bool {
    if session.internal {
        return true;
    }
    let Some(cwd) = session.cwd.as_deref() else {
        return false;
    };
    let path = Path::new(cwd);
    let canonical = dunce::canonicalize(path).ok();
    let paths = &state.switch.app_paths;
    let is_internal_path = |path: &Path| {
        let under = |root: &Path| {
            path.starts_with(root)
                || dunce::canonicalize(root).is_ok_and(|root| path.starts_with(root))
        };
        under(&paths.data_dir) || under(&paths.workspaces_dir) || in_managed_checkout(path)
    };
    is_internal_path(path) || canonical.as_deref().is_some_and(is_internal_path)
}

fn in_managed_checkout(path: &Path) -> bool {
    for ancestor in path.ancestors() {
        if ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "_integration" || name.starts_with("_exec_"))
            && ancestor
                .parent()
                .and_then(Path::parent)
                .is_some_and(|dir| dir.ends_with(".meta-harness/worktrees"))
        {
            return true;
        }
        // A separate repository nested inside a checkout has its own native history.
        if ancestor.join(".git").exists() {
            break;
        }
    }
    false
}

async fn target(
    state: &AppState,
    cwd: Option<&str>,
    projects: &[(Project, PathBuf)],
) -> WorkspaceTarget {
    let Some(path) = cwd
        .filter(|cwd| Path::new(cwd).is_absolute())
        .and_then(|cwd| state.switch.project_directory(cwd).ok())
        .and_then(|path| dunce::canonicalize(path).ok())
        .filter(|path| path.is_dir())
    else {
        return WorkspaceTarget::default();
    };
    let matched = projects
        .iter()
        .filter(|(project, root)| &path == root || (project.is_git_repo && path.starts_with(root)))
        .max_by_key(|(_, root)| root.components().count());
    if let Some((project, _)) = matched {
        return WorkspaceTarget {
            matched_project: Some(project.clone()),
            new_project_root: None,
        };
    }
    let root = mh_acp::worktree::repository_root(&path)
        .await
        .unwrap_or(path);
    WorkspaceTarget {
        matched_project: None,
        new_project_root: root
            .to_str()
            .and_then(|root| state.switch.project_directory(root).ok())
            .map(|path| path.to_string_lossy().into_owned()),
    }
}

fn local_projects(state: &AppState, projects: &[Project]) -> Vec<(Project, PathBuf)> {
    projects
        .iter()
        .filter(|project| project.kind == ProjectKind::Local)
        .filter_map(|project| {
            state
                .switch
                .project_directory(&project.root_path)
                .ok()
                .and_then(|path| dunce::canonicalize(path).ok())
                .map(|path| (project.clone(), path))
        })
        .collect()
}

pub async fn list(
    State(state): State<AppState>,
    Query(query): Query<ImportQuery>,
) -> ApiResult<Value> {
    let config = state.switch.config.read().await.clone();
    let projects = visible_projects(&state, true)?;
    let local = local_projects(&state, &projects);
    let mut scans = tokio::task::JoinSet::new();
    let mut options = HashMap::new();
    let mut managed = HashMap::new();
    for id in NATIVE_ADAPTERS {
        let Some(adapter) = config.adapters.get(id) else {
            continue;
        };
        let profiles = profiles(&state, id, adapter);
        options.insert(
            id,
            profiles
                .iter()
                .map(|(profile, _)| profile)
                .copied()
                .collect::<Vec<_>>(),
        );
        if query
            .adapter
            .as_deref()
            .is_some_and(|adapter| adapter != id)
        {
            continue;
        }
        managed.insert(
            id,
            state
                .switch
                .store
                .native_session_references(id)
                .map_err(internal)?
                .into_iter()
                .collect::<std::collections::HashSet<_>>(),
        );
        let Some((profile, dir)) = profiles
            .into_iter()
            .find(|(profile, _)| query.profile.is_none_or(|selected| selected == *profile))
        else {
            continue;
        };
        let mut adapter = adapter.clone();
        adapter.profile_dir = dir.clone();
        let term = query.q.trim().to_lowercase();
        scans.spawn_blocking(move || {
            (
                id,
                profile,
                dir,
                mh_acp::native_import::scan(id, &adapter, &term),
            )
        });
    }
    let mut sessions = Vec::new();
    let mut targets = HashMap::new();
    let mut errors = Vec::new();
    while let Some(scan) = scans.join_next().await {
        let (id, profile, directory, rows) = scan.map_err(internal)?;
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) => {
                errors.push(format!("{id}: {error}"));
                continue;
            }
        };
        for session in rows {
            if hidden_from_import(&state, &session) {
                continue;
            }
            let reference = mh_acp::store_profile_session(directory.as_deref(), &session.native_id);
            let already_managed = managed[id].contains(&reference);
            if already_managed && !query.include_managed {
                continue;
            }
            let key = session.cwd.as_deref().unwrap_or_default();
            let target = if let Some(workspace) = targets.get(key) {
                WorkspaceTarget::clone(workspace)
            } else {
                let workspace = target(&state, session.cwd.as_deref(), &local).await;
                targets.insert(key.to_owned(), workspace.clone());
                workspace
            };
            sessions.push(Candidate {
                session,
                adapter_id: id.to_owned(),
                profile,
                already_managed,
                target,
            });
        }
    }
    sessions.sort_by(|a, b| {
        b.session
            .updated_at
            .cmp(&a.session.updated_at)
            .then_with(|| a.session.native_id.cmp(&b.session.native_id))
    });
    Ok(Json(
        json!({ "sessions": sessions, "profiles": options, "projects": projects, "errors": errors }),
    ))
}

pub async fn preview(
    State(state): State<AppState>,
    AxumPath((id, native_id)): AxumPath<(String, String)>,
    Query(query): Query<ImportQuery>,
) -> ApiResult<Value> {
    let (_, adapter, transcript) = load(&state, id.clone(), native_id, query.profile).await?;
    let mut messages: Vec<_> = transcript.entries.iter().rev().filter_map(|entry| {
        let (sender, text) = match &entry.content {
            NativeContent::User(text) => ("user", text),
            NativeContent::Assistant(text) => ("member", text),
            NativeContent::Step(..) => return None,
        };
        Some(json!({ "sender": sender, "content": text.chars().take(1500).collect::<String>(), "created_at": entry.created_at }))
    }).take(3).collect();
    messages.reverse();
    let fork_available = state.switch.native_fork_available(&id, &adapter).await;
    Ok(Json(
        json!({ "messages": messages, "native_fork_available": fork_available }),
    ))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ImportTarget {
    Auto,
    Project { project_id: String },
    Quick,
}

#[derive(Deserialize)]
pub struct ImportRequest {
    adapter_id: String,
    native_id: String,
    profile: Option<NativeProfile>,
    #[serde(flatten)]
    options: ImportOptions,
}

#[derive(Deserialize)]
struct ImportOptions {
    target: ImportTarget,
    title: Option<String>,
    orchestrator_member: Option<String>,
    members: Option<Vec<String>>,
}

pub async fn import(
    State(state): State<AppState>,
    Json(body): Json<ImportRequest>,
) -> ApiResult<Value> {
    tokio::spawn(run_import(state, body))
        .await
        .map_err(internal)?
}

async fn run_import(state: AppState, body: ImportRequest) -> ApiResult<Value> {
    let (_, adapter, transcript) = load(
        &state,
        body.adapter_id.clone(),
        body.native_id,
        body.profile,
    )
    .await?;
    finish_import(
        state,
        body.options,
        ImportSource {
            adapter_id: body.adapter_id,
            adapter: Some(adapter),
            transcript,
        },
    )
    .await
}

#[derive(Deserialize)]
pub struct UploadedImport {
    project_id: Option<String>,
}

pub async fn import_upload(
    State(state): State<AppState>,
    Query(query): Query<UploadedImport>,
    bytes: Bytes,
) -> ApiResult<Value> {
    tokio::spawn(async move {
        let parsed = tokio::task::spawn_blocking(move || {
            mh_acp::native_import::parse_upload(&bytes, chrono::Utc::now().timestamp_millis())
        })
        .await
        .map_err(internal)?
        .map_err(internal)?;
        let (adapter_id, transcript) = parsed.ok_or_else(|| {
            err_resp(
                StatusCode::BAD_REQUEST,
                "Choose a Codex, Claude Code, or Antigravity JSONL trajectory with chat messages.",
            )
        })?;
        let options = ImportOptions {
            target: query.project_id.map_or(ImportTarget::Quick, |project_id| {
                ImportTarget::Project { project_id }
            }),
            title: None,
            orchestrator_member: None,
            members: None,
        };
        finish_import(
            state,
            options,
            ImportSource {
                adapter_id: adapter_id.to_owned(),
                adapter: None,
                transcript,
            },
        )
        .await
    })
    .await
    .map_err(internal)?
}

async fn finish_import(
    state: AppState,
    body: ImportOptions,
    source: ImportSource,
) -> ApiResult<Value> {
    let config = state.switch.config.read().await.clone();
    let personas = state
        .switch
        .store
        .list_global_personas()
        .map_err(internal)?;
    let mut handles = body.members.unwrap_or_default();
    if !config.adapters.contains_key(&source.adapter_id) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "The source harness is not configured.",
        ));
    }
    if !handles.contains(&source.adapter_id) {
        handles.insert(0, source.adapter_id.clone());
    }
    let members = handles
        .into_iter()
        .map(|handle| {
            if let Some(adapter) = config.adapters.get(&handle) {
                return Ok(CreateMemberInput {
                    adapter_id: handle.clone(),
                    handle,
                    display_name: Some(adapter.display_name.clone()),
                    role: None,
                    persona_prompt: None,
                    active_model: None,
                    active_effort: None,
                    access: Default::default(),
                });
            }
            let persona = personas
                .iter()
                .find(|persona| persona.handle == handle)
                .ok_or_else(|| {
                    err_resp(
                        StatusCode::BAD_REQUEST,
                        format!("Unknown roster member: {handle}"),
                    )
                })?;
            Ok(CreateMemberInput {
                handle,
                adapter_id: persona.adapter_id.clone(),
                display_name: Some(persona.display_name.clone()),
                role: None,
                persona_prompt: Some(persona.persona_prompt.clone()),
                active_model: persona.active_model.clone(),
                active_effort: persona.active_effort.clone(),
                access: persona.access.clone(),
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let projects = visible_projects(&state, true)?;
    let project_id = match body.target {
        ImportTarget::Quick => None,
        ImportTarget::Project { project_id } => Some(
            projects
                .iter()
                .find(|project| project.id == project_id)
                .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Target project is unavailable."))?
                .id
                .clone(),
        ),
        ImportTarget::Auto => {
            let workspace = target(
                &state,
                source.transcript.session.cwd.as_deref(),
                &local_projects(&state, &projects),
            )
            .await;
            if let Some(project) = workspace.matched_project {
                Some(project.id)
            } else {
                let root = workspace.new_project_root.ok_or_else(|| {
                    err_resp(
                        StatusCode::BAD_REQUEST,
                        "Choose an existing project or a Quick Session.",
                    )
                })?;
                let root = state.switch.project_directory(&root).map_err(internal)?;
                let git = mh_acp::inspect_repo(&root).await.is_git_repo;
                Some(register_project(&state, &root, None, git)?.id)
            }
        }
    };
    let session_request = CreateSessionRequest {
        title: body
            .title
            .or_else(|| Some(source.transcript.session.title.clone())),
        orchestrator_member: body
            .orchestrator_member
            .or_else(|| Some(source.adapter_id.clone())),
        isolation_mode: None,
        confirm_before_dispatch: None,
        permission_policy: None,
        members: Some(members),
    };
    create_session_workspace(state, project_id, session_request, Some(source)).await
}
