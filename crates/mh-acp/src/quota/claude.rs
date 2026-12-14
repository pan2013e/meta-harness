use super::*;

use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Instant;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, watch};

// Proactively rotate before Claude Code's own internal refresh window (~5-10 min)
// so concurrent ACP workers do not enter native rotation at the same instant.
const PROACTIVE_REFRESH_MARGIN_MS: i64 = 15 * 60 * 1000;
// Passive quota probes wait briefly before returning unavailable; turn startup
// waits until the in-flight rotation finishes (bounded by the turn deadline)
// so claude-agent-acp is never launched on top of an active native refresh.
const PASSIVE_REFRESH_WAIT: Duration = Duration::from_secs(10);
// Hard stop for a refresh that never exits. A rotation that has started
// normally completes well before this, so termination here is a last resort.
const REFRESH_LIMIT: Duration = Duration::from_secs(90);
// Avoid hammering Claude Code in a tight loop when a refresh finishes without
// rotating an unchanged token (for example, after a revoked refresh token).
const REFRESH_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_REFRESH_STDERR_BYTES: usize = 4096;
const REFRESH_LOCK_POLL: Duration = Duration::from_millis(200);

#[derive(Default)]
struct RefreshState {
    in_flight: Option<watch::Receiver<bool>>,
    last_failed: Option<([u8; 32], Instant)>,
}

#[derive(Default)]
struct ProfileCoordinator {
    active_workers: AtomicUsize,
    turn_refresh_gate: Mutex<()>,
    refresh: Mutex<RefreshState>,
}

impl ProfileCoordinator {
    fn has_active_workers(&self) -> bool {
        self.active_workers.load(Ordering::Acquire) > 0
    }
}

/// RAII lease tracking a live or starting `claude_local` ACP worker on a profile.
/// While any lease is held, passive quota probes and parallel turn startups will
/// never spawn an out-of-band `claude` refresh process that could race on the
/// single-use OAuth refresh token.
pub(crate) struct ClaudeWorkerLease {
    coordinator: Arc<ProfileCoordinator>,
}

impl Drop for ClaudeWorkerLease {
    fn drop(&mut self) {
        self.coordinator
            .active_workers
            .fetch_sub(1, Ordering::AcqRel);
    }
}

type Coordinators = Mutex<HashMap<PathBuf, Arc<ProfileCoordinator>>>;
static COORDINATORS: LazyLock<Coordinators> = LazyLock::new(Mutex::default);

async fn coordinator_for(profile: Option<&Path>) -> Option<(PathBuf, Arc<ProfileCoordinator>)> {
    let dir = profile_home(profile, "CLAUDE_CONFIG_DIR", ".claude")?;
    let key = profile_key(dir).await;
    let coordinator = COORDINATORS
        .lock()
        .await
        .entry(key.clone())
        .or_default()
        .clone();
    Some((key, coordinator))
}

fn claude_uses_static_env_auth(adapter: &AdapterConfig) -> bool {
    adapter.quota_provider != "claude_local"
        || [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ]
        .iter()
        .any(|key| adapter.extra_env.get(*key).is_some_and(|v| !v.is_empty()))
}

pub(crate) async fn acquire_claude_worker_lease(
    adapter: &AdapterConfig,
) -> Option<ClaudeWorkerLease> {
    if claude_uses_static_env_auth(adapter) {
        return None;
    }
    let (_, coordinator) = coordinator_for(claude_profile(adapter)).await?;
    coordinator.active_workers.fetch_add(1, Ordering::AcqRel);
    Some(ClaudeWorkerLease { coordinator })
}

