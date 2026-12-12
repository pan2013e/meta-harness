use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use mh_core::AdapterConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::AcpError;
use crate::platform::{
    ProcessTreeGuard, cli_process, find_cli_binary, prepare_isolated_command, resolve_command,
};
use crate::profile::{apply_profile, is_agy};
use crate::supervisor::{codex_model_command, resolve_adapter_command};

use crate::supervisor::launcher::default_npm_adapter;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CliKind {
    Codex,
    Claude,
    Agy,
    Gemini,
}

fn kind(adapter: &AdapterConfig) -> Option<CliKind> {
    if !adapter.enabled {
        return None;
    }
    match adapter.quota_provider.as_str() {
        "codex_local" => Some(CliKind::Codex),
        "claude_local" if find_cli_binary("claude").is_some() => Some(CliKind::Claude),
        "google_local" => {
            let (program, _) = resolve_adapter_command(adapter).ok()?;
            if is_agy(&program) {
                Some(CliKind::Agy)
            } else if Path::new(&program)
                .file_stem()
                .is_some_and(|name| name.eq_ignore_ascii_case("gemini"))
            {
                Some(CliKind::Gemini)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn adapter_binary(adapter: &AdapterConfig, kind: CliKind) -> Option<Command> {
    let binary = match kind {
        CliKind::Codex => return codex_model_command(adapter),
        CliKind::Claude => find_cli_binary("claude")?,
        CliKind::Agy | CliKind::Gemini => resolve_adapter_command(adapter).ok()?.0.into(),
    };
    Some(cli_process(&binary))
}

fn npm_command(args: &[&str], binary: &str) -> Option<Command> {
    let args: Vec<_> = args.iter().map(|arg| (*arg).to_string()).collect();
    let (program, args) = resolve_command(binary, &args).ok()?;
    let mut command = Command::new(program);
    command.args(args);
    Some(command)
}

#[derive(Debug, PartialEq, Eq)]
enum WrapperInstall {
    Npx,
    Global(std::path::PathBuf),
}

fn wrapper_install(launcher: &Path, package: &str) -> Option<(WrapperInstall, Option<String>)> {
    if launcher.file_stem()?.eq_ignore_ascii_case("npx") {
        return Some((WrapperInstall::Npx, None));
    }
    let bin = launcher.parent()?;
    let candidates = [
        (bin.join("node_modules"), bin),
        (bin.join("../lib/node_modules"), bin.parent().unwrap_or(bin)),
    ];
    let cached = bin.file_name().is_some_and(|name| name == ".bin")
        && bin
            .ancestors()
            .nth(3)?
            .file_name()?
            .eq_ignore_ascii_case("_npx");
    let (install, modules) = if cached {
        (WrapperInstall::Npx, bin.parent()?.to_path_buf())
    } else {
        let (modules, prefix) = candidates.into_iter().find(|(dir, prefix)| {
            (*prefix == bin || bin.ends_with("bin"))
                && dir.join(package).join("package.json").is_file()
        })?;
        (WrapperInstall::Global(prefix.to_owned()), modules)
    };
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(modules.join(package).join("package.json")).ok()?)
            .ok()?;
    if manifest["name"] != package {
        return None;
    }
    let version = manifest["version"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    Some((install, version))
}

fn selected_wrapper(
    adapter: &AdapterConfig,
    package: &str,
    executable: &str,
) -> Option<(WrapperInstall, Option<String>)> {
    let (launcher, args) = resolve_adapter_command(adapter).ok()?;
    let path = Path::new(&launcher);
    if !path.file_stem()?.eq_ignore_ascii_case(executable)
        && args != ["--prefer-offline", "-y", package]
    {
        return None;
    }
    wrapper_install(path, package)
}

pub fn wrapper_upgrade_command(adapter: &AdapterConfig) -> Option<Command> {
    let (package, executable) = default_npm_adapter(adapter)?;
    let (install, _) = selected_wrapper(adapter, package, executable)?;
    match install {
        WrapperInstall::Npx => npm_command(&["--prefer-online", "-y", package, "--version"], "npx"),
        WrapperInstall::Global(prefix) => npm_command(
            &[
                "install",
                "-g",
                "--prefix",
                prefix.to_str()?,
                &format!("{package}@latest"),
            ],
            "npm",
        ),
    }
}

fn bundled_codex(adapter: &AdapterConfig) -> bool {
    adapter.quota_provider == "codex_local"
        && default_npm_adapter(adapter).is_some()
        && std::env::var_os("CODEX_PATH").is_none_or(|value| value.is_empty())
        && codex_model_command(adapter).is_some_and(|cmd| {
            cmd.as_std()
                .get_args()
                .any(|arg| Path::new(arg).ends_with("codex/bin/codex.js"))
        })
}

pub fn cli_upgrade_command(adapter: &AdapterConfig) -> Option<Command> {
    let kind = kind(adapter)?;
    if matches!(kind, CliKind::Codex | CliKind::Claude)
        && (default_npm_adapter(adapter).is_none() || bundled_codex(adapter))
    {
        return None;
    }
    let mut command = adapter_binary(adapter, kind)?;
    if kind == CliKind::Gemini || (kind == CliKind::Codex && command.as_std().get_args().len() > 0)
    {
        return None;
    }
    command.arg("update");
    Some(command)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexLoginMode {
    #[default]
    Browser,
    DeviceCode,
}

fn codex_login_args(mode: CodexLoginMode) -> Vec<String> {
    let mut args = vec!["login".into()];
    if mode == CodexLoginMode::DeviceCode {
        args.push("--device-auth".into());
    }
    args
}

pub async fn cli_login_command(
    adapter: &AdapterConfig,
    mode: CodexLoginMode,
) -> Result<Command, AcpError> {
    let unavailable =
        || AcpError::InvalidProfile("This installed launcher has no web sign-in workflow.".into());
    let kind = kind(adapter).ok_or_else(unavailable)?;
    if kind == CliKind::Gemini {
        return Err(unavailable());
    }
    if mode == CodexLoginMode::DeviceCode && kind != CliKind::Codex {
        return Err(AcpError::InvalidProfile(
            "Device-code sign-in is available for Codex only.".into(),
        ));
    }
    let mut process = adapter_binary(adapter, kind).ok_or_else(unavailable)?;
    let mut args = match kind {
        CliKind::Codex => codex_login_args(mode),
        CliKind::Claude => vec!["auth".into(), "login".into()],
        CliKind::Agy => vec!["acp".into(), "--login".into()],
        CliKind::Gemini => return Err(unavailable()),
    };
    let mut env = Vec::new();
    // Profile flags belong to the CLI, even when the executable is its interpreter.
    let cli = match kind {
        CliKind::Agy => "agy",
        CliKind::Codex => "codex",
        CliKind::Claude => "claude",
        CliKind::Gemini => "gemini",
    };
    apply_profile(adapter, cli, &mut args, &mut env).await?;
    process
        .args(args)
        .envs(env)
        .stdin(if kind == CliKind::Codex {
            Stdio::null()
        } else {
            Stdio::piped()
        });
    if kind == CliKind::Agy {
        process.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    }
    Ok(process)
}

pub async fn cli_logout_command(adapter: &AdapterConfig) -> Result<Command, AcpError> {
    let unavailable = || {
        AcpError::InvalidProfile(
            "This installed launcher has no supported profile sign-out command.".into(),
        )
    };
    let kind = kind(adapter).ok_or_else(unavailable)?;
    let (mut args, cli, variable) = match kind {
        CliKind::Codex => (vec!["logout".into()], "codex", "CODEX_HOME"),
        CliKind::Claude => (
            vec!["auth".into(), "logout".into()],
            "claude",
            "CLAUDE_CONFIG_DIR",
        ),
        CliKind::Agy | CliKind::Gemini => return Err(unavailable()),
    };
    let mut process = adapter_binary(adapter, kind).ok_or_else(unavailable)?;
    let mut env = adapter
        .extra_env
        .get(variable)
        .filter(|path| !path.trim().is_empty())
        .map(|path| (variable.to_owned(), path.clone()))
        .into_iter()
        .collect::<Vec<_>>();
    apply_profile(adapter, cli, &mut args, &mut env).await?;
    process.args(args).envs(env).stdin(Stdio::null());
    Ok(process)
}

#[derive(Serialize)]
pub struct WrapperVersion {
    pub installed: Option<String>,
    pub published: Option<String>,
    pub can_upgrade: bool,
    pub bundled_cli: bool,
}

#[derive(Serialize)]
pub struct CliVersion {
    pub wrapper: Option<WrapperVersion>,
    pub installed: Option<String>,
    pub published: Option<String>,
    pub can_upgrade: bool,
    pub can_sign_in: bool,
}

fn parse_version(text: &str) -> Option<String> {
    text.split(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .find_map(|part| {
            let parts = part.split('.').collect::<Vec<_>>();
            (parts.len() == 3 && parts.iter().all(|part| part.parse::<u32>().is_ok()))
                .then(|| part.to_string())
        })
}

async fn command_output(mut command: Command) -> Option<String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    prepare_isolated_command(&mut command);
    let child = command.spawn().ok()?;
    let mut guard = ProcessTreeGuard::attach(&child);
    let out = tokio::time::timeout(Duration::from_secs(12), child.wait_with_output()).await;
    guard.kill_tree();
    let out = out.ok()?.ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn published_agy_version() -> Option<String> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "darwin",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let libc = if cfg!(all(target_os = "linux", target_env = "musl")) {
        "_musl"
    } else {
        ""
    };
    // This is the same release manifest used by Google's official CLI installer.
    let manifest = format!(
        "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{os}_{arch}{libc}.json"
    );
    let http = crate::platform::outbound_http_builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let value: Value = http
        .get(manifest)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    parse_version(value.get("version")?.as_str()?)
}

pub async fn installed_cli_version(adapter: &AdapterConfig) -> Option<String> {
    let mut command = kind(adapter).and_then(|kind| adapter_binary(adapter, kind))?;
    command
        .arg("--version")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    command_output(command)
        .await
        .as_deref()
        .and_then(parse_version)
}

async fn npm_latest(package: &str) -> Option<String> {
    let http = crate::platform::outbound_http_builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let package = package.replace('/', "%2f");
    let data: Value = http
        .get(format!("https://registry.npmjs.org/{package}/latest"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    data["version"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub async fn cli_version(adapter: &AdapterConfig) -> CliVersion {
    let kind = kind(adapter);
    let wrapper = async {
        let (package, executable) = match adapter.quota_provider.as_str() {
            "codex_local" => ("@agentclientprotocol/codex-acp", "codex-acp"),
            "claude_local" => ("@agentclientprotocol/claude-agent-acp", "claude-agent-acp"),
            _ => return None,
        };
        Some(WrapperVersion {
            installed: selected_wrapper(adapter, package, executable)
                .and_then(|(_, version)| version),
            published: npm_latest(package).await,
            can_upgrade: wrapper_upgrade_command(adapter).is_some(),
            bundled_cli: bundled_codex(adapter),
        })
    };
    let published = async {
        match adapter.quota_provider.as_str() {
            "codex_local" => npm_latest("@openai/codex").await,
            "claude_local" => npm_latest("@anthropic-ai/claude-code").await,
            _ if kind == Some(CliKind::Agy) => published_agy_version().await,
            _ if kind == Some(CliKind::Gemini) => npm_latest("@google/gemini-cli").await,
            _ => None,
        }
    };
    let (installed, published, wrapper) =
        tokio::join!(installed_cli_version(adapter), published, wrapper);
    CliVersion {
        installed,
        published,
        wrapper,
        can_upgrade: cli_upgrade_command(adapter).is_some(),
        can_sign_in: kind.is_some_and(|kind| kind != CliKind::Gemini),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_selected_npm_wrapper_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for name in ["codex-acp", "claude-agent-acp"] {
            let package = format!("@agentclientprotocol/{name}");
            for (bin, modules, install) in [
                (
                    "bin",
                    "lib/node_modules",
                    WrapperInstall::Global(root.to_owned()),
                ),
                (
                    "win",
                    "win/node_modules",
                    WrapperInstall::Global(root.join("win")),
                ),
                (
                    "_npx/key/node_modules/.bin",
                    "_npx/key/node_modules",
                    WrapperInstall::Npx,
                ),
            ] {
                let launcher = root.join(bin).join(name);
                let dir = root.join(modules).join(&package);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::create_dir_all(launcher.parent().unwrap()).unwrap();
                let file = dir.join("package.json");
                assert!(wrapper_install(&launcher, &package).is_none());
                std::fs::write(&file, serde_json::json!({"name":package}).to_string()).unwrap();
                assert_eq!(wrapper_install(&launcher, &package).unwrap().1, None);
                std::fs::write(
                    &file,
                    serde_json::json!({"name":package,"version":"1.2.3"}).to_string(),
                )
                .unwrap();
                assert_eq!(
                    wrapper_install(&launcher, &package),
                    Some((install, Some("1.2.3".into())))
                );
            }
        }
    }

    #[test]
    fn profile_login_uses_browser_by_default_and_device_code_on_request() {
        assert_eq!(codex_login_args(CodexLoginMode::default()), ["login"]);
        assert_eq!(
            codex_login_args(CodexLoginMode::DeviceCode),
            ["login", "--device-auth"]
        );
    }
}
