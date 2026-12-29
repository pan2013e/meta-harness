use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{
    AuthConfig, cookie_values, generate_random_hex_token, local_authority, request_authority,
};
use axum::{
    Json,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ipnet::IpNet;
use ring::hmac;
use serde_json::json;

const LIMIT: usize = 5;
const WINDOW: Duration = Duration::from_secs(600);
const MAX_KEYS: usize = 8192;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoginSource(pub Option<IpAddr>);

#[derive(Clone, Hash, PartialEq, Eq)]
enum Key {
    Device(String),
    Address(Option<IpAddr>),
}

struct Bucket {
    failures: Vec<Instant>,
    pending: usize,
    blocked_until: Option<Instant>,
}
impl Bucket {
    fn prune(&mut self, now: Instant) {
        self.failures.retain(|t| now.duration_since(*t) < WINDOW);
        if self.blocked_until.is_some_and(|end| end <= now) {
            self.blocked_until = None;
        }
    }
}

#[derive(Default)]
struct Attempts {
    by_key: HashMap<Key, Bucket>,
    last_sweep: Option<Instant>,
}

#[derive(Clone)]
pub(super) struct LoginThrottle {
    buckets: Arc<Mutex<Attempts>>,
    signing: hmac::Key,
    pub(super) trusted_proxies: Vec<IpNet>,
}

impl Default for LoginThrottle {
    fn default() -> Self {
        Self {
            buckets: Default::default(),
            signing: hmac::Key::new(hmac::HMAC_SHA256, generate_random_hex_token().as_bytes()),
            trusted_proxies: vec![],
        }
    }
}

impl LoginThrottle {
    fn client_ip(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
        let mut current = peer?.to_canonical();
        for header in headers.get_all("x-forwarded-for").iter().rev() {
            let Ok(value) = header.to_str() else { break };
            for hop in value.rsplit(',') {
                if !self
                    .trusted_proxies
                    .iter()
                    .any(|net| net.contains(&current))
                {
                    return Some(current);
                }
                let Ok(ip) = hop.trim().parse::<IpAddr>() else {
                    return Some(current);
                };
                current = ip.to_canonical();
            }
        }
        Some(current)
    }

    fn known_device(&self, headers: &HeaderMap, name: &str) -> Option<String> {
        for value in cookie_values(headers, name) {
            if let Some((id, mac)) = value.split_once('.')
                && id.len() == 48
                && mac.len() == 64
                && let Ok(bytes) = hex::decode(mac)
                && hmac::verify(&self.signing, id.as_bytes(), &bytes).is_ok()
            {
                return Some(id.to_owned());
            }
        }
        None
    }

    fn device(&self, headers: &HeaderMap, name: &str) -> (String, Option<String>) {
        if let Some(id) = self.known_device(headers, name) {
            return (id, None);
        }
        let id = generate_random_hex_token();
        let mac = hex::encode(hmac::sign(&self.signing, id.as_bytes()).as_ref());
        let value = format!("{id}.{mac}");
        (id, Some(value))
    }

    fn address(&self, req: &Request) -> Option<IpAddr> {
        let peer = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        self.client_ip(peer, req.headers())
    }

    pub(super) fn check_bearer(&self, req: &Request, auth: &AuthConfig) -> Option<Response> {
        let mut keys = vec![Key::Address(self.address(req))];
        if let Some(device) =
            self.known_device(req.headers(), &format!("{}_device", auth.cookie_name))
        {
            keys.push(Key::Device(device));
        }
        let mut attempt = match self.reserve(keys, true, Instant::now()) {
            Ok(attempt) => attempt?,
            Err(seconds) => return Some(limited(seconds)),
        };
        let valid = auth.valid_bearer(req);
        if attempt.finish(!valid, Instant::now()) {
            return Some(limited(WINDOW.as_secs()));
        }
        (!valid).then(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":"authentication required"})),
            )
                .into_response()
        })
    }

    fn reserve(&self, keys: Vec<Key>, counted: bool, now: Instant) -> Result<Option<Attempt>, u64> {
        let mut attempts = self.buckets.lock().map_err(|_| 1u64)?;
        if attempts
            .last_sweep
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(60))
        {
            attempts.by_key.retain(|_, b| {
                b.prune(now);
                b.pending > 0 || b.blocked_until.is_some() || !b.failures.is_empty()
            });
            attempts.last_sweep = Some(now);
        }
        let map = &mut attempts.by_key;
        for key in &keys {
            if let Some(bucket) = map.get_mut(key) {
                bucket.prune(now);
                if let Some(end) = bucket.blocked_until {
                    return Err((end - now).as_secs() + 1);
                }
                if bucket.pending + bucket.failures.len() >= LIMIT {
                    return Err(1);
                }
            }
        }
        if !counted {
            return Ok(None);
        }
        if map.len() + keys.iter().filter(|k| !map.contains_key(k)).count() > MAX_KEYS {
            return Err(60);
        }
        for key in &keys {
            map.entry(key.clone())
                .or_insert_with(|| Bucket {
                    failures: vec![],
                    pending: 0,
                    blocked_until: None,
                })
                .pending += 1;
        }
        Ok(Some(Attempt {
            buckets: self.buckets.clone(),
            keys,
            finished: false,
        }))
    }

    pub(super) async fn handle(&self, mut req: Request, next: Next, auth: &AuthConfig) -> Response {
        let cookie_name = format!("{}_device", auth.cookie_name);
        let (device, new_cookie) = self.device(req.headers(), &cookie_name);
        let secure = auth.tls || request_authority(&req).is_some_and(|a| !local_authority(&a));
        let status_only = req.uri().path() == "/api/auth/status";
        let attempt = if status_only || !matches!(*req.method(), Method::POST | Method::DELETE) {
            None
        } else {
            let address = self.address(&req);
            req.extensions_mut().insert(LoginSource(address));
            match self.reserve(
                vec![Key::Address(address), Key::Device(device)],
                !req.uri().path().ends_with("/start")
                    || req.uri().path() == "/api/auth/recovery/start",
                Instant::now(),
            ) {
                Ok(a) => a,
                Err(seconds) => return limited(seconds),
            }
        };
        let mut response = if attempt.is_some() {
            match tokio::time::timeout(Duration::from_secs(30), next.run(req)).await {
                Ok(response) => response,
                Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
            }
        } else {
            next.run(req).await
        };
        if let Some(mut attempt) = attempt
            && attempt.finish(
                matches!(
                    response.status(),
                    StatusCode::UNAUTHORIZED
                        | StatusCode::BAD_REQUEST
                        | StatusCode::UNPROCESSABLE_ENTITY
                ),
                Instant::now(),
            )
        {
            response = limited(WINDOW.as_secs());
        }
        if let Some(value) = new_cookie {
            let secure = if secure { "; Secure" } else { "" };
            let cookie = format!(
                "{cookie_name}={value}; Path=/api/auth/; HttpOnly; SameSite=Strict; Max-Age=2592000{secure}"
            );
            if let Ok(value) = cookie.parse() {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        response
    }
}

struct Attempt {
    buckets: Arc<Mutex<Attempts>>,
    keys: Vec<Key>,
    finished: bool,
}
impl Attempt {
    fn finish(&mut self, failed: bool, now: Instant) -> bool {
        self.finished = true;
        let Ok(mut attempts) = self.buckets.lock() else {
            return false;
        };
        let map = &mut attempts.by_key;
        let mut blocked = false;
        for key in &self.keys {
            if let Some(b) = map.get_mut(key) {
                b.pending -= 1;
                b.prune(now);
                if failed {
                    b.failures.push(now);
                    if b.failures.len() >= LIMIT {
                        b.blocked_until = Some(now + WINDOW);
                        blocked = true;
                    }
                }
                if b.pending == 0 && b.failures.is_empty() && b.blocked_until.is_none() {
                    map.remove(key);
                }
            }
        }
        blocked
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(false, Instant::now());
        }
    }
}
fn limited(seconds: u64) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, seconds.to_string())],
        Json(json!({ "error":format!("Too many sign-in attempts. Try again in {seconds} seconds.") }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys(ip: &str, device: &str) -> Vec<Key> {
        vec![
            Key::Address(Some(ip.parse().unwrap())),
            Key::Device(device.into()),
        ]
    }
    #[test]
    fn failures_share_network_and_device_limits_until_the_cooldown_expires() {
        let guard = LoginThrottle::default();
        let start = Instant::now();
        for i in 0..LIMIT {
            let mut attempt = guard
                .reserve(keys("192.0.2.1", "one"), true, start)
                .unwrap()
                .unwrap();
            assert_eq!(attempt.finish(true, start), i + 1 == LIMIT);
        }
        assert!(
            guard
                .reserve(keys("192.0.2.1", "two"), false, start)
                .is_err()
        );
        assert!(
            guard
                .reserve(keys("192.0.2.2", "one"), true, start)
                .is_err()
        );
        assert!(guard.reserve(keys("192.0.2.2", "two"), true, start).is_ok());
        assert!(
            guard
                .reserve(keys("192.0.2.1", "one"), true, start + WINDOW)
                .is_ok()
        );
    }
    #[test]
    fn abandoned_and_successful_attempts_release_pending_slots() {
        let guard = LoginThrottle::default();
        let t = Instant::now();
        let mut active: Vec<_> = (0..LIMIT)
            .map(|_| {
                guard
                    .reserve(keys("192.0.2.1", "one"), true, t)
                    .unwrap()
                    .unwrap()
            })
            .collect();
        assert!(guard.reserve(keys("192.0.2.1", "one"), true, t).is_err());
        active[0].finish(false, t);
        drop(active);
        assert!(guard.buckets.lock().unwrap().by_key.is_empty());
    }
    #[test]
    fn only_explicit_proxy_hops_supply_the_source_address() {
        let guard = LoginThrottle {
            trusted_proxies: vec!["192.0.2.10/32".parse().unwrap()],
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "192.0.2.30, 192.0.2.20".parse().unwrap());
        for (peer, expected) in [("192.0.2.10", "192.0.2.20"), ("192.0.2.1", "192.0.2.1")] {
            assert_eq!(
                guard.client_ip(Some(peer.parse().unwrap()), &headers),
                Some(expected.parse().unwrap())
            );
        }
    }
}
