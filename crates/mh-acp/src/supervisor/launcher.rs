use super::*;

pub fn resolve_adapter_command(adapter: &AdapterConfig) -> Result<(String, Vec<String>), AcpError> {
    if !adapter.enabled {
        return Err(AcpError::CommandNotFound(format!(
            "{} is disabled",
            adapter.display_name
        )));
    }
    let mut missing = if adapter.command.is_empty() {
        adapter.display_name.clone()
    } else {
        adapter.command.clone()
    };
    if let Some((package, executable)) = default_npm_adapter(adapter) {
        if let Some(bin) = find_cli_binary(executable) {
            return Ok((bin.to_string_lossy().into_owned(), Vec::new()));
        }
        if executable == "claude-agent-acp" && find_cli_binary("claude").is_none() {
            missing = "Claude Code CLI or claude-agent-acp".into();
        } else {
            if let Some(bin) =
                npm_cache_dir().and_then(|cache| cached_npm_adapter(&cache, package, executable))
            {
                return Ok((bin.to_string_lossy().into_owned(), Vec::new()));
            }
            if let Some(npx) = find_cli_binary("npx") {
                return Ok((
                    npx.to_string_lossy().into_owned(),
                    vec!["--prefer-offline".into(), "-y".into(), package.into()],
                ));
            }
        }
    } else if !adapter.command.is_empty()
        && let Some(bin) = find_cli_binary(&adapter.command)
    {
        return Ok((bin.to_string_lossy().into_owned(), adapter.args.clone()));
    }
    for fb in &adapter.fallback_commands {
        if !fb.command.is_empty()
            && let Some(bin) = find_cli_binary(&fb.command)
        {
            return Ok((bin.to_string_lossy().into_owned(), fb.args.clone()));
        }
    }
    Err(AcpError::CommandNotFound(missing))
}

pub(crate) fn default_npm_adapter(adapter: &AdapterConfig) -> Option<(&'static str, &'static str)> {
    let (package, executable) = match adapter.quota_provider.as_str() {
        "codex_local" => ("@agentclientprotocol/codex-acp", "codex-acp"),
        "claude_local" => ("@agentclientprotocol/claude-agent-acp", "claude-agent-acp"),
        _ => return None,
    };
    (adapter.command == "npx" && adapter.args == ["-y", package]).then_some((package, executable))
}

fn npm_cache_dir() -> Option<PathBuf> {
    std::env::var_os("npm_config_cache")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                dirs::cache_dir().map(|path| path.join("npm-cache"))
            } else {
                dirs::home_dir().map(|path| path.join(".npm"))
            }
        })
}

pub(super) fn cached_npm_adapter(cache: &Path, package: &str, executable: &str) -> Option<PathBuf> {
    let shim_name = if cfg!(windows) {
        format!("{executable}.cmd")
    } else {
        executable.into()
    };
    std::fs::read_dir(cache.join("_npx"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let manifest = entry.path().join("package.json");
            let data: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&manifest).ok()?).ok()?;
            let packages = data.pointer("/_npx/packages")?.as_array()?;
            if packages.len() != 1 || packages[0].as_str() != Some(package) {
                return None;
            }
            let modules = entry.path().join("node_modules");
            let shim = modules.join(".bin").join(&shim_name);
            if !modules.join(package).join("package.json").is_file() {
                return None;
            }
            let shim = which::which(shim).ok()?;
            Some((manifest.metadata().and_then(|m| m.modified()).ok(), shim))
        })
        .max()
        .map(|(_, shim)| shim)
}
