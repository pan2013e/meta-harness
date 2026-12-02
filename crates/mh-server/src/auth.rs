use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{
        Request, State,
        ws::{CloseFrame, Message, WebSocket, close_code},
    },
    http::{StatusCode, Uri, header, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

use crate::AppState;

const SESSION_LIFETIME_SECS: u64 = 24 * 60 * 60;

#[derive(Clone)]
pub(crate) struct SessionAccess(Option<(u64, CancellationToken)>);

impl SessionAccess {
    pub(crate) async fn expires(self) {
        if let Some((expires, revoked)) = self.0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(expires.saturating_sub(now()))) => {},
                () = revoked.cancelled() => {},
            }
        } else {
            std::future::pending::<()>().await;
        }
    }
}

pub(crate) async fn close_expired_socket(socket: &mut WebSocket) {
    let close = socket.send(Message::Close(Some(CloseFrame {
        code: close_code::POLICY,
        reason: "Authentication expired".into(),
    })));
    let _ = tokio::time::timeout(Duration::from_secs(1), close).await;
}

struct BrowserSession {
    authority: Authority,
    expires: u64,
    revoked: CancellationToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Deployment {
    NativeCli,
    Desktop,
    Container,
}

#[derive(Clone)]
pub struct AuthConfig {
    pub desktop_child: bool,
    pub required: bool,
    pub token: String,
    tls: bool,
    cookie_name: String,
    sessions: Arc<Mutex<HashMap<String, BrowserSession>>>,
    pub(crate) ceremonies: crate::passkeys::Ceremonies,
    pub workspace_root: Option<std::path::PathBuf>,
}

impl AuthConfig {
    pub fn for_listener(
        address: SocketAddr,
        tls: bool,
        explicit_token: Option<String>,
    ) -> Result<Self, &'static str> {
        let is_loopback = address.ip().is_loopback();
        if !is_loopback && !tls {
            return Err(
                "LAN listeners require HTTPS. Set --tls-cert and --tls-key, or use an HTTPS reverse proxy with a loopback bind.",
            );
        }
        if explicit_token
            .as_deref()
            .is_some_and(|token| !valid_pairing_token(token))
        {
            return Err(
                "Use an access token with 24 to 256 printable ASCII characters without spaces, or let Meta-Harness generate one.",
            );
        }
        Ok(Self {
            desktop_child: false,
            required: !is_loopback || explicit_token.is_some(),
            token: explicit_token.unwrap_or_else(generate_random_hex_token),
            tls,
            cookie_name: format!("mh_session_{}", address.port()),
            sessions: Default::default(),
            ceremonies: Default::default(),
            workspace_root: None,
        })
    }

    pub fn deployment(&self) -> Deployment {
        if self.workspace_root.is_some() {
            Deployment::Container
        } else if self.desktop_child {
            Deployment::Desktop
        } else {
            Deployment::NativeCli
        }
    }

    pub(crate) fn authenticated(&self, req: &Request) -> bool {
        self.access(req).is_some()
    }

    fn access(&self, req: &Request) -> Option<SessionAccess> {
        if !self.required {
            return Some(SessionAccess(None));
        }
        if req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|header| header.to_str().ok())
            .and_then(|header| header.strip_prefix("Bearer "))
            .is_some_and(|candidate| tokens_equal(candidate, &self.token))
        {
            return Some(SessionAccess(None));
        }
        let authority = request_authority(req)?;
        let sessions = self.sessions.lock().ok()?;
        cookie_values(req.headers(), &self.cookie_name).find_map(|value| {
            let session = sessions.get(value)?;
            (session.authority == authority && session.expires > now())
                .then(|| SessionAccess(Some((session.expires, session.revoked.clone()))))
        })
    }

    fn new_session(&self, authority: &Authority, expires: u64) -> Option<String> {
        let mut sessions = self.sessions.lock().ok()?;
        sessions.retain(|_, session| session.expires > now());
        if sessions.len() >= 4096 {
            return None;
        }
        let id = generate_random_hex_token();
        sessions.insert(
            id.clone(),
            BrowserSession {
                authority: authority.clone(),
                expires,
                revoked: CancellationToken::new(),
            },
        );
        Some(id)
    }
}

