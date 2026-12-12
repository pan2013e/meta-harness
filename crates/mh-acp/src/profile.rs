use std::path::{Path, PathBuf};

use mh_core::AdapterConfig;

use crate::AcpError;

const PROFILE_SESSION_PREFIX: &str = "mh-profile:";

pub fn store_profile_session(profile: Option<&Path>, id: &str) -> String {
    match profile {
        Some(profile) => format!(
            "{PROFILE_SESSION_PREFIX}{}",
            serde_json::json!([profile, id])
        ),
        None => id.to_string(),
    }
}

pub fn resume_profile_session(profile: Option<&Path>, stored: &str) -> Option<String> {
    let (previous, id) = stored_profile_session(stored)?;
    (previous.as_deref() == profile).then_some(id)
}

pub(crate) fn stored_profile_session(stored: &str) -> Option<(Option<PathBuf>, String)> {
    if let Some(reference) = stored.strip_prefix(PROFILE_SESSION_PREFIX) {
        let (profile, id): (PathBuf, String) = serde_json::from_str(reference).ok()?;
        Some((Some(profile), id))
    } else {
        Some((None, stored.to_string()))
    }
}

pub(crate) fn profile_home(
    profile: Option<&Path>,
    variable: &str,
    default_dir: &str,
) -> Option<PathBuf> {
    profile
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os(variable)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| dirs::home_dir().map(|home| home.join(default_dir)))
}

/// Configuration files whose locations are shared with the installed CLI.
pub fn profile_config_file(adapter: &AdapterConfig) -> Option<PathBuf> {
    let profile = adapter.profile_dir.as_deref();
    match adapter.quota_provider.as_str() {
        "codex_local" => Some(profile_home(profile, "CODEX_HOME", ".codex")?.join("config.toml")),
        "claude_local" => {
            Some(profile_home(profile, "CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json"))
        }
        "google_local"
            if is_agy(&adapter.command)
                && !adapter.args.iter().any(|arg| {
                    [
                        "--gemini-dir",
                        "--gemini_dir",
                        "--app-data-dir",
                        "--app_data_dir",
                        "--cli_dir_name",
                    ]
                    .contains(&arg.split('=').next().unwrap_or_default())
                }) =>
        {
            Some(
                profile_home(profile, "GEMINI_HOME", ".gemini")?
                    .join("antigravity-cli/settings.json"),
            )
        }
        "google_local"
            if Path::new(&adapter.command)
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("gemini")) =>
        {
            Some(profile_home(profile, "GEMINI_CLI_HOME", "")?.join(".gemini/settings.json"))
        }
        _ => None,
    }
}

pub(crate) fn is_agy(command: &str) -> bool {
    Path::new(command)
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name.to_ascii_lowercase().as_str(), "agy" | "antigravity"))
}

fn agy_directory_flag(arg: &str) -> bool {
    matches!(
        arg.split('=').next(),
        Some("--gemini-dir" | "--gemini_dir" | "--app-data-dir" | "--app_data_dir")
    )
}

/// Docker owns the profile path. Remove competing CLI overrides from the
/// in-memory container config before discovery, sign-in and ACP launch.
pub fn set_container_profile(adapter: &mut AdapterConfig, path: PathBuf) {
    fn remove_overrides(command: &str, args: &mut Vec<String>) {
        if !is_agy(command) || args.first().is_none_or(|arg| arg != "acp") {
            return;
        }
        let mut expects_path = false;
        args.retain(|arg| {
            let path = expects_path && !arg.starts_with('-');
            let flag = agy_directory_flag(arg);
            expects_path = flag && !arg.contains('=');
            !flag && !path
        });
    }
    if adapter.quota_provider == "google_local" {
        remove_overrides(&adapter.command, &mut adapter.args);
        for fallback in &mut adapter.fallback_commands {
            remove_overrides(&fallback.command, &mut fallback.args);
        }
    }
    adapter.profile_dir = Some(path);
}

pub(crate) fn worker_profile_dir(
    adapter: &AdapterConfig,
    command: &str,
    extra_env: &[(String, String)],
) -> Option<PathBuf> {
    if let Some(dir) = &adapter.profile_dir {
        return Some(dir.clone());
    }
    let (key, base, child) = match adapter.quota_provider.as_str() {
        "codex_local" => ("CODEX_HOME", ".codex", ""),
        "claude_local" => ("CLAUDE_CONFIG_DIR", ".claude", ""),
        "google_local" if is_agy(command) => ("GEMINI_HOME", ".gemini", ""),
        "google_local" => ("GEMINI_CLI_HOME", "", ".gemini"),
        _ => return None,
    };
    extra_env
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| profile_home(None, key, base))
        .map(|base| base.join(child))
}

