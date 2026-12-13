use std::{ffi::OsStr, io, path::Path, process::Stdio};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::{Child, Command},
};

use crate::{
    AcpError,
    platform::{ProcessTreeGuard, prepare_isolated_command},
};

const SENSITIVE_CREDENTIALS: &[&str] = &[
    "MH_DESKTOP_TOKEN",
    "MH_AUTH_TOKEN",
    "MH_PAIRING_TOKEN",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "GITLAB_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_API_KEY",
    "GEMINI_API_KEY",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "NPM_TOKEN",
    "NODE_AUTH_TOKEN",
    "CARGO_REGISTRY_TOKEN",
];

#[cfg(any(target_os = "linux", test))]
const SCOPED_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_TIME",
    "LANGUAGE",
    "TZ",
    "TERM",
    "COLORTERM",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "NPM_CONFIG_PREFIX",
    "CODEX_PATH",
    "CLAUDE_CODE_EXECUTABLE",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "CARGO_BUILD_JOBS",
    "CARGO_INCREMENTAL",
    "CARGO_TERM_COLOR",
    "CARGO_PROFILE_DEV_DEBUG",
    "CARGO_PROFILE_TEST_DEBUG",
    "RUSTFLAGS",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "CI",
    "UV_CACHE_DIR",
    "UV_PYTHON_PREFERENCE",
    "PIP_DISABLE_PIP_VERSION_CHECK",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONUNBUFFERED",
    "EDITOR",
    "VISUAL",
    "PAGER",
];

pub(crate) fn strip_ambient_credentials(command: &mut std::process::Command) {
    strip_ambient_credentials_from(command, std::env::vars_os());
}

fn strip_ambient_credentials_from<I>(command: &mut std::process::Command, vars: I)
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    for name in SENSITIVE_CREDENTIALS {
        command.env_remove(name);
    }
    for (key, _) in vars {
        if key.to_str().is_some_and(|name| {
            name.get(..3)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("MH_"))
        }) {
            command.env_remove(key);
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn apply_scoped_env_allowlist(command: &mut std::process::Command) {
    apply_scoped_env_allowlist_from(command, std::env::vars_os());
}

#[cfg(any(target_os = "linux", test))]
fn apply_scoped_env_allowlist_from<I>(command: &mut std::process::Command, vars: I)
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    command.env_clear();
    for (key, value) in vars {
        if key
            .to_str()
            .is_some_and(|name| SCOPED_ENV_ALLOWLIST.contains(&name))
        {
            command.env(key, value);
        }
    }
}

pub(crate) enum WorkerProcess {
    Direct(Child, ProcessTreeGuard),
    #[cfg(target_os = "linux")]
    Scoped(crate::worker_scope::ScopedWorker),
}

impl WorkerProcess {
    pub(crate) fn alive(&mut self) -> bool {
        match self {
            Self::Direct(child, _) => matches!(child.try_wait(), Ok(None)),
            #[cfg(target_os = "linux")]
            Self::Scoped(child) => child.alive(),
        }
    }

    pub(crate) fn stop(&mut self) {
        match self {
            Self::Direct(child, guard) => {
                guard.kill_tree();
                let _ = child.start_kill();
            }
            #[cfg(target_os = "linux")]
            Self::Scoped(child) => child.stop(),
        }
    }

    pub(crate) async fn wait(&mut self) -> io::Result<i32> {
        match self {
            Self::Direct(child, _) => Ok(child.wait().await?.code().unwrap_or(-1)),
            #[cfg(target_os = "linux")]
            Self::Scoped(child) => child.wait().await,
        }
    }
}

pub(crate) struct WorkerIo {
    pub process: WorkerProcess,
    pub stdin: Option<Box<dyn AsyncWrite + Send + Unpin>>,
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    pub stderr: Option<Box<dyn AsyncRead + Send + Unpin>>,
}

