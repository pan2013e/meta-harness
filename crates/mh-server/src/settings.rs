use std::collections::{BTreeMap, HashSet};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::{AppConfig, BackgroundTaskSettings, GlobalPersona, NotificationPreferences};
use mh_store::{StoreError, settings::AppPreferences};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

// Ignore retired settings in older exports while validating the supported fields.
#[derive(Serialize, Deserialize)]
pub struct SettingsFile {
    version: u32,
    preferences: AppPreferences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    harness_configs: BTreeMap<String, crate::harness_config::BackupConfig>,
}

pub async fn export_settings(State(state): State<AppState>) -> ApiResult<SettingsFile> {
    let preferences = state
        .switch
        .store
        .export_preferences()
        .map_err(store_error)?;
    Ok(Json(SettingsFile {
        version: 1,
        preferences,
        theme: None,
        harness_configs: crate::harness_config::export(&state, &*state.switch.config.read().await)?,
    }))
}

pub async fn notification_preferences(
    State(state): State<AppState>,
) -> ApiResult<NotificationPreferences> {
    state
        .switch
        .store
        .notification_preferences()
        .map(Json)
        .map_err(store_error)
}

pub async fn save_notification_preferences(
    State(state): State<AppState>,
    Json(prefs): Json<NotificationPreferences>,
) -> ApiResult<NotificationPreferences> {
    state
        .switch
        .store
        .set_notification_preferences(prefs)
        .map_err(store_error)?;
    Ok(Json(prefs))
}

pub async fn background_tasks(State(state): State<AppState>) -> ApiResult<BackgroundTaskSettings> {
    state
        .switch
        .background_task_settings()
        .await
        .map(Json)
        .map_err(store_error)
}

pub async fn save_background_tasks(
    State(state): State<AppState>,
    Json(settings): Json<BackgroundTaskSettings>,
) -> ApiResult<BackgroundTaskSettings> {
    validate_background_tasks(&settings).map_err(invalid)?;
    state
        .switch
        .store
        .set_background_task_settings(&settings)
        .map_err(store_error)?;
    Ok(Json(settings))
}

fn validate_background_tasks(settings: &BackgroundTaskSettings) -> Result<(), &'static str> {
    let models = &settings.utility_models;
    for rule in [&models.titles, &models.memory_curation, &models.routing] {
        if !valid_text(&rule.model, 256)
            || !valid_text(&rule.effort, 64)
            || rule.overrides.len() > 64
            || rule
                .overrides
                .iter()
                .any(|(adapter, model)| !valid_text(adapter, 128) || !valid_text(model, 256))
        {
            return Err("The settings contain an invalid background model or effort.");
        }
    }
    Ok(())
}

pub async fn import_settings(
    State(state): State<AppState>,
    Json(mut file): Json<SettingsFile>,
) -> ApiResult<SettingsFile> {
    file.validate(&*state.switch.config.read().await)
        .map_err(invalid)?;
    crate::harness_config::import(&state, &file.harness_configs, &file.preferences).await?;
    let config = state.switch.config.read().await;
    for pref in &file.preferences.quota_preferences {
        if config.adapters.contains_key(&pref.adapter_id) {
            state
                .switch
                .quota
                .configure_adapter(
                    &pref.adapter_id,
                    pref.plan_label.clone(),
                    pref.exact_probe_opt_in,
                    pref.manual_5h_pct,
                    pref.manual_weekly_pct,
                )
                .await;
        }
    }
    file.preferences = state
        .switch
        .store
        .export_preferences()
        .map_err(store_error)?;
    Ok(Json(file))
}

pub async fn save_persona(
    State(state): State<AppState>,
    Json(mut persona): Json<GlobalPersona>,
) -> ApiResult<Value> {
    persona.access = std::mem::take(&mut persona.access)
        .validate()
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    let cfg = state.switch.config.read().await;
    normalize_persona(&mut persona, &cfg).map_err(invalid)?;
    if !cfg.adapters.contains_key(&persona.adapter_id) {
        return Err(invalid("Choose a configured harness for this persona."));
    }
    state
        .switch
        .store
        .save_global_persona(&persona)
        .map_err(store_error)?;
    Ok(Json(json!({ "persona": persona })))
}

pub async fn delete_persona(
    State(state): State<AppState>,
    Path(handle): Path<String>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .delete_global_persona(&handle)
        .map_err(store_error)?;
    Ok(Json(json!({ "deleted": true })))
}

pub async fn add_persona_to_session(
    State(state): State<AppState>,
    Path((id, handle)): Path<(String, String)>,
) -> ApiResult<Value> {
    crate::routes::require_group_chat(&state, &id)?;
    let handle = handle.to_ascii_lowercase();
    let persona = state
        .switch
        .store
        .list_global_personas()
        .map_err(store_error)?
        .into_iter()
        .find(|persona| persona.handle == handle)
        .ok_or_else(|| err_resp(StatusCode::CONFLICT, "The persona is unavailable."))?;
    let cfg = state.switch.config.read().await.clone();
    if !state
        .switch
        .chat_adapter_ids(&cfg)
        .await
        .contains(&persona.adapter_id)
    {
        return Err(crate::routes::unavailable_member_adapter(
            &persona.adapter_id,
        ));
    }
    let member = state
        .switch
        .store
        .add_global_persona_to_session(&id, &handle, &persona.adapter_id)
        .map_err(|error| match error {
            StoreError::Conflict(message) => err_resp(StatusCode::CONFLICT, message),
            error => store_error(error),
        })?;
    let _ = state
        .switch
        .events_tx
        .send(mh_core::WsEvent::SessionRosterChanged { session_id: id });
    Ok(Json(json!({ "member": member })))
}

