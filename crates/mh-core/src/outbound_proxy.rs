use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use url::Url;

static PROXY: Mutex<Option<OutboundProxy>> = Mutex::new(None);
static PROXY_TIME_ZONES: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();

fn time_zones() -> &'static Mutex<HashMap<String, Option<String>>> {
    PROXY_TIME_ZONES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptTimeZonePolicy {
    Auto,
    Omit,
    Fixed(String),
}

pub fn is_valid_time_zone(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphabetic()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_+-".contains(&byte))
        && value.split('/').all(|part| !part.is_empty())
}

pub fn parse_prompt_time_zone_policy(
    raw: Option<&str>,
) -> Result<PromptTimeZonePolicy, &'static str> {
    let Some(trimmed) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(PromptTimeZonePolicy::Auto);
    };
    if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("proxy") {
        return Ok(PromptTimeZonePolicy::Auto);
    }
    if trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("disabled")
    {
        return Ok(PromptTimeZonePolicy::Omit);
    }
    if is_valid_time_zone(trimmed) {
        return Ok(PromptTimeZonePolicy::Fixed(trimmed.to_string()));
    }
    Err(
        "MH_PROMPT_TIME_ZONE must be 'auto', 'none', or a valid IANA timezone such as 'UTC' or 'America/New_York'.",
    )
}

pub fn validate_prompt_time_zone_policy() -> Result<PromptTimeZonePolicy, &'static str> {
    let raw = std::env::var("MH_PROMPT_TIME_ZONE").ok();
    parse_prompt_time_zone_policy(raw.as_deref())
}

pub fn prompt_time_zone_policy() -> PromptTimeZonePolicy {
    validate_prompt_time_zone_policy().unwrap_or(PromptTimeZonePolicy::Omit)
}

pub struct OutboundProxy {
    variables: Vec<(String, String)>,
    endpoint: Option<String>,
    host: Option<String>,
    force_direct: bool,
    fail_closed: bool,
    detected_time_zone: Option<String>,
    health: Health,
    desktop_override: bool,
}

#[derive(Default)]
struct Health {
    checked_at: Option<u64>,
    reachable: bool,
    generation: u64,
}

#[derive(Serialize)]
pub struct OutboundProxyStatus {
    pub host: Option<String>,
    pub checked_at: Option<u64>,
    pub proxy_not_used: bool,
    pub fail_closed: bool,
    pub proxy_unreachable: bool,
    pub detected_time_zone: Option<String>,
    pub desktop_override: bool,
    pub generation: u64,
}

pub fn endpoint() -> Option<String> {
    PROXY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .endpoint
        .clone()
}

pub fn status() -> OutboundProxyStatus {
    let proxy = PROXY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(proxy) = proxy.as_ref() {
        let detected_time_zone = (!proxy.is_direct())
            .then(|| {
                proxy.detected_time_zone.clone().or_else(|| {
                    proxy.endpoint.as_deref().and_then(|endpoint| {
                        time_zones()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(endpoint)
                            .cloned()
                            .flatten()
                    })
                })
            })
            .flatten();
        return OutboundProxyStatus {
            host: proxy.host.clone(),
            checked_at: proxy.health.checked_at,
            proxy_not_used: proxy.is_direct(),
            fail_closed: proxy.fail_closed && proxy.endpoint.is_some(),
            proxy_unreachable: proxy.endpoint.is_some()
                && proxy.health.checked_at.is_some()
                && !proxy.health.reachable,
            detected_time_zone,
            desktop_override: proxy.desktop_override,
            generation: proxy.health.generation,
        };
    }
    OutboundProxyStatus {
        host: None,
        checked_at: None,
        proxy_not_used: false,
        fail_closed: false,
        proxy_unreachable: false,
        detected_time_zone: None,
        desktop_override: false,
        generation: 0,
    }
}

pub fn activate(mut next: OutboundProxy, reachable: Option<bool>, desktop_override: bool) {
    let mut current = PROXY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reachable) = reachable {
        next.record_health(reachable);
    }
    if next.detected_time_zone.is_none()
        && let Some(endpoint) = next.endpoint.as_deref()
    {
        next.detected_time_zone = time_zones()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(endpoint)
            .cloned()
            .flatten();
    }
    next.health.generation = current
        .as_ref()
        .map_or(1, |proxy| proxy.health.generation + 1);
    next.desktop_override = desktop_override;
    *current = Some(next);
}

