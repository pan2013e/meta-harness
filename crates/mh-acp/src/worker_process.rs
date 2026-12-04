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

pub(crate) fn strip_ambient_credentials(command: &mut std::process::Command) {
    for name in SENSITIVE_CREDENTIALS {
        command.env_remove(name);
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
    mut env: Vec<(String, String)>,
    interactive: bool,
    #[cfg(target_os = "linux")] scope: Option<&crate::worker_scope::WorkerScope>,
    #[cfg(target_os = "linux")] fs_isolation: Option<&crate::FsIsolationPolicy>,
) -> Result<WorkerIo, AcpError> {
    let cwd = dunce::simplified(cwd);
    // Match the broker's existing precedence: its outbound proxy settings override
    // any command-supplied proxy environment. ACP startup can apply its profile last.
    if !interactive {
        env.extend(mh_core::outbound_proxy::environment());
    }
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
    cmd.args(args)
        .current_dir(cwd)
        .stdin(if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    prepare_isolated_command(&mut cmd);
    strip_ambient_credentials(cmd.as_std_mut());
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
}
