use std::{process::Stdio, time::Duration};

use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use serde::Serialize;
use tokio::{io::AsyncReadExt, process::Command, sync::Mutex, time::Instant};

const CACHE_TTL: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
static CACHE: Mutex<Option<(Instant, GitStatus)>> = Mutex::const_new(None);

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct GitStatus {
    pub git_available: bool,
    pub git_version: Option<String>,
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
    if let Some((checked_at, status)) = cache.as_ref()
        && ((!force && checked_at.elapsed() < CACHE_TTL) || *checked_at >= requested_at)
    {
        return status.clone();
    }
    let status = tokio::time::timeout(PROBE_TIMEOUT, probe())
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    *cache = Some((Instant::now(), status.clone()));
    status
}

async fn probe() -> Option<GitStatus> {
    let program = tokio::task::spawn_blocking(|| which::which("git"))
        .await
        .ok()?
        .ok()?;
    let mut command = Command::new(program);
    prepare_isolated_command(&mut command);
    let mut child = command
        .arg("--version")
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