pub fn record_health(reachable: bool) -> bool {
    let mut proxy = PROXY.lock().unwrap_or_else(|e| e.into_inner());
    proxy
        .as_mut()
        .is_some_and(|proxy| proxy.record_health(reachable))
}

/// Records an egress timezone probed through `proxy`, bumping the active proxy
/// generation if the active global proxy's resolved timezone changed.
pub fn record_time_zone(proxy: &str, time_zone: Option<String>) -> bool {
    let Some(normalized) = proxy_url(proxy) else {
        return false;
    };
    let valid = time_zone.filter(|tz| is_valid_time_zone(tz));
    let changed_map = {
        let mut map = time_zones().lock().unwrap_or_else(|e| e.into_inner());
        let changed = map.get(&normalized) != Some(&valid);
        map.insert(normalized.clone(), valid.clone());
        changed
    };
    let mut active = PROXY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(current) = active.as_mut()
        && current.endpoint.as_deref() == Some(normalized.as_str())
        && current.detected_time_zone != valid
    {
        current.detected_time_zone = valid;
        current.health.generation += 1;
        return true;
    }
    changed_map
}

pub fn detected_time_zone_for(explicit_proxy: Option<&str>) -> Option<String> {
    if let Some(url) = explicit_proxy {
        let normalized = proxy_url(url)?;
        return time_zones()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&normalized)
            .cloned()
            .flatten();
    }
    let active = PROXY.lock().unwrap_or_else(|e| e.into_inner());
    let current = active.as_ref()?;
    if current.is_direct() {
        return None;
    }
    let endpoint = current.endpoint.as_deref()?;
    current.detected_time_zone.clone().or_else(|| {
        time_zones()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(endpoint)
            .cloned()
            .flatten()
    })
}

pub fn has_explicit_proxy(adapter_proxy: Option<&str>) -> bool {
    if adapter_proxy.and_then(proxy_url).is_some() {
        return true;
    }
    PROXY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|proxy| proxy.endpoint.is_some() && !proxy.is_direct())
}

pub fn resolve_prompt_time_zone(
    adapter_tz: Option<&str>,
    adapter_proxy: Option<&str>,
    browser_tz: Option<&str>,
    policy: &PromptTimeZonePolicy,
) -> Option<String> {
    if let Some(tz) = adapter_tz.filter(|value| is_valid_time_zone(value)) {
        return Some(tz.to_string());
    }
    match policy {
        PromptTimeZonePolicy::Omit => None,
        PromptTimeZonePolicy::Fixed(tz) => Some(tz.clone()),
        PromptTimeZonePolicy::Auto => {
            if has_explicit_proxy(adapter_proxy) {
                detected_time_zone_for(adapter_proxy)
            } else {
                browser_tz
                    .filter(|value| is_valid_time_zone(value))
                    .map(str::to_string)
            }
        }
    }
}

pub fn effective_worker_time_zone(
    adapter_tz: Option<&str>,
    adapter_proxy: Option<&str>,
    policy: &PromptTimeZonePolicy,
) -> Option<String> {
    if let Some(tz) = adapter_tz.filter(|value| is_valid_time_zone(value)) {
        return Some(tz.to_string());
    }
    match policy {
        PromptTimeZonePolicy::Fixed(tz) => Some(tz.clone()),
        PromptTimeZonePolicy::Omit | PromptTimeZonePolicy::Auto => {
            if has_explicit_proxy(adapter_proxy) {
                detected_time_zone_for(adapter_proxy)
            } else {
                None
            }
        }
    }
}

pub fn environment() -> Vec<(String, String)> {
    PROXY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or_else(Vec::new, OutboundProxy::environment)
}

pub fn generation() -> u64 {
    PROXY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |proxy| proxy.health.generation)
}

