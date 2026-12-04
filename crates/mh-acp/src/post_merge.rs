use std::{io, path::Path, time::Duration};

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::{AcpError, FsIsolationPolicy, platform::shell_command_invocation, worker_process};

const OUTPUT_LIMIT: usize = 256 * 1024;

pub async fn run_post_merge_check(
    cwd: &Path,
    command: &str,
    isolation: Option<(&Path, &FsIsolationPolicy)>,
) -> Result<(i32, String), AcpError> {
    tokio::time::timeout(Duration::from_secs(600), run(cwd, command, isolation))
        .await
        .map_err(|_| AcpError::Timeout("Post-merge check exceeded 10 minutes.".into()))?
}

async fn run(
    cwd: &Path,
    command: &str,
    isolation: Option<(&Path, &FsIsolationPolicy)>,
) -> Result<(i32, String), AcpError> {
    let remote_command = if let Some(remote) = crate::ssh_worktrees::lookup(cwd) {
        let script = crate::ssh_worktrees::terminal_script(command, &[], [])?;
        Some(
            remote
                .prepare_command(Path::new(""), &script, false)
                .await?,
        )
    } else {
        None
    };
    let (program, args) = if let Some(remote) = &remote_command {
        (remote.program.clone(), remote.args.clone())
    } else {
        let (program, args) = shell_command_invocation(command);
        let program = which::which(&program)
            .map_err(|error| io::Error::new(io::ErrorKind::NotFound, error))?;
        (program, args)
    };
    #[cfg(target_os = "linux")]
    let scope = match isolation {
        Some((launcher, _)) => Some(crate::worker_scope::WorkerScope::start(launcher)?),
        None if crate::signal_scope::workers_scoped() => {
            return Err(AcpError::PermissionDenied(
                "The remote post-merge check has no filesystem scope.".into(),
            ));
        }
        None => None,
    };
    #[cfg(target_os = "linux")]
    let policy = isolation.map(|(_, policy)| policy);
    #[cfg(target_os = "linux")]
    let transport_policy = policy
        .filter(|_| remote_command.is_some())
        .map(FsIsolationPolicy::for_ssh_transport);
    #[cfg(not(target_os = "linux"))]
    if isolation.is_some() {
        return Err(AcpError::PermissionDenied(
            "Remote post-merge checks require Linux filesystem isolation.".into(),
        ));
    }
    let mut worker = worker_process::spawn(
        program.as_os_str(),
        args,
        cwd,
        Vec::new(),
        false,
        #[cfg(target_os = "linux")]
        scope.as_ref(),
        #[cfg(target_os = "linux")]
        transport_policy.as_ref().or(policy),
    )
    .await?;
    let (status, out, err) =
        tokio::try_join!(worker.process.wait(), capture(worker.stdout), async {
            match worker.stderr {
                Some(stderr) => capture(stderr).await,
                None => Ok(Vec::new()),
            }
        },)?;
    if let Some(remote) = remote_command {
        remote.finish(false).await?;
    }
    let mut merged = out;
    if !merged.is_empty() && !err.is_empty() {
        merged.push(b'\n');
    }
    merged.extend(err);
    let mut output = String::from_utf8_lossy(&merged).into_owned();
    output.truncate(output.floor_char_boundary(OUTPUT_LIMIT));
    Ok((status, output))
}

async fn capture(mut source: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 8_192];
    loop {
        let read = source.read(&mut buffer).await?;
        if read == 0 {
            return Ok(output);
        }
        let keep = read.min((OUTPUT_LIMIT / 2).saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
    }
}