pub(crate) async fn claude_needs_refresh(adapter: &AdapterConfig) -> bool {
    if claude_uses_static_env_auth(adapter) {
        return false;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let Some(current) = read_claude_oauth_credentials(claude_profile(adapter)).await else {
        return false;
    };
    current.can_refresh(now)
        && current
            .access_expires_at
            .is_some_and(|expiry| expiry <= now + PROACTIVE_REFRESH_MARGIN_MS)
}

enum ProfileLock {
    /// Holds the lock, or `None` on filesystems without advisory locks.
    Ready(Option<std::fs::File>),
    Busy,
}

// Never block here. Another Meta-Harness process can hold this lock for as long
// as REFRESH_LIMIT, which would outlast the caller's own wait limit.
async fn try_profile_refresh_lock(profile_dir: &Path) -> ProfileLock {
    let lock_path = profile_dir.join(".mh-oauth-refresh.lock");
    tokio::task::spawn_blocking(move || {
        let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
        else {
            return ProfileLock::Ready(None);
        };
        match file.try_lock() {
            Ok(()) => ProfileLock::Ready(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => ProfileLock::Busy,
            Err(std::fs::TryLockError::Error(_)) => ProfileLock::Ready(None),
        }
    })
    .await
    .unwrap_or(ProfileLock::Ready(None))
}

fn redact_refresh_diagnostic(raw: &str) -> String {
    let mut sanitized = Vec::new();
    for token in raw.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let sensitive = lower.contains("sk-ant-")
            || lower.contains("bearer")
            || lower.contains("refresh_token")
            || lower.contains("access_token")
            || (token.len() >= 32
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')));
        if sensitive {
            sanitized.push("[redacted]");
        } else {
            sanitized.push(token);
        }
    }
    let joined = sanitized.join(" ");
    if joined.len() > 400 {
        format!("{}…", &joined[..joined.floor_char_boundary(400)])
    } else {
        joined
    }
}

// Claude Code owns rotation. "auth status" can exit before a refresh finishes.
// Start the restricted CLI with an empty input stream so it completes startup
// without a prompt, a model request, project settings, or a saved conversation.
// Only the subsequent credential read determines whether rotation succeeded.
fn spawn_native_refresh(
    cli: &Path,
    profile: Option<&Path>,
    env: &[(String, String)],
) -> std::io::Result<(tokio::process::Child, tempfile::TempDir)> {
    let scratch = tempfile::tempdir()?;
    let mut cmd = cli_process(cli);
    crate::worker_process::strip_ambient_credentials(cmd.as_std_mut());
    prepare_isolated_command(&mut cmd);
    cmd.env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR")
        .current_dir(scratch.path())
        .args([
            "--setting-sources",
            "",
            "--restricted",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools",
            "",
            "--no-session-persistence",
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // The detached owner below reaps the child. Dropping it must not kill
        // a refresh between token rotation and the credential write.
        .kill_on_drop(false);
    // Keep the ordinary profile implicit for the default macOS Keychain entry.
    let configured = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|path| !path.is_empty());
    if let Some(path) = profile.or_else(|| configured.as_deref().map(Path::new)) {
        let path = std::fs::canonicalize(path)?;
        cmd.env("CLAUDE_CONFIG_DIR", dunce::simplified(&path));
    }
    Ok((cmd.spawn()?, scratch))
}

async fn drain_bounded_stderr(stderr: Option<tokio::process::ChildStderr>) -> String {
    let Some(mut pipe) = stderr else {
        return String::new();
    };
    let mut captured = Vec::new();
    let mut chunk = [0u8; 1024];
    while let Ok(read) = pipe.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        let remaining = MAX_REFRESH_STDERR_BYTES.saturating_sub(captured.len());
        if remaining > 0 {
            captured.extend_from_slice(&chunk[..read.min(remaining)]);
        }
    }
    String::from_utf8_lossy(&captured).trim().to_string()
}

// Run the refresh in a task that outlives its callers. A turn startup deadline,
// Stop, or a dropped quota request only stops waiting. Killing Claude Code after
// the server rotates the refresh token but before the profile write would leave
// a revoked token on disk and force the user to sign in again.
fn supervise_refresh(
    mut child: tokio::process::Child,
    scratch: tempfile::TempDir,
    file_lock: Option<std::fs::File>,
    coordinator: Arc<ProfileCoordinator>,
    profile: Option<PathBuf>,
    previous_fingerprint: Option<[u8; 32]>,
    done: watch::Sender<bool>,
) {
    tokio::spawn(async move {
        let guard = ProcessTreeGuard::attach(&child);
        let stderr_task = tokio::spawn(drain_bounded_stderr(child.stderr.take()));
        let exit_status = match tokio::time::timeout(REFRESH_LIMIT, child.wait()).await {
            Ok(Ok(status)) => Some(status),
            Ok(Err(error)) => {
                tracing::warn!(%error, "Could not wait for Claude Code credential refresh");
                None
            }
            Err(_) => {
                tracing::warn!("Claude Code credential refresh did not exit. Stopping it");
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
        };
        let stderr_text = stderr_task.await.unwrap_or_default();
        drop(guard);
        drop(scratch);

        let updated_fingerprint = read_claude_oauth_credentials(profile.as_deref())
            .await
            .and_then(|cred| cred.fingerprint());
        let rotated = updated_fingerprint.is_some() && updated_fingerprint != previous_fingerprint;
        if !rotated {
            let diagnostic = redact_refresh_diagnostic(&stderr_text);
            tracing::warn!(
                status = ?exit_status.map(|s| s.to_string()),
                stderr = %diagnostic,
                "Claude Code credential refresh finished without rotating the OAuth token"
            );
            if let Some(fp) = previous_fingerprint {
                coordinator.refresh.lock().await.last_failed = Some((fp, Instant::now()));
            }
        } else {
            coordinator.refresh.lock().await.last_failed = None;
        }
        drop(file_lock);
        // Even a nonzero exit can have rotated the profile before termination.
        let _ = done.send(true);
    });
}

async fn profile_key(dir: PathBuf) -> PathBuf {
    match tokio::fs::canonicalize(&dir).await {
        Ok(path) => dunce::simplified(&path).to_owned(),
        Err(_) => dir,
    }
}

async fn renew(
    previous: &ClaudeOAuth,
    now: i64,
    profile: Option<&Path>,
    env: &[(String, String)],
    wait_full: bool,
    resolve_cli: impl FnOnce() -> Option<PathBuf>,
) -> Result<Option<ClaudeOAuth>, ErrorKind> {
    let (key, coordinator) = coordinator_for(profile).await.ok_or(ErrorKind::NotFound)?;
    if coordinator.has_active_workers() {
        tracing::debug!(
            "Skipping out-of-band Claude Code OAuth refresh while a Claude ACP worker is active"
        );
        return Ok(read_claude_oauth_credentials(profile).await);
    }

    let previous_fp = previous.fingerprint();
    let deadline = tokio::time::Instant::now()
        + if wait_full {
            REFRESH_LIMIT
        } else {
            PASSIVE_REFRESH_WAIT
        };
    let mut done = loop {
        {
            let mut state = coordinator.refresh.lock().await;
            if let Some(existing) = &state.in_flight
                && !*existing.borrow()
                && existing.has_changed().is_ok()
            {
                break Some(existing.clone());
            }
            state.in_flight = None;
            if let (Some(fp), Some((failed_fp, failed_at))) = (previous_fp, state.last_failed)
                && fp == failed_fp
                && failed_at.elapsed() < REFRESH_FAILURE_COOLDOWN
            {
                tracing::debug!(
                    "Skipping Claude Code OAuth refresh during failure cooldown for unchanged token"
                );
                break None;
            }
            // Re-check inside the advisory cross-process file lock so external
            // instances never rotate the same single-use refresh token concurrently.
            let lock = try_profile_refresh_lock(&key).await;
            let still_current = read_claude_oauth_credentials(profile)
                .await
                .is_some_and(|current| current.token == previous.token && current.can_refresh(now));
            if !still_current || coordinator.has_active_workers() {
                break None;
            }
            if let ProfileLock::Ready(file_lock) = lock {
                let cli = resolve_cli().ok_or(ErrorKind::NotFound)?;
                let (child, scratch) =
                    spawn_native_refresh(&cli, profile, env).map_err(|error| error.kind())?;
                let (sender, done) = watch::channel(false);
                supervise_refresh(
                    child,
                    scratch,
                    file_lock,
                    Arc::clone(&coordinator),
                    profile.map(Path::to_path_buf),
                    previous_fp,
                    sender,
                );
                state.in_flight = Some(done.clone());
                break Some(done);
            }
        }
        // Another process is refreshing. Wait without holding the in-process lock.
        if tokio::time::Instant::now() >= deadline {
            tracing::debug!(
                wait_full,
                "Another process is still refreshing Claude Code credentials. Continuing without waiting"
            );
            break None;
        }
        tokio::time::sleep(REFRESH_LOCK_POLL).await;
    };
    if let Some(done) = done.as_mut()
        && tokio::time::timeout_at(deadline, done.wait_for(|finished| *finished))
            .await
            .is_err()
    {
        tracing::debug!(
            wait_full,
            "Claude Code credential refresh is still running. Continuing without waiting"
        );
    }
    Ok(read_claude_oauth_credentials(profile).await)
}

// Keep only a fingerprint in the ACP reuse key. A sibling or the quota probe
// may have refreshed this profile since the previous turn.
pub(crate) async fn prepare_claude_turn(adapter: &AdapterConfig) -> Option<[u8; 32]> {
    prepare_turn_with(adapter, || find_cli_binary("claude")).await
}

async fn prepare_turn_with(
    adapter: &AdapterConfig,
    resolve_cli: impl FnOnce() -> Option<PathBuf>,
) -> Option<[u8; 32]> {
    if claude_uses_static_env_auth(adapter) {
        return None;
    }
    let profile = claude_profile(adapter);
    let (_, coordinator) = coordinator_for(profile).await?;
    let _gate = coordinator.turn_refresh_gate.lock().await;
    let now = chrono::Utc::now().timestamp_millis();
    let mut current = read_claude_oauth_credentials(profile).await?;
    if !coordinator.has_active_workers()
        && current.can_refresh(now)
        && current
            .access_expires_at
            .is_some_and(|expiry| expiry <= now + PROACTIVE_REFRESH_MARGIN_MS)
    {
        let env = crate::profile::adapter_network_and_identity_env(adapter);
        match renew(&current, now, profile, &env, true, resolve_cli).await {
            Ok(updated) => current = updated?,
            Err(reason) => {
                tracing::warn!(%reason, "Could not start Claude Code refresh. Continuing with the current profile")
            }
        }
    }
    current.fingerprint()
}

pub(super) fn claude_profile(adapter: &AdapterConfig) -> Option<&Path> {
    adapter.profile_dir.as_deref().or_else(|| {
        adapter
            .extra_env
            .get("CLAUDE_CONFIG_DIR")
            .filter(|value| !value.is_empty())
            .map(Path::new)
    })
}

struct ClaudeOAuth {
    has_refresh_token: bool,
    token: String,
    plan: Option<String>,
    access_expires_at: Option<i64>,
    refresh_expires_at: Option<i64>,
}

impl ClaudeOAuth {
    fn fingerprint(&self) -> Option<[u8; 32]> {
        ring::digest::digest(&ring::digest::SHA256, self.token.as_bytes())
            .as_ref()
            .try_into()
            .ok()
    }

    fn can_refresh(&self, now: i64) -> bool {
        self.has_refresh_token && self.refresh_expires_at.is_none_or(|expiry| expiry > now)
    }

    fn unavailable(&self, now: i64) -> (LiveProbeOutcome, i64) {
        let sign_in_required = self.refresh_expires_at.is_some_and(|expiry| expiry <= now);
        (
            LiveProbeOutcome {
                plan_label: self.plan.as_deref().map(format_plan_label),
                waiting_for_cli_refresh: !sign_in_required,
                status_note: Some(if sign_in_required {
                    "Sign-in required — run `claude auth login`".into()
                } else {
                    "Claude Code could not refresh usage. Retry after the next turn.".into()
                }),
                source: Some(QuotaSource::Unavailable),
                ..Default::default()
            },
            LIVE_QUOTA_CACHE_TTL_MS,
        )
    }
}

// The adapter cache can be cleared after turns, by settings, or by a manual
// refresh. Enforce the provider's request budget separately at the profile.
#[derive(Default)]
pub(super) struct UsageCache {
    profiles: Mutex<HashMap<PathBuf, Arc<Mutex<UsageState>>>>,
}

#[derive(Default)]
struct UsageState {
    cached: Option<CachedLiveQuota>,
    fingerprint: Option<[u8; 32]>,
    backoff_ms: i64,
}

impl UsageCache {
    async fn profile(&self, profile: Option<&Path>) -> Arc<Mutex<UsageState>> {
        let dir = profile_home(profile, "CLAUDE_CONFIG_DIR", ".claude").unwrap_or_default();
        let key = profile_key(dir).await;
        self.profiles.lock().await.entry(key).or_default().clone()
    }
}

impl UsageState {
    fn lookup(&self, now: i64, credentials: &ClaudeOAuth) -> Option<(LiveProbeOutcome, i64)> {
        let cached = self.cached.as_ref()?;
        let remaining = cached
            .ttl_ms
            .saturating_sub(now.saturating_sub(cached.fetched_at_ms));
        // Rotation can invalidate account data, but must never bypass a 429.
        (remaining > 0 && (self.backoff_ms > 0 || self.fingerprint == credentials.fingerprint()))
            .then(|| (cached.outcome.clone(), remaining))
    }

    fn record(
        &mut self,
        now: i64,
        credentials: &ClaudeOAuth,
        outcome: LiveProbeOutcome,
        ttl_ms: i64,
    ) -> (LiveProbeOutcome, i64) {
        self.fingerprint = credentials.fingerprint();
        self.cached = Some(CachedLiveQuota {
            fetched_at_ms: now,
            ttl_ms,
            outcome: outcome.clone(),
        });
        (outcome, ttl_ms)
    }

    fn throttle(
        &mut self,
        now: i64,
        credentials: &ClaudeOAuth,
        headers: &reqwest::header::HeaderMap,
    ) -> (LiveProbeOutcome, i64) {
        self.backoff_ms = (self.backoff_ms * 2).clamp(RATE_LIMIT_CACHE_TTL_MS, 60 * 60 * 1000);
        let ttl = headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| retry_after_ms(value, now))
            .unwrap_or_default()
            .max(self.backoff_ms);
        let until = chrono::DateTime::from_timestamp_millis(now.saturating_add(ttl))
            .map(|time| time.format("%H:%M UTC").to_string())
            .unwrap_or_else(|| "the provider allows requests".into());
        // Usage throttling must never mark Claude itself unavailable for turns.
        self.record(
            now,
            credentials,
            LiveProbeOutcome {
                status_note: Some(format!(
                    "Claude usage API rate-limited. Checks paused until {until}."
                )),
                source: Some(QuotaSource::Unavailable),
                ..Default::default()
            },
            ttl,
        )
    }
}

fn retry_after_ms(value: &str, now: i64) -> Option<i64> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return i64::try_from(seconds).ok()?.checked_mul(1000);
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(
        chrono::DateTime::<chrono::Utc>::from(date)
            .timestamp_millis()
            .saturating_sub(now),
    )
}

pub(super) async fn probe_claude_live(
    cache: &UsageCache,
    http: &reqwest::Client,
    endpoint: &str,
    now: i64,
    profile: Option<&Path>,
    env: &[(String, String)],
    resolve_cli: impl FnOnce() -> Option<PathBuf>,
) -> (LiveProbeOutcome, i64) {
    let started = tokio::time::Instant::now();
    let profile_cache = cache.profile(profile).await;
    let mut usage = profile_cache.lock().await;
    let mut resolve_cli = Some(resolve_cli);
    let credentials = read_claude_oauth_credentials(profile).await;
    let has_subscription_credentials = credentials.is_some();
    if let Some(mut credentials) = credentials {
        loop {
            if let Some(hit) = usage.lookup(now, &credentials) {
                return hit;
            }
            let rejected = if credentials
                .access_expires_at
                .is_some_and(|expiry| expiry <= now)
            {
                true
            } else if let Ok(response) = http
                .get(endpoint)
                .bearer_auth(&credentials.token)
                .header("anthropic-beta", "oauth-2025-04-20")
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
            {
                match response.status() {
                    reqwest::StatusCode::TOO_MANY_REQUESTS => {
                        // Both caches expire at the same instant. The adapter cache
                        // uses the original probe time, Retry-After uses receipt time.
                        let elapsed =
                            i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
                        let (outcome, ttl) = usage.throttle(
                            now.saturating_add(elapsed),
                            &credentials,
                            response.headers(),
                        );
                        return (outcome, ttl.saturating_add(elapsed));
                    }
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => true,
                    status if status.is_success() => {
                        if let Ok(json) = response.json::<Value>().await {
                            usage.backoff_ms = 0;
                            return usage.record(
                                now,
                                &credentials,
                                parse_claude_usage_json(&json, credentials.plan.as_deref()),
                                LIVE_QUOTA_CACHE_TTL_MS,
                            );
                        }
                        false
                    }
                    _ => false,
                }
            } else {
                false
            };
            if !rejected {
                break;
            }
            let Some(resolve_cli) = resolve_cli.take() else {
                return credentials.unavailable(now);
            };
            if let Some((_, coordinator)) = coordinator_for(profile).await
                && coordinator.has_active_workers()
            {
                if let Some(updated) = read_claude_oauth_credentials(profile).await
                    && updated.token != credentials.token
                {
                    credentials = updated;
                    continue;
                }
                return (
                    LiveProbeOutcome {
                        plan_label: credentials.plan.as_deref().map(format_plan_label),
                        waiting_for_cli_refresh: true,
                        status_note: Some(
                            "Claude Code is active; usage will update after the current turn."
                                .into(),
                        ),
                        source: Some(QuotaSource::Unavailable),
                        ..Default::default()
                    },
                    30_000,
                );
            }
            match renew(&credentials, now, profile, env, false, resolve_cli).await {
                Ok(Some(updated)) if updated.token != credentials.token => credentials = updated,
                Ok(_) => return credentials.unavailable(now),
                Err(reason) => {
                    let (mut outcome, ttl) = credentials.unavailable(now);
                    outcome.status_note = Some(match reason {
                        ErrorKind::NotFound => "Could not start Claude Code refresh. Check the CLI path and selected profile.".into(),
                        _ => format!("Could not start Claude Code refresh ({reason}). Check the selected CLI and profile."),
                    });
                    return (outcome, ttl);
                }
            }
        }
    }

    if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty()) {
        return (
            LiveProbeOutcome {
                plan_label: Some("Anthropic API Key".into()),
                status_note: Some("Pay-per-token API key (no 5h/7d cap)".into()),
                source: Some(QuotaSource::Unavailable),
                ..Default::default()
            },
            LIVE_QUOTA_CACHE_TTL_MS,
        );
    }

    let note = if has_subscription_credentials
        || std::env::var_os("CLAUDE_CODE_OAUTH_TOKEN").is_some_and(|value| !value.is_empty())
    {
        "Could not load Claude Code subscription usage for this profile"
    } else if find_cli_binary("claude").is_some() {
        "Run `claude auth login` to load subscription quota"
    } else {
        "Claude Code CLI not installed"
    };
    (
        LiveProbeOutcome {
            status_note: Some(note.into()),
            source: Some(QuotaSource::Unavailable),
            ..Default::default()
        },
        LIVE_QUOTA_CACHE_TTL_MS,
    )
}

