use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Read},
    path::{Path, PathBuf},
};

use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::StatusCode,
};
use mh_core::{AdapterConfig, AppConfig, scoped_file};
use mh_store::settings::AppPreferences;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

const MAX_CONFIG: usize = 128 * 1024;
type ApiError = (StatusCode, Json<Value>);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackupConfig {
    content: String,
    separate_profile: bool,
}

#[derive(Deserialize)]
pub struct SaveConfig {
    content: String,
    revision: String,
}

pub async fn read(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let cfg = state.switch.config.read().await;
    let path = target(&cfg, &id)?.0;
    let content = load(&path)?;
    Ok(Json(document(&path, content.as_deref())))
}

pub async fn save(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(file): Json<SaveConfig>,
) -> ApiResult<Value> {
    target(&*state.switch.config.read().await, &id)?;
    let _locks = idle_adapters(&state, std::iter::once(&id)).await?;
    let cfg = state.switch.config.read().await;
    let (path, _) = target(&cfg, &id)?;
    let previous = load(&path)?;
    if file.revision != revision(&path, previous.as_deref()) {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "The profile or configuration changed. Reopen the editor.",
        ));
    }
    validate(&path, &file.content)?;
    record(
        &state,
        None,
        &[(&id, &path, previous.as_deref(), &file.content)],
    )?;
    drop(cfg);
    reload(&state, &id).await;
    Ok(Json(document(&path, Some(&file.content))))
}

pub fn export(
    state: &AppState,
    cfg: &AppConfig,
) -> Result<BTreeMap<String, BackupConfig>, ApiError> {
    let mut files = BTreeMap::new();
    for (id, adapter) in &cfg.adapters {
        let Some(file) = mh_acp::profile_config_file(adapter) else {
            continue;
        };
        let path = config_path(&file)?;
        if state
            .switch
            .store
            .harness_config_edited(id, &path.to_string_lossy())
            .map_err(internal)?
            && let Some(content) = load(&path)?
        {
            files.insert(
                id.clone(),
                BackupConfig {
                    content,
                    separate_profile: adapter.profile_dir.is_some(),
                },
            );
        }
    }
    Ok(files)
}

pub async fn import(
    state: &AppState,
    files: &BTreeMap<String, BackupConfig>,
    prefs: &AppPreferences,
) -> Result<(), ApiError> {
    {
        let cfg = state.switch.config.read().await;
        for id in files.keys() {
            target(&cfg, id)?;
        }
    }
    let _locks = idle_adapters(state, files.keys()).await?;
    let cfg = state.switch.config.read().await;
    let mut paths = HashSet::new();
    let mut changes = Vec::with_capacity(files.len());
    for (id, file) in files {
        let (path, adapter) = target(&cfg, id)?;
        if file.separate_profile != adapter.profile_dir.is_some() {
            return Err(err_resp(
                StatusCode::CONFLICT,
                format!(
                    "Select the matching default or separate profile for {id} before importing its configuration."
                ),
            ));
        }
        if !paths.insert(path.clone()) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Multiple harnesses use the same configuration file.",
            ));
        }
        validate(&path, &file.content)?;
        let previous = load(&path)?;
        changes.push((id, path, previous, file.content.as_str()));
    }
    let writes: Vec<_> = changes
        .iter()
        .map(|(id, path, previous, content)| (*id, path.as_path(), previous.as_deref(), *content))
        .collect();
    record(state, Some(prefs), &writes)?;
    drop(cfg);
    for id in files.keys() {
        reload(state, id).await;
    }
    Ok(())
}

async fn idle_adapters<'a>(
    state: &AppState,
    ids: impl IntoIterator<Item = &'a String>,
) -> Result<Vec<tokio::sync::OwnedRwLockWriteGuard<()>>, ApiError> {
    let mut locks = Vec::new();
    for id in ids {
        locks.push(
            state
                .switch
                .supervisor
                .adapter_activity(id)
                .await
                .try_write_owned()
                .map_err(|_| {
                    err_resp(
                        StatusCode::CONFLICT,
                        format!("Wait for {id}'s active turns or maintenance to finish."),
                    )
                })?,
        );
    }
    Ok(locks)
}

async fn reload(state: &AppState, id: &str) {
    state.switch.supervisor.retire_adapter(id).await;
    state.switch.supervisor.invalidate_catalog(id).await;
}

fn record(
    state: &AppState,
    prefs: Option<&AppPreferences>,
    writes: &[(&String, &Path, Option<&str>, &str)],
) -> Result<(), ApiError> {
    let mut applied = Vec::new();
    let result = (|| {
        for (id, path, previous, content) in writes {
            scoped_file::replace(path, content.as_bytes()).map_err(internal)?;
            applied.push((*id, *path, *previous));
        }
        let markers: Vec<_> = applied
            .iter()
            .map(|(id, path, _)| ((*id).clone(), path.to_string_lossy().into_owned()))
            .collect();
        state
            .switch
            .store
            .import_preferences_and_mark_configs(prefs, &markers)
            .map_err(internal)
    })();
    if result.is_err() {
        for (_, path, previous) in applied.into_iter().rev() {
            let restored = match previous {
                Some(content) => scoped_file::replace(path, content.as_bytes()),
                None => scoped_file::remove_file(path),
            };
            if let Err(error) = restored {
                tracing::error!(%error, path = %path.display(), "Could not restore harness configuration");
            }
        }
    }
    result
}