pub(crate) fn configure_worker_profile(
    policy: &mut crate::FsIsolationPolicy,
    adapter_id: &str,
    adapter: &AdapterConfig,
    command: &str,
    env: &mut Vec<(String, String)>,
) -> Result<(), AcpError> {
    let profile = worker_profile_dir(adapter, command, env);
    if adapter.profile_dir.is_none()
        && let Some(profile) = &profile
    {
        let assignment = match adapter.quota_provider.as_str() {
            "codex_local" => Some(("CODEX_HOME", profile.as_path())),
            "claude_local" => Some(("CLAUDE_CONFIG_DIR", profile.as_path())),
            "google_local" if is_agy(command) => Some(("GEMINI_HOME", profile.as_path())),
            "google_local" => profile.parent().map(|path| ("GEMINI_CLI_HOME", path)),
            _ => None,
        };
        if let Some((key, path)) = assignment {
            env.push((key.into(), path.to_string_lossy().into_owned()));
        }
    }
    policy.allowed_profile_dir = profile;
    policy.harness_home = Some(mh_core::paths::managed_harness_directory(
        &policy.data_dir,
        "harness-homes",
        adapter_id,
    )?);
    Ok(())
}

#[cfg(windows)]
pub(crate) fn has_agy_keyring_entry() -> bool {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredFree, CredReadW};

    let target = "gemini:antigravity\0".encode_utf16().collect::<Vec<_>>();
    let mut credential = std::ptr::null_mut();
    // Check for the exact credential record used by agy. Never inspect its contents.
    // SAFETY: `target` is NUL-terminated UTF-16, and `credential` is passed to `CredFree`
    // only after `CredReadW` succeeds and initializes the pointer.
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) == 0 {
            return false;
        }
        CredFree(credential.cast());
        true
    }
}

#[cfg(not(windows))]
pub(crate) fn has_agy_keyring_entry() -> bool {
    false
}

pub(crate) async fn apply_profile(
    adapter: &AdapterConfig,
    command: &str,
    args: &mut Vec<String>,
    env: &mut Vec<(String, String)>,
) -> Result<(), AcpError> {
    let Some(path) = &adapter.profile_dir else {
        return Ok(());
    };
    let variable = match adapter.quota_provider.as_str() {
        "codex_local" => "CODEX_HOME",
        "claude_local" => "CLAUDE_CONFIG_DIR",
        "google_local" if is_agy(command) && args.first().is_some_and(|arg| arg == "acp") => {
            if args.iter().any(|arg| agy_directory_flag(arg)) {
                return Err(AcpError::InvalidProfile(
                    "set profile_dir or the Antigravity directory flags without combining them"
                        .into(),
                ));
            }
            "GEMINI_HOME"
        }
        "google_local"
            if Path::new(command)
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("gemini")) =>
        {
            "GEMINI_CLI_HOME"
        }
        _ => {
            return Err(AcpError::InvalidProfile(format!(
                "{} has no supported profile launcher",
                adapter.display_name
            )));
        }
    };
    tokio::fs::create_dir_all(path).await?;
    let path = dunce::canonicalize(path)?.to_string_lossy().into_owned();
    if variable == "GEMINI_HOME" {
        args.extend([
            "--gemini-dir".into(),
            path.clone(),
            "--app-data-dir".into(),
            "antigravity-cli".into(),
        ]);
    }
    env.push((variable.into(), path));
    Ok(())
}

/// Environment variables configuring an adapter's per-account timezone and locale.
pub fn adapter_identity_env(adapter: &AdapterConfig) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(tz) = mh_core::outbound_proxy::effective_worker_time_zone(
        adapter.timezone.as_deref(),
        adapter.outbound_proxy.as_deref(),
        &mh_core::outbound_proxy::prompt_time_zone_policy(),
    ) {
        env.push(("TZ".into(), tz));
    }
    if let Some(loc) = &adapter.locale {
        env.push(("LANG".into(), loc.clone()));
        env.push(("LC_ALL".into(), loc.clone()));
    }
    env
}