impl OutboundProxy {
    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    fn record_health(&mut self, reachable: bool) -> bool {
        let health = &mut self.health;
        let changed = health.checked_at.is_none() || health.reachable != reachable;
        if changed {
            health.generation += 1;
        }
        health.reachable = reachable;
        health.checked_at = Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        );
        changed
    }

    fn is_direct(&self) -> bool {
        if self.fail_closed && self.endpoint.is_some() {
            return false;
        }
        self.force_direct || (self.endpoint.is_some() && !self.health.reachable)
    }

    fn environment(&self) -> Vec<(String, String)> {
        if self.is_direct() {
            return direct_variables();
        }
        self.variables.clone()
    }
}

pub fn resolve(override_url: Option<&str>) -> Result<OutboundProxy, &'static str> {
    let fail_closed_override = match std::env::var("MH_OUTBOUND_PROXY_FAIL_CLOSED")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .as_deref()
    {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    let in_remote_container = std::env::var_os("MH_REMOTE_ROOT").is_some_and(|v| !v.is_empty());
    resolve_with_options(override_url, fail_closed_override, in_remote_container)
}

fn resolve_with_options(
    override_url: Option<&str>,
    fail_closed_override: Option<bool>,
    in_remote_container: bool,
) -> Result<OutboundProxy, &'static str> {
    let force_direct = override_url.is_none()
        && std::env::var_os("MH_OUTBOUND_PROXY_DIRECT").as_deref()
            == Some(std::ffi::OsStr::new("1"));
    let read = |key| {
        std::env::var(key)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let env = |upper, lower| read(upper).or_else(|| read(lower));
    let configured = read("MH_OUTBOUND_PROXY");
    let explicit = override_url
        .or(configured.as_deref())
        .filter(|_| !force_direct)
        .map(|value| {
            proxy_url(value)
                .ok_or("The outbound proxy must be an HTTP, HTTPS, or SOCKS5 proxy URL.")
        })
        .transpose()?;
    if fail_closed_override == Some(true) && explicit.is_none() {
        return Err("MH_OUTBOUND_PROXY_FAIL_CLOSED=1 requires an explicit proxy URL.");
    }
    let fail_closed = fail_closed_override.unwrap_or(in_remote_container && explicit.is_some());
    let all = env("ALL_PROXY", "all_proxy");
    #[cfg(windows)]
    let system = windows_proxy();
    #[cfg(not(windows))]
    let system: Option<(String, String)> = None;
    let proxy_for = |upper, lower, scheme| {
        explicit
            .clone()
            .or_else(|| env(upper, lower))
            .or_else(|| all.clone())
            .or_else(|| {
                system
                    .as_ref()
                    .and_then(|(settings, _)| system_proxy_for(settings, scheme))
            })
    };
    let http = proxy_for("HTTP_PROXY", "http_proxy", "http");
    let https = proxy_for("HTTPS_PROXY", "https_proxy", "https");
    let bypass = env("NO_PROXY", "no_proxy").unwrap_or_else(|| {
        system
            .as_ref()
            .map(|(_, bypass)| {
                bypass
                    .split(';')
                    .map(str::trim)
                    .filter(|name| !name.starts_with('<'))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default()
    });
    let host = explicit.as_deref().and_then(host_label);
    Ok(OutboundProxy {
        variables: proxy_variables(http, https, &bypass),
        endpoint: explicit,
        host,
        force_direct,
        fail_closed,
        detected_time_zone: None,
        health: Health::default(),
        desktop_override: false,
    })
}

fn direct_variables() -> Vec<(String, String)> {
    let mut values = proxy_variables(Some(String::new()), Some(String::new()), "*");
    values.push(("ALL_PROXY".into(), String::new()));
    #[cfg(not(windows))]
    values.push(("all_proxy".into(), String::new()));
    values
}

fn proxy_variables(
    http: Option<String>,
    https: Option<String>,
    bypass: &str,
) -> Vec<(String, String)> {
    if http.is_none() && https.is_none() {
        return Vec::new();
    }
    let mut values = Vec::new();
    let mut set = |key: &str, value: String| {
        #[cfg(not(windows))]
        values.push((key.to_ascii_lowercase(), value.clone()));
        values.push((key.to_owned(), value));
    };
    let shared_proxy = http
        .as_deref()
        .filter(|value| !value.is_empty() && Some(*value) == https.as_deref())
        .map(str::to_owned);
    if let Some(proxy) = http {
        set("HTTP_PROXY", proxy);
    }
    if let Some(proxy) = https {
        set("HTTPS_PROXY", proxy);
    }
    if let Some(proxy) = shared_proxy {
        set("ALL_PROXY", proxy);
    }
    let mut excluded = bypass
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    for loopback in ["localhost", "127.0.0.1", "::1"] {
        if !excluded.contains(&loopback) {
            excluded.push(loopback);
        }
    }
    set("NO_PROXY", excluded.join(","));
    values
}

/// Validates a proxy URL and returns its credential-free `host` or `host:port` label.
pub fn host_label(url: &str) -> Option<String> {
    let normalized = proxy_url(url)?;
    let parsed = Url::parse(&normalized).ok()?;
    Some(match parsed.port() {
        Some(port) => format!("{}:{port}", parsed.host()?),
        None => parsed.host()?.to_string(),
    })
}

/// Builds environment variables for an explicit proxy URL while keeping loopback direct.
pub fn variables_for_explicit_proxy(url: &str) -> Option<Vec<(String, String)>> {
    let normalized = proxy_url(url)?;
    Some(proxy_variables(
        Some(normalized.clone()),
        Some(normalized),
        "",
    ))
}

/// Returns whether `name` is a standard proxy environment variable name.
pub fn is_proxy_env_key(name: &str) -> bool {
    name.eq_ignore_ascii_case("HTTP_PROXY")
        || name.eq_ignore_ascii_case("HTTPS_PROXY")
        || name.eq_ignore_ascii_case("ALL_PROXY")
        || name.eq_ignore_ascii_case("NO_PROXY")
}

pub fn proxy_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 2048 || value.contains(char::is_whitespace) {
        return None;
    }
    let url = if value.contains("://") {
        Url::parse(value)
    } else {
        Url::parse(&format!("http://{value}"))
    }
    .ok()?;
    (matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        && url.has_host()
        && url.query().is_none()
        && url.fragment().is_none()
        && matches!(url.path(), "" | "/"))
    .then(|| url.to_string())
}

fn system_proxy_for(settings: &str, scheme: &str) -> Option<String> {
    if settings.contains('=') {
        settings
            .split(';')
            .filter_map(|entry| entry.split_once('='))
            .find(|(entry_scheme, _)| entry_scheme.trim().eq_ignore_ascii_case(scheme))
            .and_then(|(_, proxy)| proxy_url(proxy))
    } else {
        proxy_url(settings.split(';').next()?)
    }
}

#[cfg(windows)]
fn windows_proxy() -> Option<(String, String)> {
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        Networking::WinHttp::{
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
        },
    };
    fn take_wide(ptr: *mut u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: the Windows API returns an owned, NUL-terminated UTF-16 allocation.
        unsafe {
            let len = (0..).take_while(|&i| *ptr.add(i) != 0).count();
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            GlobalFree(ptr.cast());
            value
        }
    }
    // SAFETY: the WinHTTP input/output struct contains only raw pointers and a BOOL.
    let mut config: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = unsafe { std::mem::zeroed() };
    // SAFETY: `&mut config` is a valid, aligned pointer to a zero-initialized `WINHTTP_CURRENT_USER_IE_PROXY_CONFIG`.
    let result = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) };
    let proxy = take_wide(config.lpszProxy);
    let bypass = take_wide(config.lpszProxyBypass);
    let _ = take_wide(config.lpszAutoConfigUrl);
    (result != 0 && !proxy.is_empty()).then_some((proxy, bypass))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_PROXY_LOCK: Mutex<()> = Mutex::new(());

    fn reset_global_proxy_state() {
        *PROXY.lock().unwrap_or_else(|e| e.into_inner()) = None;
        time_zones()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    struct ProxyTestGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl ProxyTestGuard {
        fn acquire() -> Self {
            let lock = TEST_PROXY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            reset_global_proxy_state();
            Self { _lock: lock }
        }
    }

    impl Drop for ProxyTestGuard {
        fn drop(&mut self) {
            reset_global_proxy_state();
        }
    }

    #[test]
    fn selects_the_manual_windows_proxy_for_https() {
        assert_eq!(
            system_proxy_for("127.0.0.1:7890", "https").as_deref(),
            Some("http://127.0.0.1:7890/")
        );
        assert_eq!(
            system_proxy_for("http=proxy.local:123;https=proxy.local:456", "https").as_deref(),
            Some("http://proxy.local:456/")
        );
        assert_eq!(system_proxy_for("http=proxy.local:123", "https"), None);
        assert_eq!(proxy_url("ftp://proxy.local:123"), None);
        assert_eq!(proxy_url("http://proxy.local:8080/path"), None);
        assert_eq!(proxy_url(""), None);
        assert_eq!(
            proxy_url("socks5h://proxy.local:1080").as_deref(),
            Some("socks5h://proxy.local:1080")
        );
    }

    #[test]
    fn keeps_local_endpoints_and_custom_exclusions_direct() {
        let values = proxy_variables(None, Some("http://proxy.local:123".into()), ".example.test");
        assert!(values.contains(&(
            "NO_PROXY".into(),
            ".example.test,localhost,127.0.0.1,::1".into()
        )));
    }

    #[test]
    fn route_falls_back_on_failure_and_recovers_on_success() {
        let mut proxy = resolve(Some("http://account:secret@proxy.local:8080")).unwrap();
        assert_eq!(proxy.host.as_deref(), Some("proxy.local:8080"));
        let has_https_proxy = |proxy: &OutboundProxy| {
            proxy
                .environment()
                .iter()
                .any(|(key, value)| key == "HTTPS_PROXY" && value.contains("@proxy.local:8080"))
        };
        assert!(proxy.record_health(true));
        assert!(has_https_proxy(&proxy));
        assert!(!proxy.record_health(true));
        assert!(proxy.record_health(false));
        assert!(!has_https_proxy(&proxy));
        assert!(proxy.record_health(true));
        assert!(has_https_proxy(&proxy));
        assert_eq!(proxy.health.generation, 3);
    }

    #[test]
    fn fail_closed_keeps_proxy_active_when_health_check_fails() {
        let _guard = ProxyTestGuard::acquire();
        let mut proxy =
            resolve_with_options(Some("http://egress-proxy:3128"), Some(true), false).unwrap();
        assert!(!proxy.is_direct());
        assert!(proxy.record_health(false));
        assert!(!proxy.is_direct());
        assert!(
            proxy
                .environment()
                .iter()
                .any(|(key, value)| key == "HTTPS_PROXY" && value == "http://egress-proxy:3128/")
        );
        assert!(
            proxy
                .environment()
                .iter()
                .any(|(key, value)| key == "ALL_PROXY" && value == "http://egress-proxy:3128/")
        );

        activate(proxy, Some(false), false);
        let st = status();
        assert!(!st.proxy_not_used);
        assert!(st.fail_closed);
        assert!(st.proxy_unreachable);

        assert!(record_health(true));
        let st = status();
        assert!(!st.proxy_not_used);
        assert!(st.fail_closed);
        assert!(!st.proxy_unreachable);
    }

    #[test]
    fn fail_closed_requires_explicit_proxy() {
        let err = resolve_with_options(None, Some(true), false)
            .err()
            .expect("fail-closed without explicit proxy should fail");
        assert!(err.contains("MH_OUTBOUND_PROXY_FAIL_CLOSED=1"));
    }

    #[test]
    fn remote_container_defaults_explicit_proxy_to_fail_closed() {
        let unproxied = resolve_with_options(None, None, true).unwrap();
        assert!(!unproxied.fail_closed);

        let mut proxied =
            resolve_with_options(Some("http://egress-proxy:3128"), None, true).unwrap();
        assert!(proxied.fail_closed);
        assert!(proxied.record_health(false));
        assert!(!proxied.is_direct());

        let mut opted_out =
            resolve_with_options(Some("http://egress-proxy:3128"), Some(false), true).unwrap();
        assert!(!opted_out.fail_closed);
        assert!(opted_out.record_health(false));
        assert!(opted_out.is_direct());
    }

    #[test]
    fn prompt_time_zone_policy_and_proxy_alignment() {
        let _guard = ProxyTestGuard::acquire();
        assert_eq!(
            parse_prompt_time_zone_policy(None).unwrap(),
            PromptTimeZonePolicy::Auto
        );
        assert_eq!(
            parse_prompt_time_zone_policy(Some("proxy")).unwrap(),
            PromptTimeZonePolicy::Auto
        );
        assert_eq!(
            parse_prompt_time_zone_policy(Some("OFF")).unwrap(),
            PromptTimeZonePolicy::Omit
        );
        assert_eq!(
            parse_prompt_time_zone_policy(Some("Europe/London")).unwrap(),
            PromptTimeZonePolicy::Fixed("Europe/London".into())
        );
        assert!(parse_prompt_time_zone_policy(Some("Bad Zone")).is_err());

        let proxy_url_str = "socks5h://egress-proxy:7891";
        assert_eq!(
            resolve_prompt_time_zone(
                None,
                Some(proxy_url_str),
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Auto,
            ),
            None
        );
        assert!(record_time_zone(proxy_url_str, Some("Asia/Tokyo".into())));
        assert_eq!(
            resolve_prompt_time_zone(
                None,
                Some(proxy_url_str),
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Auto,
            )
            .as_deref(),
            Some("Asia/Tokyo")
        );
        assert_eq!(
            effective_worker_time_zone(None, Some(proxy_url_str), &PromptTimeZonePolicy::Auto)
                .as_deref(),
            Some("Asia/Tokyo")
        );
        assert_eq!(
            resolve_prompt_time_zone(
                Some("America/New_York"),
                Some(proxy_url_str),
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Omit,
            )
            .as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            resolve_prompt_time_zone(
                None,
                Some(proxy_url_str),
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Omit,
            ),
            None
        );
        assert_eq!(
            resolve_prompt_time_zone(
                None,
                Some(proxy_url_str),
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Fixed("UTC".into()),
            )
            .as_deref(),
            Some("UTC")
        );

        let global =
            resolve_with_options(Some("http://egress-proxy:3128"), Some(true), true).unwrap();
        activate(global, Some(true), false);
        let gen_before = generation();
        assert!(record_time_zone(
            "http://egress-proxy:3128",
            Some("Europe/Berlin".into())
        ));
        assert_eq!(generation(), gen_before + 1);
        assert_eq!(
            status().detected_time_zone.as_deref(),
            Some("Europe/Berlin")
        );
        assert_eq!(
            resolve_prompt_time_zone(
                None,
                None,
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Auto,
            )
            .as_deref(),
            Some("Europe/Berlin")
        );

        reset_global_proxy_state();

        assert_eq!(
            resolve_prompt_time_zone(
                None,
                None,
                Some("Asia/Singapore"),
                &PromptTimeZonePolicy::Auto,
            )
            .as_deref(),
            Some("Asia/Singapore")
        );
        assert_eq!(
            effective_worker_time_zone(None, None, &PromptTimeZonePolicy::Auto),
            None
        );
    }

    #[test]
    fn explicit_proxy_helpers_strip_credentials_and_preserve_loopback() {
        assert_eq!(
            host_label("socks5h://user:secret@egress-proxy:7891").as_deref(),
            Some("egress-proxy:7891")
        );
        assert_eq!(host_label("not a proxy"), None);

        let vars = variables_for_explicit_proxy("socks5h://user:secret@egress-proxy:7891")
            .expect("valid socks5h proxy");
        assert!(vars.contains(&(
            "HTTP_PROXY".into(),
            "socks5h://user:secret@egress-proxy:7891".into()
        )));
        assert!(vars.contains(&(
            "HTTPS_PROXY".into(),
            "socks5h://user:secret@egress-proxy:7891".into()
        )));
        assert!(vars.contains(&(
            "ALL_PROXY".into(),
            "socks5h://user:secret@egress-proxy:7891".into()
        )));
        assert!(vars.contains(&("NO_PROXY".into(), "localhost,127.0.0.1,::1".into())));
        assert_eq!(variables_for_explicit_proxy("http://bad/path"), None);
        assert!(is_proxy_env_key("http_proxy"));
        assert!(is_proxy_env_key("NO_PROXY"));
        assert!(!is_proxy_env_key("PATH"));
    }
}