fn cookie_values<'a>(
    headers: &'a header::HeaderMap,
    name: &'a str,
) -> impl Iterator<Item = &'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .filter_map(|s| s.trim().split_once('='))
        .filter_map(move |(n, v)| (n == name).then_some(v))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn tokens_equal(candidate: &str, expected: &str) -> bool {
    bool::from(candidate.as_bytes().ct_eq(expected.as_bytes()))
}

pub fn generate_random_hex_token() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn valid_pairing_token(token: &str) -> bool {
    (24..=256).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn read_pairing_token(path: &Path) -> io::Result<String> {
    let stored = fs::read_to_string(path)?;
    let token = stored.trim_end_matches(['\r', '\n']);
    if !valid_pairing_token(token) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the saved pairing token must contain 24 to 256 printable ASCII characters without spaces",
        ));
    }
    Ok(token.to_owned())
}

/// Reuses the remote server's saved pairing token, or saves its generated token on first launch.
pub fn load_or_save_pairing_token(data_dir: &Path, generated: String) -> io::Result<String> {
    let path = data_dir.join("pairing-token");
    match read_pairing_token(&path) {
        Ok(token) => return Ok(token),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    fs::create_dir_all(data_dir)?;
    // Write a private, complete token before publishing it to concurrent readers.
    let mut staged = tempfile::NamedTempFile::new_in(data_dir)?;
    staged.write_all(generated.as_bytes())?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(&path) {
        Ok(_) => Ok(generated),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            read_pairing_token(&path)
        }
        Err(error) => Err(error.error),
    }
}

#[derive(Debug, Serialize)]
pub struct AuthStatusResponse {
    pub required: bool,
    pub authenticated: bool,
    pub remote: bool,
}

#[derive(Debug, Deserialize)]
pub struct AuthSessionRequest {
    pub token: String,
}

pub async fn auth_status(State(state): State<AppState>, req: Request) -> Json<AuthStatusResponse> {
    Json(AuthStatusResponse {
        required: state.auth.required,
        remote: state.auth.workspace_root.is_some(),
        authenticated: state.auth.authenticated(&req),
    })
}

pub async fn create_auth_session(
    State(state): State<AppState>,
    request_headers: header::HeaderMap,
    uri: Uri,
    Json(body): Json<AuthSessionRequest>,
) -> Response {
    if !state.auth.required {
        return Json(json!({ "authenticated": true })).into_response();
    }
    if !tokens_equal(&body.token, &state.auth.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid access token" })),
        )
            .into_response();
    }
    let Some(authority) = authority_from(&uri, &request_headers) else {
        return forbidden_origin();
    };
    issue_session(&state.auth, &authority, &request_headers)
}

pub(crate) fn issue_session(
    auth: &AuthConfig,
    authority: &Authority,
    request_headers: &header::HeaderMap,
) -> Response {
    // A trusted HTTPS reverse proxy can retain the browser's HTTPS Origin on a loopback backend.
    let secure = !local_authority(authority)
        || auth.tls
        || request_headers
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            .and_then(|origin| origin.parse::<Uri>().ok())
            .is_some_and(|origin| origin.scheme_str() == Some("https"));
    let Some(session) = auth.new_session(authority, now() + SESSION_LIFETIME_SECS) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let cookie = format!(
        "{}={session}; Path=/api/; HttpOnly; SameSite=Strict{}",
        auth.cookie_name,
        if secure { "; Secure" } else { "" }
    );
    (
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "authenticated": true })),
    )
        .into_response()
}