fn target<'a>(cfg: &'a AppConfig, id: &str) -> Result<(PathBuf, &'a AdapterConfig), ApiError> {
    let adapter = cfg
        .adapters
        .get(id)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Unknown harness."))?;
    let path = mh_acp::profile_config_file(adapter).ok_or_else(|| {
        err_resp(
            StatusCode::NOT_FOUND,
            "This harness has no supported configuration editor.",
        )
    })?;
    Ok((config_path(&path)?, adapter))
}

fn config_path(file: &Path) -> Result<PathBuf, ApiError> {
    let parent = file
        .parent()
        .ok_or_else(|| internal("Invalid configuration directory"))?;
    let name = file
        .file_name()
        .ok_or_else(|| internal("Invalid configuration file"))?;
    Ok(mh_core::normalize_for_create(parent)
        .map_err(internal)?
        .join(name))
}

fn load(path: &Path) -> Result<Option<String>, ApiError> {
    let file = match scoped_file::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(internal(error)),
    };
    let mut content = String::new();
    file.take((MAX_CONFIG + 1) as u64)
        .read_to_string(&mut content)
        .map_err(internal)?;
    if content.len() > MAX_CONFIG {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Configuration exceeds 128 KiB.",
        ));
    }
    Ok(Some(content))
}

fn validate(path: &Path, content: &str) -> Result<(), ApiError> {
    if content.len() > MAX_CONFIG {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Configuration exceeds 128 KiB.",
        ));
    }
    let result = if path
        .extension()
        .is_some_and(|extension| extension == "toml")
    {
        toml::from_str::<toml::Table>(content)
            .map(|_| ())
            .map_err(|error| error.to_string())
    } else {
        serde_json::from_str::<serde_json::Map<String, Value>>(content)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    result.map_err(|error| err_resp(StatusCode::BAD_REQUEST, error))
}

fn revision(path: &Path, content: Option<&str>) -> String {
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(path.to_string_lossy().as_bytes());
    digest.update(&[u8::from(content.is_some())]);
    digest.update(content.unwrap_or_default().as_bytes());
    hex::encode(digest.finish().as_ref())
}

fn document(path: &Path, content: Option<&str>) -> Value {
    let initial = if path.extension().is_some_and(|ext| ext == "json") {
        "{}\n"
    } else {
        ""
    };
    json!({"path": dunce::simplified(path), "content": content.unwrap_or(initial), "revision": revision(path, content)})
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    err_resp(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Could not access harness configuration: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn backs_up_only_edited_active_config_and_restores_its_contents() {
        let temp = tempfile::tempdir().unwrap();
        let paths = mh_core::AppPaths {
            config_dir: temp.path().join("config"),
            data_dir: temp.path().join("data"),
            workspaces_dir: temp.path().join("workspaces"),
        };
        let mut cfg = AppConfig::default();
        let profile = temp.path().join("codex-profile");
        cfg.adapters.get_mut("codex").unwrap().profile_dir = Some(profile.clone());
        cfg.adapters.retain(|id, _| id == "codex");
        let switch = mh_switch::SwitchEngine::new_with_paths(
            cfg,
            mh_store::Store::open_in_memory().unwrap(),
            mh_acp::AcpSupervisor::new(5),
            Arc::new(mh_acp::QuotaTracker::new()),
            std::env::current_exe().unwrap(),
            String::new(),
            String::new(),
            paths,
        );
        let auth =
            crate::auth::AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None)
                .unwrap();
        let state = AppState {
            switch,
            auth,
            harness_jobs: Default::default(),
            github: Default::default(),
            terminals: Default::default(),
        };
        let id = String::from("codex");
        let file = profile.join("config.toml");
        let secret_file = profile.join("auth.json");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(&secret_file, "untouched login").unwrap();
        std::fs::write(&file, "model = 'before'\n").unwrap();
        assert!(
            export(&state, &*state.switch.config.read().await)
                .unwrap()
                .is_empty()
        );
        let initial = read(State(state.clone()), AxumPath(id.clone()))
            .await
            .unwrap()
            .0;
        let edited = save(
            State(state.clone()),
            AxumPath(id.clone()),
            Json(SaveConfig {
                content: "model = 'edited'\n".into(),
                revision: initial["revision"].as_str().unwrap().into(),
            }),
        )
        .await
        .unwrap()
        .0;
        let backup = export(&state, &*state.switch.config.read().await).unwrap();
        assert_eq!(backup[&id].content, "model = 'edited'\n");
        std::fs::write(&file, "model = 'external'\n").unwrap();
        let stale = save(
            State(state.clone()),
            AxumPath(id),
            Json(SaveConfig {
                content: "model = 'stale'\n".into(),
                revision: edited["revision"].as_str().unwrap().into(),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(stale.0, StatusCode::CONFLICT);
        import(&state, &backup, &AppPreferences::default())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "model = 'edited'\n"
        );
        assert_eq!(
            std::fs::read_to_string(&secret_file).unwrap(),
            "untouched login"
        );
    }
}
