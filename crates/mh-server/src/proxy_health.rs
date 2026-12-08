use std::{io::Write, path::PathBuf, sync::OnceLock, time::Duration};

use axum::Json;
use axum::http::StatusCode;
use mh_core::outbound_proxy::{self, OutboundProxyStatus};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::{Instant, MissedTickBehavior};

static DESKTOP_CHILD: OnceLock<bool> = OnceLock::new();
static SETTINGS_PATH: OnceLock<PathBuf> = OnceLock::new();
static LAST_CHECK: Mutex<Option<Instant>> = Mutex::const_new(None);
static LAST_GEOIP_CHECK: Mutex<Option<Instant>> = Mutex::const_new(None);
static ADAPTER_PROXIES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static LAST_ADAPTER_GEOIP: Mutex<Option<Instant>> = Mutex::const_new(None);
const CHECK_INTERVAL: Duration = Duration::from_secs(60);
const GEOIP_REFRESH_INTERVAL: Duration = Duration::from_secs(1800);

#[derive(Deserialize, Serialize)]
struct NetworkSettings {
    proxy: Option<String>,
}

pub fn initialize(
    cli_proxy: Option<&str>,
    settings_path: Option<PathBuf>,
) -> Result<(), &'static str> {
    outbound_proxy::validate_prompt_time_zone_policy()?;
    let saved = settings_path.as_ref().and_then(|path| {
        let data = std::fs::read(path).ok()?;
        let settings: NetworkSettings = serde_json::from_slice(&data).ok()?;
        outbound_proxy::proxy_url(settings.proxy.as_deref()?)
    });
    let config = outbound_proxy::resolve(cli_proxy.or(saved.as_deref()))?;
    if let Some(path) = settings_path {
        let _ = SETTINGS_PATH.set(path);
    }
    outbound_proxy::activate(config, None, saved.is_some());
    Ok(())
}

pub fn register_adapter_proxies(config: &mh_core::AppConfig) {
    let global = outbound_proxy::endpoint();
    let mut proxies = Vec::new();
    for adapter in config.adapters.values() {
        if adapter.timezone.is_none()
            && let Some(url) = adapter
                .outbound_proxy
                .as_deref()
                .and_then(outbound_proxy::proxy_url)
            && global.as_deref() != Some(url.as_str())
            && !proxies.contains(&url)
        {
            proxies.push(url);
        }
    }
    *ADAPTER_PROXIES.lock().unwrap_or_else(|e| e.into_inner()) = proxies;
}

pub async fn check_at_startup(desktop_child: bool) {
    let _ = DESKTOP_CHILD.set(desktop_child);
    if outbound_proxy::endpoint().is_some() {
        let _ = check().await;
    } else {
        announce_route();
    }
}

pub async fn run_periodically() {
    refresh_adapter_proxy_time_zones(true).await;
    let mut timer = tokio::time::interval_at(Instant::now() + CHECK_INTERVAL, CHECK_INTERVAL);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let _ = check().await;
        refresh_adapter_proxy_time_zones(false).await;
    }
}

pub async fn status() -> Json<OutboundProxyStatus> {
    Json(outbound_proxy::status())
}

pub async fn check() -> Json<OutboundProxyStatus> {
    let mut last = LAST_CHECK.lock().await;
    if let Some(proxy) = outbound_proxy::endpoint()
        && last.is_none_or(|checked| checked.elapsed() >= Duration::from_secs(2))
    {
        let online = proxy_reaches_internet(&proxy).await;
        *last = Some(Instant::now());
        let changed = outbound_proxy::record_health(online);
        if changed {
            crate::diagnostics::record(crate::diagnostics::EventCode::ProxyStatusChanged);
            announce_route();
        }
        if online {
            refresh_global_proxy_time_zone(&proxy, changed).await;
        }
    }
    status().await
}

#[derive(Deserialize)]
pub struct UpdateProxy {
    proxy: Option<String>,
    #[serde(default)]
    allow_unreachable: bool,
}

#[derive(Serialize)]
pub struct ProxyUpdateResult {
    saved: bool,
    status: OutboundProxyStatus,
}