pub async fn logout(State(state): State<AppState>, req: Request) -> Response {
    if state.auth.workspace_root.is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(authority) = request_authority(&req) else {
        return forbidden_origin();
    };
    let Ok(mut sessions) = state.auth.sessions.lock() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    for value in cookie_values(req.headers(), &state.auth.cookie_name) {
        if sessions
            .get(value)
            .is_some_and(|s| s.authority == authority)
            && let Some(s) = sessions.remove(value)
        {
            s.revoked.cancel();
        }
    }
    let secure = !local_authority(&authority) || state.auth.tls;
    let cookie = format!(
        "{}=; Path=/api/; HttpOnly; SameSite=Strict; Max-Age=0{}",
        state.auth.cookie_name,
        if secure { "; Secure" } else { "" }
    );
    (
        [(header::SET_COOKIE, cookie)],
        Json(json!({"authenticated":false})),
    )
        .into_response()
}

pub(crate) fn local_authority(authority: &Authority) -> bool {
    let hostname = authority.host().trim_matches(['[', ']']);
    hostname.eq_ignore_ascii_case("localhost")
        || hostname.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub(crate) async fn listener_scope(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if state.auth.workspace_root.is_none() {
        let proxied = [
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-proto",
            "via",
        ]
        .iter()
        .any(|name| req.headers().contains_key(*name));
        if proxied || !request_authority(&req).is_some_and(|a| local_authority(&a)) {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "Point the HTTPS proxy at the isolated remote container. This listener serves local clients."}))).into_response();
        }
    }
    next.run(req).await
}

pub async fn require_user_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    if !request_matches_app_origin(&req, state.auth.workspace_root.is_some(), state.auth.tls) {
        return forbidden_origin();
    }
    let path = req.uri().path();
    if matches!(
        path,
        "/api/health"
            | "/api/auth/status"
            | "/api/auth/session"
            | "/api/auth/passkey/login/start"
            | "/api/auth/passkey/login/finish"
    ) {
        return next.run(req).await;
    }
    if let Some(access) = state.auth.access(&req) {
        req.extensions_mut().insert(access);
        return next.run(req).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "authentication required" })),
    )
        .into_response()
}

fn forbidden_origin() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "request origin does not match Meta-Harness" })),
    )
        .into_response()
}

fn request_authority(req: &Request) -> Option<Authority> {
    authority_from(req.uri(), req.headers())
}

pub(crate) fn authority_from(uri: &Uri, headers: &header::HeaderMap) -> Option<Authority> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let supplied = match hosts.next() {
        Some(value) => Some(value.to_str().ok()?.parse::<Authority>().ok()?),
        None => None,
    };
    if hosts.next().is_some() {
        return None;
    }
    match (uri.authority(), supplied) {
        (Some(authority), Some(host))
            if !authority.as_str().eq_ignore_ascii_case(host.as_str()) =>
        {
            None
        }
        (Some(authority), _) => Some(authority.clone()),
        (None, supplied) => supplied,
    }
    .filter(|authority| !authority.as_str().contains('@'))
}

fn request_matches_app_origin(req: &Request, auth_required: bool, tls: bool) -> bool {
    let Some(host) = request_authority(req) else {
        return false;
    };
    if !auth_required && !local_authority(&host) {
        return false;
    }
    if req
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site == "cross-site" || site == "same-site")
    {
        return false;
    }
    let mut origins = req.headers().get_all(header::ORIGIN).iter();
    let Some(value) = origins.next() else {
        return true;
    };
    if origins.next().is_some() {
        return false;
    }
    let origin = value
        .to_str()
        .ok()
        .and_then(|value| value.parse::<Uri>().ok());
    origin.is_some_and(|origin| {
        let default_port = match origin.scheme_str() {
            Some("https") => 443,
            Some("http") if !tls && local_authority(&host) => 80,
            _ => return false,
        };
        origin
            .path_and_query()
            .is_none_or(|part| part.as_str() == "/")
            && origin.authority().is_some_and(|other| {
                !other.as_str().contains('@')
                    && other.host().eq_ignore_ascii_case(host.host())
                    && other.port_u16().unwrap_or(default_port)
                        == host.port_u16().unwrap_or(default_port)
            })
    })
}

