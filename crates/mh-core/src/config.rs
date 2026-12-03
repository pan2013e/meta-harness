use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{AppPaths, CoreError};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub switch: SwitchConfig,
    pub git: GitConfig,
    pub memory: MemoryConfig,
    pub adapters: BTreeMap<String, AdapterConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub open_browser_on_start: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SwitchConfig {
    pub max_agent_hops_per_user_turn: u32,
    pub peer_consult_timeout_secs: u64,
    pub idle_process_ttl_secs: u64,
    #[serde(default = "default_stream_inactivity_timeout_secs")]
    pub stream_inactivity_timeout_secs: u64,
    pub default_permission_policy: String,
}

fn default_stream_inactivity_timeout_secs() -> u64 {
    300
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GitConfig {
    pub isolation_mode: String,
    pub auto_merge_clean_turns: bool,
    pub sync_idle_worktrees_after_merge: bool,
    pub enable_os_cow_reflinks: bool,
    pub dehydrate_idle_executors: bool,
    pub idle_integration_ttl_hours: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub curation_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdapterConfig {
    pub display_name: String,
    pub accent_color: String,
    pub enabled: bool,
    pub command: String,
    pub args: Vec<String>,
    pub fallback_commands: Vec<AdapterFallbackCommand>,
    pub quota_provider: String,
    pub exact_quota_probe_opt_in: bool,
    pub profile_dir: Option<std::path::PathBuf>,
    pub extra_env: BTreeMap<String, String>,
    pub characteristics: AdapterCharacteristics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterFallbackCommand {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AdapterCharacteristics {
    pub strengths: Vec<String>,
    pub latency_tier: String,
    pub context_window_tier: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:4410".to_string(),
            open_browser_on_start: true,
        }
    }
}

impl Default for SwitchConfig {
    fn default() -> Self {
        Self {
            max_agent_hops_per_user_turn: 6,
            peer_consult_timeout_secs: 180,
            idle_process_ttl_secs: 900,
            stream_inactivity_timeout_secs: default_stream_inactivity_timeout_secs(),
            default_permission_policy: "require_approval".to_string(),
        }
    }
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            isolation_mode: "worktree_per_member".to_string(),
            auto_merge_clean_turns: true,
            sync_idle_worktrees_after_merge: true,
            enable_os_cow_reflinks: true,
            dehydrate_idle_executors: true,
            idle_integration_ttl_hours: 72,
        }
    }
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            curation_mode: "orchestrator_llm".to_string(),
        }
    }
}

