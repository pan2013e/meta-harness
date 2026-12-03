use std::{ffi::OsStr, io, path::Path, process::Stdio};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::{Child, Command},
};

use crate::{
    AcpError,
    platform::{ProcessTreeGuard, prepare_isolated_command},
};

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
) -> Result<WorkerIo, AcpError> {
    let cwd = dunce::simplified(cwd);
    // Match the broker's existing precedence: its outbound proxy settings override
    // any command-supplied proxy environment. ACP startup can apply its profile last.
    if !interactive {
        env.extend(mh_core::outbound_proxy::environment());
    }
    #[cfg(target_os = "linux")]
    if let Some(scope) = scope {
        let scoped = scope.spawn(program, args, cwd.to_path_buf(), &env).await?;
        return Ok(WorkerIo {
            process: WorkerProcess::Scoped(scoped.child),
            stdin: interactive.then_some(Box::new(scoped.stdin)),
            stdout: Box::new(scoped.stdout),
            stderr: Some(Box::new(scoped.stderr)),
        });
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