pub(crate) async fn spawn(
    program: &OsStr,
    args: Vec<String>,
    cwd: &Path,
    env: Vec<(String, String)>,
    interactive: bool,
    #[cfg(target_os = "linux")] scope: Option<&crate::worker_scope::WorkerScope>,
    #[cfg(target_os = "linux")] fs_isolation: Option<&crate::FsIsolationPolicy>,
) -> Result<WorkerIo, AcpError> {
    let cwd = dunce::simplified(cwd);
    #[cfg(target_os = "linux")]
    if let Some(scope) = scope {
        let scoped = scope
            .spawn_with_policy(program, args, cwd.to_path_buf(), &env, fs_isolation)
            .await?;
        return Ok(WorkerIo {
            process: WorkerProcess::Scoped(scoped.child),
            stdin: interactive.then_some(Box::new(scoped.stdin)),
            stdout: Box::new(scoped.stdout),
            stderr: Some(Box::new(scoped.stderr)),
        });
    }
    #[cfg(target_os = "linux")]
    if fs_isolation.is_some() && crate::signal_scope::workers_scoped() {
        return Err(AcpError::PermissionDenied(
            "The remote worker has no filesystem scope.".into(),
        ));
    }

    let mut cmd = Command::new(program);
    crate::platform::add_command_args(cmd.as_std_mut(), &args);
    cmd.current_dir(cwd)
        .stdin(if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    prepare_isolated_command(&mut cmd);
    strip_ambient_credentials(cmd.as_std_mut());
    // Re-apply global proxy defaults before explicit per-turn/per-adapter overrides.
    cmd.envs(mh_core::outbound_proxy::environment());
    cmd.envs(env);
    let mut child = cmd.spawn()?;
    let guard = ProcessTreeGuard::attach(&child);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::ProcessExited("missing child stdout".into()))?;
    let stdin = child
        .stdin
        .take()
        .map(|stream| Box::new(stream) as Box<dyn AsyncWrite + Send + Unpin>);
    let stderr = child
        .stderr
        .take()
        .map(|stream| Box::new(stream) as Box<dyn AsyncRead + Send + Unpin>);
    Ok(WorkerIo {
        process: WorkerProcess::Direct(child, guard),
        stdin,
        stdout: Box::new(stdout),
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_credentials_survive_worker_launch() {
        let mut cmd = std::process::Command::new("fixture");
        strip_ambient_credentials(&mut cmd);
        cmd.env("MH_BRIDGE_TOKEN", "bridge")
            .env("ANTHROPIC_API_KEY", "explicit");
        let keys: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(keys[OsStr::new("MH_DESKTOP_TOKEN")], None);
        assert_eq!(keys[OsStr::new("GITHUB_TOKEN")], None);
        for name in [
            "CODEX_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "NPM_TOKEN",
            "NODE_AUTH_TOKEN",
            "CARGO_REGISTRY_TOKEN",
        ] {
            assert_eq!(keys.get(OsStr::new(name)), Some(&None), "{name}");
        }
        assert_eq!(
            keys[OsStr::new("MH_BRIDGE_TOKEN")],
            Some(OsStr::new("bridge"))
        );
        assert_eq!(
            keys[OsStr::new("ANTHROPIC_API_KEY")],
            Some(OsStr::new("explicit"))
        );
        assert!(!keys.contains_key(OsStr::new("PATH")));
    }

    #[test]
    fn ambient_mh_server_variables_are_stripped_unless_explicitly_passed() {
        let mut cmd = std::process::Command::new("fixture");
        let vars = [
            ("MH_REMOTE_ROOT", "/workspace"),
            ("MH_OUTBOUND_PROXY", "http://host.docker.internal:7890"),
            ("MH_TRUSTED_PROXIES", "127.0.0.1/32"),
            ("MH_PERSIST_PAIRING_TOKEN", "1"),
            ("PATH", "/usr/bin"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()));
        strip_ambient_credentials_from(&mut cmd, vars);
        cmd.env("MH_BRIDGE_TOKEN", "bridge-secret");
        let keys: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        for name in [
            "MH_REMOTE_ROOT",
            "MH_OUTBOUND_PROXY",
            "MH_TRUSTED_PROXIES",
            "MH_PERSIST_PAIRING_TOKEN",
        ] {
            assert_eq!(keys.get(OsStr::new(name)), Some(&None), "{name}");
        }
        assert_eq!(
            keys.get(OsStr::new("MH_BRIDGE_TOKEN")),
            Some(&Some(OsStr::new("bridge-secret")))
        );
        assert!(!keys.contains_key(OsStr::new("PATH")));
    }

    #[test]
    fn scoped_env_allowlist_drops_unknown_secrets_and_ambient_proxy() {
        let mut cmd = std::process::Command::new("fixture");
        let vars = [
            ("PATH", "/usr/local/bin:/usr/bin"),
            ("HOME", "/home/node"),
            ("LANG", "C.UTF-8"),
            ("TZ", "UTC"),
            ("CODEX_PATH", "/usr/local/bin/codex"),
            ("CLAUDE_CODE_EXECUTABLE", "/usr/local/bin/claude"),
            ("CARGO_BUILD_JOBS", "4"),
            ("NODE_EXTRA_CA_CERTS", "/etc/ssl/certs/ca-certificates.crt"),
            ("CUSTOM_SECRET", "super-secret"),
            ("AWS_SECRET_ACCESS_KEY", "aws-secret"),
            ("MH_PAIRING_TOKEN", "pairing-secret"),
            ("SSH_AUTH_SOCK", "/tmp/ssh-agent.sock"),
            ("HTTP_PROXY", "http://ambient-proxy:8080"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()));
        apply_scoped_env_allowlist_from(&mut cmd, vars);
        let keys: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            keys.get(OsStr::new("PATH")),
            Some(&Some(OsStr::new("/usr/local/bin:/usr/bin")))
        );
        assert_eq!(
            keys.get(OsStr::new("HOME")),
            Some(&Some(OsStr::new("/home/node")))
        );
        assert_eq!(
            keys.get(OsStr::new("CODEX_PATH")),
            Some(&Some(OsStr::new("/usr/local/bin/codex")))
        );
        assert_eq!(
            keys.get(OsStr::new("CLAUDE_CODE_EXECUTABLE")),
            Some(&Some(OsStr::new("/usr/local/bin/claude")))
        );
        assert_eq!(
            keys.get(OsStr::new("CARGO_BUILD_JOBS")),
            Some(&Some(OsStr::new("4")))
        );
        assert_eq!(
            keys.get(OsStr::new("NODE_EXTRA_CA_CERTS")),
            Some(&Some(OsStr::new("/etc/ssl/certs/ca-certificates.crt")))
        );
        for blocked in [
            "CUSTOM_SECRET",
            "AWS_SECRET_ACCESS_KEY",
            "MH_PAIRING_TOKEN",
            "SSH_AUTH_SOCK",
            "HTTP_PROXY",
        ] {
            assert!(!keys.contains_key(OsStr::new(blocked)), "{blocked}");
        }
    }
}