fn parse_claude_usage_json(json: &Value, sub_type: Option<&str>) -> LiveProbeOutcome {
    let mut out = LiveProbeOutcome {
        plan_label: sub_type.map(format_plan_label),
        source: Some(QuotaSource::LiveProbe),
        status_note: Some("Live · Anthropic Usage API".into()),
        ..Default::default()
    };

    let defs = [
        ("five_hour", "5h", "5-hour", Some(300i64)),
        ("seven_day", "7d", "Weekly · All models", Some(10080)),
        (
            "seven_day_sonnet",
            "7d_sonnet",
            "Weekly · Sonnet",
            Some(10080),
        ),
        ("seven_day_opus", "7d_opus", "Weekly · Opus", Some(10080)),
    ];

    for (key, id, label, mins) in defs {
        let Some(w) = json.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        let Some(util) = w.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        let rem = (100.0 - util as f32).clamp(0.0, 100.0);
        let resets_at = w
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis());

        if id == "5h" {
            out.window_5h_remaining_pct = Some(rem);
            out.window_5h_resets_at = resets_at;
        } else if id == "7d" {
            out.weekly_remaining_pct = Some(rem);
            out.weekly_resets_at = resets_at;
        }

        out.windows.push(QuotaWindow {
            id: id.into(),
            label: label.into(),
            remaining_pct: rem,
            resets_at,
            window_mins: mins,
        });
    }

    if let Some(extra) = json.get("extra_usage").filter(|v| v.is_object())
        && extra.get("is_enabled").and_then(Value::as_bool) == Some(true)
    {
        let used = extra.get("used_credits").and_then(Value::as_f64);
        let limit = extra.get("monthly_limit").and_then(Value::as_f64);
        if let (Some(u), Some(l)) = (used, limit) {
            out.credits_label = Some(format!("Extra usage: {u:.0}/{l:.0}"));
        } else {
            out.credits_label = Some("Extra usage enabled".into());
        }
    }

    if out.windows.is_empty() {
        out.source = Some(QuotaSource::Unavailable);
        out.status_note = Some("Claude usage windows unavailable".into());
    }
    out
}