impl Default for AdapterConfig {
    fn default() -> Self {
        Self {
            extra_env: Default::default(),
            display_name: "Custom Agent".to_string(),
            accent_color: "#6366f1".to_string(),
            enabled: true,
            command: String::new(),
            args: Vec::new(),
            fallback_commands: Vec::new(),
            quota_provider: "manual".to_string(),
            exact_quota_probe_opt_in: false,
            profile_dir: None,
            characteristics: AdapterCharacteristics::default(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut adapters = BTreeMap::new();

        adapters.insert(
            "codex".to_string(),
            AdapterConfig {
                extra_env: Default::default(),
                display_name: "Codex".to_string(),
                accent_color: "#10a37f".to_string(),
                enabled: true,
                command: "npx".to_string(),
                args: vec!["-y".into(), "@agentclientprotocol/codex-acp".into()],
                fallback_commands: Vec::new(),
                quota_provider: "codex_local".to_string(),
                exact_quota_probe_opt_in: true,
                profile_dir: None,
                characteristics: AdapterCharacteristics {
                    strengths: vec![
                        "backend-systems".into(),
                        "rust".into(),
                        "refactoring".into(),
                        "debugging".into(),
                        "test-generation".into(),
                        "precise-diffs".into(),
                    ],
                    latency_tier: "medium".into(),
                    context_window_tier: "large".into(),
                },
            },
        );

        adapters.insert(
            "claude".to_string(),
            AdapterConfig {
                extra_env: Default::default(),
                display_name: "Claude Code".to_string(),
                accent_color: "#d97757".to_string(),
                enabled: true,
                command: "npx".to_string(),
                args: vec!["-y".into(), "@agentclientprotocol/claude-agent-acp".into()],
                fallback_commands: Vec::new(),
                quota_provider: "claude_local".to_string(),
                exact_quota_probe_opt_in: true,
                profile_dir: None,
                characteristics: AdapterCharacteristics {
                    strengths: vec![
                        "architecture".into(),
                        "frontend-ui".into(),
                        "nuanced-design".into(),
                        "code-review".into(),
                        "conflict-resolution".into(),
                    ],
                    latency_tier: "fast".into(),
                    context_window_tier: "large".into(),
                },
            },
        );

        adapters.insert(
            "antigravity".to_string(),
            AdapterConfig {
                extra_env: Default::default(),
                display_name: "Antigravity".to_string(),
                accent_color: "#4285f4".to_string(),
                enabled: true,
                command: "agy".to_string(),
                args: vec!["acp".into()],
                fallback_commands: vec![AdapterFallbackCommand {
                    command: "gemini".to_string(),
                    args: vec!["--acp".into()],
                }],
                quota_provider: "google_local".to_string(),
                exact_quota_probe_opt_in: true,
                profile_dir: None,
                characteristics: AdapterCharacteristics {
                    strengths: vec![
                        "broad-codebase-research".into(),
                        "long-context".into(),
                        "orchestration".into(),
                        "fullstack-synthesis".into(),
                        "planning".into(),
                    ],
                    latency_tier: "fast".into(),
                    context_window_tier: "ultra".into(),
                },
            },
        );

        Self {
            server: ServerConfig::default(),
            switch: SwitchConfig::default(),
            git: GitConfig::default(),
            memory: MemoryConfig::default(),
            adapters,
        }
    }
}

impl AppConfig {
    fn from_toml(raw: &str) -> Result<Self, String> {
        // Serde's struct defaults cannot distinguish a partial built-in adapter from
        // a new custom adapter. Overlay tables by name and replace arrays as a unit.
        fn overlay(base: &mut toml::Value, configured: toml::Value) {
            match (base, configured) {
                (toml::Value::Table(base), toml::Value::Table(configured)) => {
                    for (key, value) in configured {
                        if let Some(existing) = base.get_mut(&key) {
                            overlay(existing, value);
                        } else {
                            base.insert(key, value);
                        }
                    }
                }
                (base, value) => *base = value,
            }
        }

        let configured: toml::Value = toml::from_str(raw).map_err(|e| e.to_string())?;
        let mut defaults = Self::default();
        for (name, adapter) in &mut defaults.adapters {
            let command = configured
                .get("adapters")
                .and_then(|adapters| adapters.get(name))
                .and_then(|adapter| adapter.get("command"))
                .and_then(toml::Value::as_str);
            if command.is_some_and(|command| command != adapter.command) {
                // A replacement executable has its own arguments and fallback chain.
                adapter.args.clear();
                adapter.fallback_commands.clear();
            }
        }
        let mut merged = toml::Value::try_from(defaults).map_err(|e| e.to_string())?;
        overlay(&mut merged, configured);
        merged
            .try_into()
            .map_err(|e: toml::de::Error| e.to_string())
    }

    pub fn load_or_default(
        explicit_path: Option<&Path>,
        app_paths: &AppPaths,
    ) -> Result<Self, CoreError> {
        let candidates: Vec<std::path::PathBuf> = if let Some(p) = explicit_path {
            vec![p.to_path_buf()]
        } else {
            vec![
                Path::new("configs/harnesses.local.toml").to_path_buf(),
                app_paths.config_dir.join("harnesses.toml"),
            ]
        };

        for candidate in candidates {
            if candidate.exists() {
                let raw = std::fs::read_to_string(&candidate)?;
                let mut cfg = Self::from_toml(&raw)
                    .map_err(|e| CoreError::Config(format!("{}: {e}", candidate.display())))?;
                for adapter in cfg.adapters.values_mut() {
                    if let Some(dir) = adapter.profile_dir.as_mut()
                        && dir.is_relative()
                    {
                        *dir = app_paths.data_dir.join(&*dir);
                    }
                }
                return Ok(cfg);
            } else if explicit_path.is_some() {
                return Err(CoreError::Config(format!(
                    "config file not found: {}",
                    candidate.display()
                )));
            }
        }

        Ok(Self::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_overrides_preserve_launcher_defaults_and_respect_explicit_empty_lists() {
        let config = AppConfig::from_toml(
            r#"
            [adapters.codex]
            profile_dir = "profiles/codex"
            [adapters.codex.characteristics]
            latency_tier = "slow"
            [adapters.antigravity]
            command = "custom-acp"
            [adapters.claude]
            args = []
            [adapters.local]
            command = "local-acp"
        "#,
        )
        .unwrap();
        let codex = &config.adapters["codex"];
        let defaults = AppConfig::default();
        assert_eq!(codex.command, defaults.adapters["codex"].command);
        assert_eq!(codex.args, defaults.adapters["codex"].args);
        assert_eq!(codex.quota_provider, "codex_local");
        assert_eq!(
            codex.profile_dir.as_deref(),
            Some(Path::new("profiles/codex"))
        );
        assert_eq!(codex.characteristics.latency_tier, "slow");
        assert_eq!(
            codex.characteristics.strengths,
            defaults.adapters["codex"].characteristics.strengths
        );
        assert!(config.adapters["antigravity"].fallback_commands.is_empty());
        assert!(config.adapters["antigravity"].args.is_empty());
        assert!(config.adapters["claude"].args.is_empty());
        assert_eq!(config.adapters["local"].quota_provider, "manual");
    }
}