pub(crate) async fn browser_response_headers(req: Request, next: Next) -> Response {
    let sensitive = req.uri().path().starts_with("/api/") || req.uri().path() == "/";
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("SAMEORIGIN"),
    );
    if sensitive {
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_pairing_token_survives_restart_and_can_be_rotated() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let initial = generate_random_hex_token();
        let next = generate_random_hex_token();
        let saved = load_or_save_pairing_token(&data, initial.clone()).unwrap();
        assert_eq!(saved, initial);
        assert_eq!(
            load_or_save_pairing_token(&data, next.clone()).unwrap(),
            initial
        );

        let path = data.join("pairing-token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        fs::remove_file(path).unwrap();
        assert_eq!(
            load_or_save_pairing_token(&data, next.clone()).unwrap(),
            next
        );
    }

    #[test]
    fn malformed_pairing_token_is_preserved_and_rejected() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("pairing-token");
        fs::write(&path, b"too-short").unwrap();

        let error =
            load_or_save_pairing_token(data.path(), generate_random_hex_token()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), b"too-short");
    }

    #[test]
    fn lan_requires_tls_and_explicit_tokens_cannot_be_weak_or_empty() {
        let lan = "0.0.0.0:4410".parse().unwrap();
        assert!(AuthConfig::for_listener(lan, false, None).is_err());
        assert!(AuthConfig::for_listener(lan, true, Some(String::new())).is_err());
        assert!(AuthConfig::for_listener(lan, true, Some("short-token".into())).is_err());
        assert!(AuthConfig::for_listener(lan, true, None).unwrap().required);
    }

    #[test]
    fn browser_origins_must_match_scheme_and_authority() {
        for (host, origin, auth_required, tls, allowed) in [
            (
                "localhost:5173",
                Some("http://localhost:5173"),
                false,
                false,
                true,
            ),
            ("127.0.0.1:4410", None, false, false, true),
            ("[::1]:4410", Some("http://[::1]:4410"), false, false, true),
            (
                "127.0.0.1:4410",
                Some("http://example.invalid"),
                false,
                false,
                false,
            ),
            ("127.0.0.1:4410", Some("null"), false, false, false),
            ("example.invalid", None, false, false, false),
            (
                "harness.example",
                Some("https://harness.example"),
                true,
                true,
                true,
            ),
            (
                "harness.example:443",
                Some("https://harness.example"),
                true,
                true,
                true,
            ),
            (
                "harness.example",
                Some("http://harness.example"),
                true,
                true,
                false,
            ),
            (
                "harness.example",
                Some("https://example.invalid"),
                true,
                true,
                false,
            ),
        ] {
            let mut req = Request::builder().uri("/api/ws").header(header::HOST, host);
            if let Some(origin) = origin {
                req = req.header(header::ORIGIN, origin);
            }
            assert_eq!(
                request_matches_app_origin(
                    &req.body(axum::body::Body::empty()).unwrap(),
                    auth_required,
                    tls
                ),
                allowed
            );
        }
    }

    #[tokio::test]
    async fn cookie_authentication_carries_a_deadline_for_upgraded_connections() {
        let config = AuthConfig::for_listener(
            "127.0.0.1:4410".parse().unwrap(),
            false,
            Some(generate_random_hex_token()),
        )
        .unwrap();
        let host: Authority = "127.0.0.1:4410".parse().unwrap();
        let expires = now() + 2;
        let cookie = config.new_session(&host, expires).unwrap();
        let request = Request::builder()
            .uri("/api/ws")
            .header(header::HOST, host.as_str())
            .header(header::COOKIE, format!("{}={cookie}", config.cookie_name))
            .body(axum::body::Body::empty())
            .unwrap();
        let access = config.access(&request).unwrap();
        assert_eq!(
            access.0.as_ref().map(|(deadline, _)| *deadline),
            Some(expires)
        );
        tokio::time::timeout(Duration::from_secs(3), access.expires())
            .await
            .unwrap();
        assert!(!config.authenticated(&request));
    }
}