/// Environment variables configuring an adapter's per-account outbound proxy.
pub fn adapter_proxy_env(adapter: &AdapterConfig) -> Vec<(String, String)> {
    adapter
        .outbound_proxy
        .as_deref()
        .and_then(mh_core::outbound_proxy::variables_for_explicit_proxy)
        .unwrap_or_default()
}

/// Combined identity and outbound proxy environment variables for an adapter.
pub fn adapter_network_and_identity_env(adapter: &AdapterConfig) -> Vec<(String, String)> {
    let mut env = adapter_identity_env(adapter);
    env.extend(adapter_proxy_env(adapter));
    env
}

/// Applies an adapter's configured timezone, locale, and outbound proxy to a child command.
pub fn apply_adapter_command_env(cmd: &mut tokio::process::Command, adapter: &AdapterConfig) {
    cmd.envs(adapter_network_and_identity_env(adapter));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_resume_only_inside_the_profile_that_created_them() {
        let personal = "previous-native-session";
        let isolated = Path::new("profiles/isolated");
        let reference = store_profile_session(Some(isolated), "isolated-session");
        assert_eq!(
            resume_profile_session(Some(isolated), &reference).as_deref(),
            Some("isolated-session")
        );
        assert_eq!(resume_profile_session(Some(isolated), personal), None);
        assert_eq!(
            resume_profile_session(Some(Path::new("profiles/other")), &reference),
            None
        );
        assert_eq!(resume_profile_session(None, &reference), None);
        assert_eq!(
            resume_profile_session(None, personal).as_deref(),
            Some(personal)
        );
    }

    #[tokio::test]
    async fn only_container_launches_replace_antigravity_directory_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let mut adapter = mh_core::AppConfig::default()
            .adapters
            .remove("antigravity")
            .unwrap();
        let original = [
            "acp",
            "--gemini_dir",
            "custom",
            "--verbose",
            "--app-data-dir=old",
        ];
        adapter.args = original.map(String::from).to_vec();
        let mut native = adapter.args.clone();
        apply_profile(&adapter, "agy", &mut native, &mut Vec::new())
            .await
            .unwrap();
        assert_eq!(native, original);

        set_container_profile(&mut adapter, tmp.path().into());
        let mut args = adapter.args.clone();
        apply_profile(&adapter, "agy", &mut args, &mut Vec::new())
            .await
            .unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        assert_eq!(
            args,
            [
                "acp",
                "--verbose",
                "--gemini-dir",
                root.to_str().unwrap(),
                "--app-data-dir",
                "antigravity-cli"
            ]
        );
        assert_eq!(adapter.fallback_commands[0].args, ["--acp"]);
    }

    #[tokio::test]
    async fn antigravity_uses_a_separate_acp_data_root() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Antigravity Profile");
        let adapter = AdapterConfig {
            extra_env: Default::default(),
            quota_provider: "google_local".into(),
            profile_dir: Some(dir.clone()),
            ..Default::default()
        };
        let mut args = vec!["acp".into()];
        let mut env = Vec::new();
        apply_profile(&adapter, "agy", &mut args, &mut env)
            .await
            .unwrap();
        let expected = dunce::canonicalize(dir)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            args,
            [
                "acp",
                "--gemini-dir",
                &expected,
                "--app-data-dir",
                "antigravity-cli"
            ]
        );
        assert_eq!(env, [("GEMINI_HOME".into(), expected)]);
    }

    #[test]
    fn adapter_identity_and_proxy_env_combine_cleanly() {
        let adapter = AdapterConfig {
            outbound_proxy: Some("socks5h://user:secret@egress-proxy:7891".into()),
            timezone: Some("America/New_York".into()),
            locale: Some("en_US.UTF-8".into()),
            ..Default::default()
        };
        let env = adapter_network_and_identity_env(&adapter);
        assert!(env.contains(&("TZ".into(), "America/New_York".into())));
        assert!(env.contains(&("LANG".into(), "en_US.UTF-8".into())));
        assert!(env.contains(&("LC_ALL".into(), "en_US.UTF-8".into())));
        assert!(env.contains(&(
            "HTTPS_PROXY".into(),
            "socks5h://user:secret@egress-proxy:7891".into()
        )));
        assert!(env.contains(&("NO_PROXY".into(), "localhost,127.0.0.1,::1".into())));
    }
}
