use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiResult, err_resp};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct AdapterListQuery {
    #[serde(default)]
    pub(super) refresh: bool,
    #[serde(default)]
    pub(super) summary: bool,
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
                let remote = workspace_root.as_deref().map(|workspace_root| {
                    mh_acp::supervisor::RemoteCatalogProbe {
                        workspace_root,
                        worker_executable: &engine.self_exe,
                    }
                });
                let catalog = engine
                    .supervisor
                    .resolve_adapter_catalog(
                        &id,
                        &adapter,
                        query.refresh,
                        &engine.app_paths,
                        remote,
                    )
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