fn invalid(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    err_resp(StatusCode::BAD_REQUEST, message)
}

fn store_error(error: StoreError) -> (StatusCode, Json<Value>) {
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn normalize_persona(persona: &mut GlobalPersona, config: &AppConfig) -> Result<(), &'static str> {
    persona.handle = persona
        .handle
        .trim()
        .trim_start_matches('@')
        .to_ascii_lowercase();
    if persona.handle.is_empty()
        || persona.handle.len() > 48
        || !persona
            .handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Use a persona handle of up to 48 letters, numbers, hyphens, or underscores.");
    }
    if matches!(persona.handle.as_str(), "all" | "orchestrator")
        || config
            .adapters
            .keys()
            .any(|id| id.eq_ignore_ascii_case(&persona.handle))
    {
        return Err("That handle is reserved by Meta-Harness or a configured harness.");
    }
    persona.display_name = persona.display_name.trim().to_owned();
    if persona.display_name.is_empty() {
        persona.display_name.clone_from(&persona.handle);
    }
    persona.persona_prompt = persona.persona_prompt.trim().to_owned();
    if !valid_text(&persona.adapter_id, 128)
        || !valid_text(&persona.display_name, 128)
        || persona.persona_prompt.len() > 16_000
        || persona.persona_prompt.contains('\0')
    {
        return Err("The persona's harness, display name, or guidance is invalid.");
    }
    normalize_choice(&mut persona.active_model, 256)?;
    normalize_choice(&mut persona.active_effort, 64)?;
    Ok(())
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn normalize_choice(value: &mut Option<String>, max: usize) -> Result<(), &'static str> {
    *value = value
        .take()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if value.as_ref().is_some_and(|value| !valid_text(value, max)) {
        return Err("A model, effort, or quota label is invalid.");
    }
    Ok(())
}

impl SettingsFile {
    fn validate(&mut self, config: &AppConfig) -> Result<(), &'static str> {
        if self.version != 1 {
            return Err("This settings file version is unsupported.");
        }
        if let Some(settings) = &self.preferences.background_tasks {
            validate_background_tasks(settings)?;
        }
        if self.theme.as_deref().is_some_and(|theme| {
            !matches!(
                theme,
                "system" | "obsidian" | "tokyo-night" | "catppuccin" | "daylight"
            )
        }) {
            return Err("The settings file specifies an unknown theme.");
        }

        let mut handles = HashSet::new();
        for persona in &mut self.preferences.global_personas {
            normalize_persona(persona, config)?;
            persona.access = std::mem::take(&mut persona.access)
                .validate()
                .map_err(|_| "The settings file contains invalid persona path permissions.")?;
            if !handles.insert(persona.handle.clone()) {
                return Err("The settings file contains duplicate personas.");
            }
        }
        let mut defaults = HashSet::new();
        for pref in &mut self.preferences.adapter_defaults {
            if !valid_text(&pref.adapter_id, 128) || !defaults.insert(pref.adapter_id.clone()) {
                return Err("The settings file contains invalid or duplicate harness defaults.");
            }
            normalize_choice(&mut pref.default_model, 256)?;
            normalize_choice(&mut pref.default_effort, 64)?;
        }
        let mut quotas = HashSet::new();
        for pref in &mut self.preferences.quota_preferences {
            if !valid_text(&pref.adapter_id, 128)
                || !quotas.insert(pref.adapter_id.clone())
                || [pref.manual_5h_pct, pref.manual_weekly_pct]
                    .into_iter()
                    .flatten()
                    .any(|pct| !(0.0..=100.0).contains(&pct))
            {
                return Err("The settings file contains invalid or duplicate quota preferences.");
            }
            normalize_choice(&mut pref.plan_label, 128)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod retired_settings_tests {
    use super::*;

    #[test]
    fn settings_backups_ignore_retired_keys() {
        let file: SettingsFile = serde_json::from_value(json!({
            "version": 1,
            "theme": "daylight",
            "status_page": {"enabled": true},
            "preferences": {
                "global_personas": [],
                "adapter_defaults": [],
                "quota_preferences": [],
                "session_monitors": [{"enabled": true}]
            }
        }))
        .unwrap();
        assert_eq!(file.theme.as_deref(), Some("daylight"));
        assert!(
            serde_json::to_value(file)
                .unwrap()
                .get("status_page")
                .is_none()
        );
    }
}

#[derive(Serialize, Deserialize)]
pub struct SessionDefaults {
    pub max_hops: u32,
}

pub async fn session_defaults(State(state): State<AppState>) -> ApiResult<SessionDefaults> {
    let configured = state
        .switch
        .config
        .read()
        .await
        .switch
        .max_agent_hops_per_user_turn;
    let max_hops = state
        .switch
        .store
        .default_session_hops()
        .map_err(store_error)?
        .unwrap_or(configured);
    Ok(Json(SessionDefaults { max_hops }))
}

pub async fn save_session_defaults(
    State(state): State<AppState>,
    Json(defaults): Json<SessionDefaults>,
) -> ApiResult<SessionDefaults> {
    if !(2..=32).contains(&defaults.max_hops) {
        return Err(invalid("Choose an agent hop limit between 2 and 32."));
    }
    state
        .switch
        .store
        .set_default_session_hops(defaults.max_hops)
        .map_err(store_error)?;
    Ok(Json(defaults))
}