async fn read_claude_oauth_credentials(profile: Option<&Path>) -> Option<ClaudeOAuth> {
    let claude_dir = profile_home(profile, "CLAUDE_CONFIG_DIR", ".claude");

    if let Some(dir) = claude_dir {
        let cred_path = dir.join(".credentials.json");
        if let Ok(raw) = tokio::fs::read_to_string(&cred_path).await
            && let Some(parsed) = extract_claude_oauth_from_json(&raw)
        {
            return Some(parsed);
        }
    }

    #[cfg(target_os = "macos")]
    if profile.is_none() {
        let mut cmd = cli_process(&find_cli_binary("/usr/bin/security")?);
        prepare_isolated_command(&mut cmd);
        let child = cmd
            .args([
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let _guard = ProcessTreeGuard::attach(&child);
        let out = tokio::time::timeout(Duration::from_secs(2), child.wait_with_output())
            .await
            .ok()?
            .ok()?;
        if out.status.success() {
            return extract_claude_oauth_from_json(&String::from_utf8_lossy(&out.stdout));
        }
    }

    None
}

fn extract_claude_oauth_from_json(raw: &str) -> Option<ClaudeOAuth> {
    let json: Value = serde_json::from_str(raw.trim()).ok()?;
    let oauth = json.get("claudeAiOauth").unwrap_or(&json);
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if token.is_empty() {
        return None;
    }
    let sub = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("rateLimitTier"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(ClaudeOAuth {
        has_refresh_token: oauth
            .get("refreshToken")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty()),
        token,
        plan: sub,
        access_expires_at: oauth.get("expiresAt").and_then(Value::as_i64),
        refresh_expires_at: oauth.get("refreshTokenExpiresAt").and_then(Value::as_i64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Stop or a startup deadline drops the waiting turn. The CLI must still
    // finish writing the rotated credentials it has already received.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_caller_does_not_interrupt_native_rotation() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profile");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1,"refreshToken":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("replacement"),
            r#"{"claudeAiOauth":{"accessToken":"renewed","expiresAt":4102444800000,"refreshToken":"rotated"}}"#,
        )
        .unwrap();
        let cli = root.path().join("claude");
        std::fs::write(
            &cli,
            "#!/bin/sh\ncd \"$CLAUDE_CONFIG_DIR\"\necho called >> calls\nsleep 1\nmv replacement .credentials.json\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(dir.clone()),
            ..Default::default()
        };

        let cancelled = tokio::time::timeout(
            Duration::from_millis(200),
            prepare_turn_with(&adapter, || Some(cli.clone())),
        )
        .await;
        assert!(cancelled.is_err(), "the caller should stop waiting first");

        // A second turn during the rotation joins it instead of starting another.
        let joined = prepare_turn_with(&adapter, || panic!("refresh already running")).await;
        let renewed = read_claude_oauth_credentials(Some(&dir)).await.unwrap();
        assert_eq!(renewed.token, "renewed");
        assert_eq!(joined, renewed.fingerprint());
        assert_eq!(
            std::fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn missing_refresh_cli_reports_a_safe_error_and_preserves_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Some(dir.path());
        std::fs::write(
            dir.path().join(".credentials.json"),
            r#"{"accessToken":"private-fixture","refreshToken":"refresh-fixture","expiresAt":1}"#,
        )
        .unwrap();
        let cli = || Some(dir.path().join("removed-claude"));
        let (outcome, _) = probe_claude_live(
            &UsageCache::default(),
            &reqwest::Client::new(),
            "http://127.0.0.1:1",
            10_000,
            profile,
            &[],
            cli,
        )
        .await;
        let note = outcome.status_note.unwrap();
        assert!(
            note.contains("Could not start Claude Code refresh"),
            "{note}"
        );
        assert!(!note.contains("fixture"));
        let adapter = AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(dir.path().to_owned()),
            ..Default::default()
        };
        assert_eq!(
            prepare_turn_with(&adapter, cli).await,
            read_claude_oauth_credentials(profile)
                .await
                .unwrap()
                .fingerprint()
        );
    }

    #[test]
    fn usage_retry_after_accepts_http_dates_and_ignores_invalid_delays() {
        assert_eq!(
            retry_after_ms("Thu, 01 Jan 1970 00:20:00 GMT", 15_000),
            Some(1_185_000)
        );
        assert_eq!(retry_after_ms("invalid", 0), None);
        assert_eq!(retry_after_ms("18446744073709551615", 0), None);
    }

    #[tokio::test]
    async fn usage_coalesces_requests_and_respects_backoff_across_token_rotation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        std::fs::write(&file, r#"{"accessToken":"fixture"}"#).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            for status in [
                "200 OK",
                "429 Too Many Requests\r\nRetry-After: 900",
                "429 Too Many Requests",
                "200 OK",
                "429 Too Many Requests",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 32\r\nConnection: close\r\n\r\n{{\"five_hour\":{{\"utilization\":20}}}}").as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let cache = UsageCache::default();
        let probe = |now| {
            probe_claude_live(&cache, &http, &endpoint, now, Some(dir.path()), &[], || {
                panic!("a usage limit is not an auth failure")
            })
        };
        let (first, second) = tokio::join!(probe(0), probe(0));
        for (outcome, _) in [first, second, probe(45_001).await] {
            assert_eq!(outcome.source, Some(QuotaSource::LiveProbe));
        }
        let (limited, ttl) = probe(300_000).await;
        assert!(ttl >= 900_000);
        let first_retry = 300_000 + ttl;
        assert_eq!(limited.rate_limited_until, None);
        assert!(limited.status_note.unwrap().contains("00:20 UTC"));
        std::fs::write(&file, r#"{"accessToken":"rotated"}"#).unwrap();
        assert_eq!(probe(first_retry - 1).await.1, 1);
        let second_delay = probe(first_retry).await.1;
        assert!(second_delay >= 1_200_000);
        let second_retry = first_retry + second_delay;
        assert_eq!(
            probe(second_retry).await.0.source,
            Some(QuotaSource::LiveProbe)
        );
        assert!(probe(second_retry + LIVE_QUOTA_CACHE_TTL_MS).await.1 >= RATE_LIMIT_CACHE_TTL_MS);
        fixture.await.unwrap();
    }

    #[tokio::test]
    async fn manual_and_post_turn_refreshes_share_limits_only_within_a_profile() {
        let tracker = QuotaTracker::new();
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".credentials.json"),
            r#"{"accessToken":"fixture","expiresAt":1}"#,
        )
        .unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let profile = tracker.claude_usage.profile(Some(dir.path())).await;
        let credentials = read_claude_oauth_credentials(Some(dir.path()))
            .await
            .unwrap();
        profile
            .lock()
            .await
            .throttle(now, &credentials, &Default::default());
        for id in ["primary", "another-adapter"] {
            tracker
                .configure_launch_profile(
                    id,
                    &AdapterConfig {
                        quota_provider: "claude_local".into(),
                        profile_dir: Some(dir.path().join(".")),
                        ..Default::default()
                    },
                )
                .await;
            let calibrated = (id == "another-adapter").then_some(67.0);
            tracker
                .configure_adapter(id, None, true, None, calibrated)
                .await;
            for lookup in [QuotaLookup::Refresh, QuotaLookup::Live] {
                tracker.invalidate_if_stale(id, 0).await;
                let snap = tracker.snapshot_inner(id, "claude_local", lookup).await;
                assert_eq!(snap.weekly_remaining_pct, calibrated);
                assert!(snap.status_note.unwrap().contains("Checks paused"));
                assert_eq!(snap.rate_limited_until, None);
            }
        }
        assert!(
            tracker
                .claude_usage
                .profile(Some(other.path()))
                .await
                .lock()
                .await
                .cached
                .is_none()
        );
    }

    #[tokio::test]
    async fn parallel_turns_and_usage_share_native_rotation_for_the_selected_profile() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("selected profile");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1,"refreshToken":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("replacement"), r#"{"claudeAiOauth":{"accessToken":"renewed","expiresAt":4102444800000,"refreshToken":"rotated"}}"#).unwrap();
        let cli = root.path().join(if cfg!(windows) {
            "claude.cmd"
        } else {
            "claude"
        });
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(
                &cli,
                r#"#!/bin/sh
set -eu
test "$*" = "--setting-sources  --restricted --strict-mcp-config --disable-slash-commands --tools  --no-session-persistence --print --input-format stream-json --output-format stream-json --verbose"
test "$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = 1
if read -r prompt; then exit 1; fi
test "$HTTPS_PROXY" = socks5h://127.0.0.1:9081
cd "$CLAUDE_CONFIG_DIR"
echo called >> calls
mv replacement .credentials.json
"#,
            )
            .unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(
            &cli,
            r#"@echo off
if not "%~1"=="--setting-sources" exit /b 1
if not "%~3 %~4 %~5"=="--restricted --strict-mcp-config --disable-slash-commands" exit /b 1
if not "%~8 %~9"=="--no-session-persistence --print" exit /b 1
if not "%CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC%"=="1" exit /b 1
if not "%HTTPS_PROXY%"=="socks5h://127.0.0.1:9081" exit /b 1
cd /d "%CLAUDE_CONFIG_DIR%"
echo called>>calls
move /Y replacement .credentials.json
"#,
        )
        .unwrap();
        let adapter = AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(dir.clone()),
            outbound_proxy: Some("socks5h://127.0.0.1:9081".into()),
            ..Default::default()
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(
                String::from_utf8(request)
                    .unwrap()
                    .contains("authorization: Bearer renewed")
            );
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\n{\"five_hour\":{\"utilization\":20}}")
                .await
                .unwrap();
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let env = crate::profile::adapter_network_and_identity_env(&adapter);
        let resolve = || Some(cli.clone());
        let cache = UsageCache::default();
        let ((usage, _), a, b) = tokio::join!(
            probe_claude_live(&cache, &http, &endpoint, 20_000, Some(&dir), &env, resolve),
            prepare_turn_with(&adapter, resolve),
            prepare_turn_with(&adapter, resolve),
        );
        assert_eq!(usage.source, Some(QuotaSource::LiveProbe));
        fixture.await.unwrap();
        assert!(a.is_some());
        assert_eq!(a, b);
        assert_eq!(
            a,
            prepare_turn_with(&adapter, || panic!("fresh profile")).await
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn expired_claude_access_token_uses_the_refresh_expiry_for_sign_in_status() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        let http = reqwest::Client::new();
        for (refresh, expected) in [
            (
                Some(30_000),
                "Could not start Claude Code refresh. Check the CLI path and selected profile.",
            ),
            (
                None,
                "Could not start Claude Code refresh. Check the CLI path and selected profile.",
            ),
            (Some(10_000), "Sign-in required — run `claude auth login`"),
        ] {
            std::fs::write(
                &file,
                serde_json::json!({
                    "claudeAiOauth": {
                        "accessToken": "fixture-only",
                        "refreshToken": "fixture-refresh",
                        "expiresAt": 10_000,
                        "refreshTokenExpiresAt": refresh,
                    },
                })
                .to_string(),
            )
            .unwrap();
            let mut attempted = false;
            let (outcome, _) = probe_claude_live(
                &UsageCache::default(),
                &http,
                "http://127.0.0.1:1",
                20_000,
                Some(dir.path()),
                &[],
                || {
                    attempted = true;
                    None
                },
            )
            .await;
            assert_eq!(attempted, refresh != Some(10_000));
            assert_eq!(outcome.status_note.as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn retried_claude_usage_reads_the_token_rotated_by_the_cli() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        std::fs::write(&file, r#"{"accessToken":"old-fixture"}"#).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            for (token, response) in [
                (
                    "old-fixture",
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
                (
                    "new-fixture",
                    "HTTP/1.1 200 OK\r\nContent-Length: 32\r\nConnection: close\r\n\r\n{\"five_hour\":{\"utilization\":20}}",
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                assert!(
                    String::from_utf8(request)
                        .unwrap()
                        .contains(&format!("authorization: Bearer {token}"))
                );
                if token == "old-fixture" {
                    std::fs::write(
                        &file,
                        r#"{"accessToken":"new-fixture","refreshToken":"updated"}"#,
                    )
                    .unwrap();
                }
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let (outcome, _) = probe_claude_live(
            &UsageCache::default(),
            &http,
            &endpoint,
            20_000,
            Some(dir.path()),
            &[],
            || panic!("already rotated"),
        )
        .await;
        assert!(matches!(outcome.source, Some(QuotaSource::LiveProbe)));
        fixture.await.unwrap();
    }

    #[test]
    fn unknown_claude_usage_does_not_imply_sign_out_or_exhaustion() {
        for payload in [json!({}), json!({"five_hour":{"percentage":0}})] {
            let outcome = parse_claude_usage_json(&payload, None);
            assert_eq!(outcome.source, Some(QuotaSource::Unavailable));
            assert!(outcome.window_5h_remaining_pct.is_none());
            assert!(outcome.weekly_remaining_pct.is_none());
            assert!(outcome.rate_limited_until.is_none());
        }
    }

    #[test]
    fn parses_claude_oauth_usage_windows() {
        let payload = json!({
            "five_hour": { "utilization": 22.0, "resets_at": "2026-11-26T04:00:00Z" },
            "seven_day": { "utilization": 65.5, "resets_at": "2026-11-30T00:00:00Z" },
            "seven_day_sonnet": { "utilization": 10.0, "resets_at": "2026-11-30T00:00:00Z" }
        });
        let parsed = parse_claude_usage_json(&payload, Some("max_5x"));
        assert_eq!(parsed.plan_label.as_deref(), Some("Max 5x"));
        assert_eq!(parsed.window_5h_remaining_pct, Some(78.0));
        assert_eq!(parsed.weekly_remaining_pct, Some(34.5));
        assert_eq!(parsed.windows.len(), 3);
        assert!(parsed.window_5h_resets_at.is_some());
    }

    #[tokio::test]
    async fn active_claude_worker_lease_blocks_out_of_band_quota_and_turn_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        std::fs::write(
            &file,
            r#"{"claudeAiOauth":{"accessToken":"expiring","expiresAt":1,"refreshToken":"single-use"}}"#,
        )
        .unwrap();
        let adapter = AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(dir.path().to_owned()),
            ..Default::default()
        };
        let lease = acquire_claude_worker_lease(&adapter)
            .await
            .expect("claude_local profile acquires a worker lease");

        // Neither quota probing nor a concurrent turn preflight may spawn `claude`
        // while a worker lease is active on this profile.
        let (outcome, _) = probe_claude_live(
            &UsageCache::default(),
            &reqwest::Client::new(),
            "http://127.0.0.1:1",
            20_000,
            Some(dir.path()),
            &[],
            || panic!("quota probe must not spawn refresh while worker is active"),
        )
        .await;
        assert!(outcome.waiting_for_cli_refresh);
        assert!(
            outcome
                .status_note
                .unwrap()
                .contains("Claude Code is active")
        );

        let fp = prepare_turn_with(&adapter, || {
            panic!("turn preflight must not spawn refresh while another worker is active")
        })
        .await;
        assert_eq!(
            fp,
            read_claude_oauth_credentials(Some(dir.path()))
                .await
                .unwrap()
                .fingerprint()
        );

        drop(lease);
        let (_, coordinator) = coordinator_for(Some(dir.path())).await.unwrap();
        assert!(!coordinator.has_active_workers());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_refresh_cooldown_avoids_repeated_cli_spawns_until_credentials_change() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profile");
        std::fs::create_dir(&dir).unwrap();
        let cred = dir.join(".credentials.json");
        std::fs::write(
            &cred,
            r#"{"claudeAiOauth":{"accessToken":"revoked-token","expiresAt":1,"refreshToken":"revoked"}}"#,
        )
        .unwrap();
        let cli = root.path().join("claude");
        std::fs::write(
            &cli,
            "#!/bin/sh\ncd \"$CLAUDE_CONFIG_DIR\"\necho called >> calls\necho 'OAuth refresh failed: 400' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(dir.clone()),
            ..Default::default()
        };

        let _ = prepare_turn_with(&adapter, || Some(cli.clone())).await;
        // Second call within cooldown with the same unchanged token must skip spawning.
        let _ =
            prepare_turn_with(&adapter, || panic!("cooldown should suppress repeat spawn")).await;
        assert_eq!(
            std::fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Once the user signs in again and writes a different token, cooldown no longer applies.
        std::fs::write(
            &cred,
            r#"{"claudeAiOauth":{"accessToken":"fresh-login-token","expiresAt":1,"refreshToken":"fresh-refresh"}}"#,
        )
        .unwrap();
        let _ = prepare_turn_with(&adapter, || Some(cli.clone())).await;
        assert_eq!(
            std::fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[test]
    fn redact_refresh_diagnostic_strips_tokens() {
        let out = redact_refresh_diagnostic(
            "Error Bearer sk-ant-oat01-secret123456789012345678901234567890 failed 400",
        );
        assert!(!out.contains("sk-ant-"));
        assert!(out.contains("400"));
        assert!(out.contains("[redacted]"));
    }

    #[test]
    fn redact_refresh_diagnostic_shortens_multibyte_output() {
        let raw = format!("{}a✗ sign-in failed", "x ".repeat(199));
        let out = redact_refresh_diagnostic(&raw);
        assert!(out.len() <= 400 + '…'.len_utf8());
        assert!(out.ends_with("a…"), "{out}");
    }

    #[tokio::test(start_paused = true)]
    async fn passive_refresh_stops_waiting_for_another_process() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"expiring","expiresAt":1,"refreshToken":"single-use"}}"#,
        )
        .unwrap();
        let profile = Some(dir.path());
        let previous = read_claude_oauth_credentials(profile).await.unwrap();
        // A separate descriptor holds the lock the way another process would.
        let held = std::fs::File::create(dir.path().join(".mh-oauth-refresh.lock")).unwrap();
        held.lock().unwrap();

        let (_, coordinator) = coordinator_for(profile).await.unwrap();
        let started = tokio::time::Instant::now();
        let refresh = renew(&previous, 20_000, profile, &[], false, || {
            panic!("another process owns this refresh")
        });
        tokio::pin!(refresh);
        tokio::select! {
            _ = &mut refresh => panic!("the refresh should still be waiting"),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        // Turns in this process can still reach the coordinator.
        tokio::time::timeout(Duration::from_secs(1), async {
            tokio::select! {
                _ = &mut refresh => panic!("the refresh should still be waiting"),
                _ = coordinator.refresh.lock() => {}
            }
        })
        .await
        .unwrap();
        assert_eq!(refresh.await.unwrap().unwrap().token, previous.token);
        assert!(started.elapsed() <= PASSIVE_REFRESH_WAIT + Duration::from_secs(1));
    }
}