pub async fn update(
    Json(request): Json<UpdateProxy>,
) -> crate::routes::ApiResult<ProxyUpdateResult> {
    let path = SETTINGS_PATH.get().ok_or_else(|| {
        crate::routes::err_resp(
            StatusCode::METHOD_NOT_ALLOWED,
            "Set the standalone server proxy with --proxy.",
        )
    })?;
    let proxy = request
        .proxy
        .as_deref()
        .map(|url| {
            outbound_proxy::proxy_url(url).ok_or_else(|| {
                crate::routes::err_resp(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Enter a valid HTTP, HTTPS, or SOCKS5 proxy URL without a path.",
                )
            })
        })
        .transpose()?;
    let candidate = outbound_proxy::resolve(proxy.as_deref())
        .map_err(|message| crate::routes::err_resp(StatusCode::UNPROCESSABLE_ENTITY, message))?;
    let mut last = LAST_CHECK.lock().await;
    let reachable = match candidate.endpoint() {
        Some(url) => Some(proxy_reaches_internet(url).await),
        None => None,
    };
    if proxy.is_some() && reachable == Some(false) && !request.allow_unreachable {
        return Ok(Json(ProxyUpdateResult {
            saved: false,
            status: outbound_proxy::status(),
        }));
    }
    let desktop_override = proxy.is_some();
    save_settings(path, NetworkSettings { proxy }).map_err(|_| {
        crate::routes::err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save the desktop proxy settings.",
        )
    })?;
    let endpoint = candidate.endpoint().map(str::to_owned);
    outbound_proxy::activate(candidate, reachable, desktop_override);
    *last = reachable.map(|_| Instant::now());
    drop(last);
    if reachable == Some(true)
        && timezone_probe_enabled()
        && let Some(endpoint) = endpoint
        && let Some(tz) = detect_proxy_time_zone(&endpoint).await
    {
        outbound_proxy::record_time_zone(&endpoint, Some(tz));
        *LAST_GEOIP_CHECK.lock().await = Some(Instant::now());
    }
    crate::diagnostics::record(crate::diagnostics::EventCode::ProxyStatusChanged);
    announce_route();
    Ok(Json(ProxyUpdateResult {
        saved: true,
        status: outbound_proxy::status(),
    }))
}

fn save_settings(path: &std::path::Path, settings: NetworkSettings) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(staged.as_file_mut(), &settings)?;
    staged.persist(path)?;
    Ok(())
}

fn announce_route() {
    if DESKTOP_CHILD.get() != Some(&true) {
        return;
    }
    let state = outbound_proxy::status();
    let route = if state.proxy_not_used {
        "direct"
    } else if state.host.is_some() {
        "enabled"
    } else {
        "automatic"
    };
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "MH_PROXY {route}").and_then(|()| stdout.flush());
}

pub async fn proxy_reaches_internet(proxy: &str) -> bool {
    let Ok(proxy) = reqwest::Proxy::all(proxy) else {
        return false;
    };
    let Ok(client) = reqwest::Client::builder()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
    else {
        return false;
    };
    client
        .get("https://www.gstatic.com/generate_204")
        .send()
        .await
        .is_ok_and(|response| response.status() == reqwest::StatusCode::NO_CONTENT)
}

fn timezone_probe_enabled() -> bool {
    std::env::var_os("MH_PROXY_TIMEZONE_PROBE").as_deref() != Some(std::ffi::OsStr::new("0"))
}

fn parse_geoip_time_zone(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let candidate = json
        .get("timezone")
        .and_then(|value| {
            value
                .as_str()
                .or_else(|| value.get("id").and_then(serde_json::Value::as_str))
        })?
        .trim();
    outbound_proxy::is_valid_time_zone(candidate).then(|| candidate.to_string())
}

pub async fn detect_proxy_time_zone(proxy: &str) -> Option<String> {
    if !timezone_probe_enabled() {
        return None;
    }
    let proxy = reqwest::Proxy::all(proxy).ok()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    for url in [
        "https://ipinfo.io/json",
        "https://api.ip.sb/geoip",
        "https://ipwho.is/",
    ] {
        let Ok(resp) = client.get(url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(body) = resp.text().await else {
            continue;
        };
        if let Some(tz) = parse_geoip_time_zone(&body) {
            return Some(tz);
        }
    }
    None
}

async fn refresh_global_proxy_time_zone(proxy: &str, force: bool) {
    if !timezone_probe_enabled() {
        return;
    }
    let mut last = LAST_GEOIP_CHECK.lock().await;
    let needs_refresh = force
        || outbound_proxy::detected_time_zone_for(None).is_none()
        || last.is_none_or(|checked| checked.elapsed() >= GEOIP_REFRESH_INTERVAL);
    if needs_refresh {
        let tz = detect_proxy_time_zone(proxy).await;
        *last = Some(Instant::now());
        if let Some(tz) = tz {
            outbound_proxy::record_time_zone(proxy, Some(tz));
        }
    }
}

async fn refresh_adapter_proxy_time_zones(force: bool) {
    if !timezone_probe_enabled() {
        return;
    }
    let proxies = ADAPTER_PROXIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if proxies.is_empty() {
        return;
    }
    let mut last = LAST_ADAPTER_GEOIP.lock().await;
    if !force && last.is_some_and(|checked| checked.elapsed() < GEOIP_REFRESH_INTERVAL) {
        return;
    }
    for proxy in proxies {
        if let Some(tz) = detect_proxy_time_zone(&proxy).await {
            outbound_proxy::record_time_zone(&proxy, Some(tz));
        }
    }
    *last = Some(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::parse_geoip_time_zone;

    #[test]
    fn geoip_parser_handles_common_provider_formats_and_rejects_garbage() {
        assert_eq!(
            parse_geoip_time_zone(r#"{"ip":"1.2.3.4","timezone":"Asia/Tokyo"}"#).as_deref(),
            Some("Asia/Tokyo")
        );
        assert_eq!(
            parse_geoip_time_zone(r#"{"success":true,"timezone":{"id":"America/New_York"}}"#)
                .as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            parse_geoip_time_zone(r#"{"timezone":"Bad Zone With Spaces"}"#),
            None
        );
        assert_eq!(parse_geoip_time_zone("not-json"), None);
    }
}
