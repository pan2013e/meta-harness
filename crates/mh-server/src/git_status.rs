use std::{process::Stdio, time::Duration};

use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use serde::Serialize;
use tokio::{io::AsyncReadExt, process::Command, sync::Mutex, time::Instant};

const CACHE_TTL: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
static CACHE: Mutex<Option<ProbeResult>> = Mutex::const_new(None);

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct GitStatus {
    pub git_available: bool,
    pub git_inconclusive: bool,
    pub git_version: Option<String>,
}

struct ProbeResult {
    started_at: Instant,
    completed_at: Instant,
    status: GitStatus,
}

impl ProbeResult {
    fn reusable(&self, requested_at: Instant, force: bool) -> bool {
        if force {
            self.started_at >= requested_at
        } else {
            self.completed_at.elapsed() < CACHE_TTL
        }
    }
}

pub(crate) async fn status() -> GitStatus {
    cached_status(false).await
}

pub(crate) async fn refresh() -> GitStatus {
    cached_status(true).await
}

async fn cached_status(force: bool) -> GitStatus {
    let requested_at = Instant::now();
    let mut cache = CACHE.lock().await;
    if let Some(previous) = cache.as_ref()
        && previous.reusable(requested_at, force)
    {
        return previous.status.clone();
    }
    let started_at = Instant::now();
    let status = tokio::time::timeout(PROBE_TIMEOUT, probe())
        .await
        .ok()
        .flatten()
        .unwrap_or(GitStatus {
            git_inconclusive: true,
            ..GitStatus::default()
        });
    *cache = (!status.git_inconclusive).then(|| ProbeResult {
        started_at,
        completed_at: Instant::now(),
        status: status.clone(),
    });
    status
}

async fn probe() -> Option<GitStatus> {
    let (program, args) = match tokio::task::spawn_blocking(|| {
        mh_acp::platform::resolve_command("git", &["--version".to_owned()])
    })
    .await
    .ok()?
    {
        Ok(invocation) => invocation,
        Err(mh_acp::AcpError::CommandNotFound(_)) => return Some(GitStatus::default()),
        Err(_) => return None,
    };
    let mut command = Command::new(program);
    prepare_isolated_command(&mut command);
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let _guard = ProcessTreeGuard::attach(&child);
    let mut stdout = child.stdout.take()?.take(128);
    let mut version = Vec::new();
    stdout.read_to_end(&mut version).await.ok()?;
    drop(stdout);
    child.wait().await.ok()?.success().then(|| GitStatus {
        git_available: true,
        git_inconclusive: false,
        git_version: numeric_version(std::str::from_utf8(&version).unwrap_or_default()),
    })
}

/// Keep Git's numeric version and discard vendor suffixes or other executable output.
fn numeric_version(output: &str) -> Option<String> {
    let mut parts = output
        .strip_prefix("git version ")?
        .split_whitespace()
        .next()?
        .split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next()?.parse::<u16>().ok()?;
    let patch = parts.next()?.parse::<u16>().ok()?;
    Some(format!("{major}.{minor}.{patch}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_refresh_needs_a_probe_started_after_the_request() {
        let t = Instant::now();
        let probe = ProbeResult {
            started_at: t - Duration::from_secs(2),
            completed_at: t,
            status: GitStatus::default(),
        };
        let requested_at = t - Duration::from_secs(1);
        assert!(probe.reusable(requested_at, false));
        assert!(!probe.reusable(requested_at, true));
        assert!(probe.reusable(probe.started_at, true));
    }

    #[test]
    fn exposes_only_the_numeric_git_version() {
        for output in [
            "git version 2.55.0.windows.3\n",
            "git version 2.55.0 (Apple Git-154)",
            "git version 2.55.0\n",
        ] {
            assert_eq!(numeric_version(output).as_deref(), Some("2.55.0"));
        }
        for output in [
            "arbitrary tool output",
            "git version 2.55.hidden",
            "git version 2.55",
            "git version 999999.55.0",
        ] {
            assert_eq!(numeric_version(output), None);
        }
    }
}
