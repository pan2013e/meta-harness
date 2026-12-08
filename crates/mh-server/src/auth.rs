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
mod devices;
mod throttle;
pub(crate) use devices::{DeviceOptions, list_devices, revoke_device};
pub(crate) use throttle::LoginSource;

const SESSION_LIFETIME_SECS: u64 = 24 * 60 * 60;
const REMEMBER_SECS: u64 = 30 * SESSION_LIFETIME_SECS;

#[derive(Clone)]
pub(crate) struct SessionAccess(Option<BrowserAccess>);

#[derive(Clone)]
struct BrowserAccess {
    id: String,
    expires: u64,
    verified_at: u64,
    revoked: CancellationToken,
}

impl SessionAccess {
    pub(crate) fn scheduled_job() -> Self {
        Self(None)
    }

    pub(crate) fn is_expired(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|browser| browser.expires <= now() || browser.revoked.is_cancelled())
    }

    pub(crate) fn binding(&self) -> &str {
        self.0.as_ref().map_or("bearer", |browser| &browser.id)
    }

    pub(crate) fn recently_verified(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|browser| now().saturating_sub(browser.verified_at) < 300)
    }

    pub(crate) fn until(&self, deadline: u64) -> u64 {
        self.0
            .as_ref()
            .map_or(deadline, |browser| deadline.min(browser.expires))
    }

    pub(crate) async fn expires(self) {
        if let Some(browser) = self.0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(browser.expires.saturating_sub(now()))) => {},
                () = browser.revoked.cancelled() => {},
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
    login: mh_store::DeviceLogin,
    verified_at: u64,
    revoked: CancellationToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Deployment {
    NativeCli,
    Desktop,
    Container,
}

struct BrowserLaunchCode {
    token: String,
    expires: std::time::Instant,
}

#[derive(Clone)]
pub struct AuthConfig {
    pub desktop_child: bool,
    pub required: bool,
    pub token: String,
    tls: bool,
    cookie_name: String,
    sessions: Arc<Mutex<HashMap<String, BrowserSession>>>,
    launch_code: Arc<Mutex<Option<BrowserLaunchCode>>>,
    remembered: Option<(mh_store::Store, String)>,
    throttle: throttle::LoginThrottle,
    pub(crate) ceremonies: crate::passkeys::Ceremonies,
    pub workspace_root: Option<std::path::PathBuf>,
    pub(crate) port_preview: Option<crate::port_preview::Config>,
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
            launch_code: Default::default(),
            remembered: None,
            throttle: Default::default(),
            ceremonies: Default::default(),
            workspace_root: None,
            port_preview: None,
        })
    }

    /// Create a short-lived browser pairing code that cannot authorize API requests.
    pub fn issue_launch_code(&self) -> Option<String> {
        if !self.required || self.deployment() != Deployment::NativeCli {
            return None;
        }
        let token = generate_random_hex_token();
        *self.launch_code.lock().ok()? = Some(BrowserLaunchCode {
            token: token.clone(),
            expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
        });
        Some(token)
    }

    fn redeem_launch_code(&self, submitted: &str) -> bool {
        let Ok(mut pending) = self.launch_code.lock() else {
            return false;
        };
        if pending
            .as_ref()
            .is_some_and(|code| code.expires <= std::time::Instant::now())
        {
            *pending = None;
        }
        if pending
            .as_ref()
            .is_some_and(|code| tokens_equal(submitted, &code.token))
        {
            pending.take();
            return true;
        }
        false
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

    pub fn configure_port_previews(
        &mut self,
        app_port: u16,
        bridge_port: u16,
    ) -> Result<(), &'static str> {
        if self.workspace_root.is_some() {
            self.port_preview = crate::port_preview::Config::from_env(app_port, bridge_port)?;
        }
        Ok(())
    }

    pub fn preview_ports_environment(&self) -> String {
        self.port_preview
            .as_ref()
            .map_or_else(String::new, crate::port_preview::Config::environment)
    }

    pub(crate) fn authenticated(&self, req: &Request) -> bool {
        self.access(req).is_some()
    }

    fn access(&self, req: &Request) -> Option<SessionAccess> {
        if !self.required || self.valid_bearer(req) {
            return Some(SessionAccess(None));
        }
        self.cookie_access(req)
    }

    fn valid_bearer(&self, req: &Request) -> bool {
        let mut values = req.headers().get_all(header::AUTHORIZATION).iter();
        values
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split_once(' '))
            .is_some_and(|(scheme, value)| {
                scheme.eq_ignore_ascii_case("Bearer") && tokens_equal(value, &self.token)
            })
            && values.next().is_none()
    }

    fn cookie_access(&self, req: &Request) -> Option<SessionAccess> {
        let authority = request_authority(req)?;
        let mut sessions = self.sessions.lock().ok()?;
        let now = now();
        cookie_values(req.headers(), &self.cookie_name).find_map(|value| {
            let session = sessions.get_mut(&devices::digest(value))?;
            let login = &mut session.login;
            if !login.authority.eq_ignore_ascii_case(authority.as_str()) || login.expires_at <= now
            {
                return None;
            }
            if now.saturating_sub(login.last_seen_at) >= 60 {
                login.last_seen_at = now;
                if login.remembered
                    && let Some((store, _)) = &self.remembered
                    && let Err(e) = store.touch_device(&login.id, now)
                {
                    tracing::warn!("Could not save device activity: {e}");
                }
            }
            Some(SessionAccess(Some(BrowserAccess {
                id: login.id.clone(),
                expires: login.expires_at,
                verified_at: session.verified_at,
                revoked: session.revoked.clone(),
            })))
        })
    }

    fn new_session(&self, login: mh_store::DeviceLogin) -> Option<String> {
        let mut sessions = self.sessions.lock().ok()?;
        sessions.retain(|_, session| session.login.expires_at > now());
        if sessions.len() >= 4096 {
            return None;
        }
        let id = generate_random_hex_token();
        let hash = devices::digest(&id);
        if login.remembered {
            let (store, scope) = self.remembered.as_ref()?;
            store.remember_device(&hash, scope, &login).ok()?;
        }
        sessions.insert(
            hash,
            BrowserSession {
                verified_at: login.created_at,
                login,
                revoked: CancellationToken::new(),
            },
        );
        Some(id)
    }

    pub fn restore_remembered_devices(
        &mut self,
        store: mh_store::Store,
        stable_pairing_token: bool,
    ) -> Result<(), mh_store::StoreError> {
        let scope = if stable_pairing_token {
            devices::digest(&self.token)
        } else {
            "ephemeral-pairing".to_owned()
        };
        let saved = store.restore_device_logins(&scope, now())?;
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|e| mh_store::StoreError::Conflict(e.to_string()))?;
        sessions.extend(saved.into_iter().map(|(hash, login)| {
            (
                hash,
                BrowserSession {
                    verified_at: 0,
                    login,
                    revoked: CancellationToken::new(),
                },
            )
        }));
        self.remembered = Some((store, scope));
        Ok(())
    }

    pub fn configure_login_proxies(&mut self, ranges: &str) -> Result<(), ipnet::AddrParseError> {
        self.throttle.trusted_proxies = ranges
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        Ok(())
    }

    pub(crate) fn mark_verified(&self, access: &SessionAccess) -> Result<(), StatusCode> {
        let Some(browser) = &access.0 else {
            return Ok(());
        };
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let session = sessions
            .values_mut()
            .find(|s| s.login.id == browser.id && s.login.expires_at > now())
            .ok_or(StatusCode::UNAUTHORIZED)?;
        session.verified_at = now();
        Ok(())
    }

    pub(crate) fn preview_login_active(&self, owner: &str, authority: &Authority) -> bool {
        owner == "bearer"
            || self.sessions.lock().is_ok_and(|sessions| {
                sessions.values().any(|s| {
                    s.login.id == owner
                        && s.login.expires_at > now()
                        && s.login.authority.eq_ignore_ascii_case(authority.as_str())
                })
            })
    }
}

pub(crate) fn cookie_values<'a>(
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
    use std::io::Read;
    let parent = dunce::canonicalize(path.parent().unwrap_or(Path::new(".")))?;
    let path = parent.join(
        path.file_name()
            .ok_or_else(|| io::Error::other("Missing token file name"))?,
    );
    let file = mh_core::scoped_file::open_read(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    let mut stored = String::new();
    file.take(259).read_to_string(&mut stored)?;
    let token = stored.trim_end_matches(['\r', '\n']);
    if stored.len() > 258 || !valid_pairing_token(token) {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) preview_port_ranges: Vec<crate::port_preview::PortRange>,
}

#[derive(Deserialize)]
pub struct AuthStatusQuery {
    view: Option<String>,
}

#[derive(Deserialize)]
pub struct AuthSessionRequest {
    pub token: String,
    #[serde(flatten)]
    device: DeviceOptions,
}

pub async fn auth_status(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<AuthStatusQuery>,
    req: Request,
) -> crate::routes::ApiResult<AuthStatusResponse> {
    let authenticated = state.auth.authenticated(&req);
    let workspace = if authenticated && query.view.as_deref() == Some("workspace") {
        Some(crate::routes::workspace_bootstrap(&state).await?)
    } else {
        None
    };
    Ok(Json(AuthStatusResponse {
        required: state.auth.required,
        remote: state.auth.workspace_root.is_some(),
        authenticated,
        workspace,
        preview_port_ranges: state
            .auth
            .port_preview
            .as_ref()
            .filter(|_| authenticated)
            .map_or_else(Vec::new, crate::port_preview::Config::ranges),
    }))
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
    let Some(authority) = authority_from(&uri, &request_headers) else {
        return forbidden_origin();
    };
    if !tokens_equal(&body.token, &state.auth.token) && !state.auth.redeem_launch_code(&body.token)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid access token" })),
        )
            .into_response();
    }
    issue_session(&state.auth, &authority, &request_headers, body.device)
}

pub(crate) fn issue_session(
    auth: &AuthConfig,
    authority: &Authority,
    request_headers: &header::HeaderMap,
    options: DeviceOptions,
) -> Response {
    // A trusted HTTPS reverse proxy can retain the browser's HTTPS Origin on a loopback backend.
    let secure = !local_authority(authority)
        || auth.tls
        || request_headers
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            .and_then(|origin| origin.parse::<Uri>().ok())
            .is_some_and(|origin| origin.scheme_str() == Some("https"));
    let remember = options.remember && auth.workspace_root.is_some() && secure;
    let expires = now()
        + if remember {
            REMEMBER_SECS
        } else {
            SESSION_LIFETIME_SECS
        };
    let login = options.login(authority, request_headers, remember, expires);
    let Some(session) = auth.new_session(login) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut cookie = format!(
        "{}={session}; Path=/api/; HttpOnly; SameSite=Strict{}",
        auth.cookie_name,
        if secure { "; Secure" } else { "" }
    );
    if remember {
        cookie.push_str(&format!("; Max-Age={REMEMBER_SECS}"));
    }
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
        let hash = devices::digest(value);
        if let Some(device) = sessions
            .get(&hash)
            .filter(|s| s.login.authority.eq_ignore_ascii_case(authority.as_str()))
            .map(|s| s.login.id.clone())
            && (state.switch.store.delete_job_push_device(&device).is_err()
                || devices::revoke(&state.auth, &mut sessions, &hash).is_err())
        {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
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
    if state.auth.workspace_root.is_some() && req.headers().contains_key(header::AUTHORIZATION) {
        if let Some(access) = state.auth.cookie_access(&req) {
            // A signed-in browser keeps its own expiry and revocation semantics.
            req.headers_mut().remove(header::AUTHORIZATION);
            req.extensions_mut().insert(access);
        } else if let Some(denied) = state.auth.throttle.check_bearer(&req, &state.auth) {
            return denied;
        }
    }
    let path = req.uri().path();
    if state.auth.workspace_root.is_some()
        && matches!(
            path,
            "/api/auth/status"
                | "/api/auth/session"
                | "/api/auth/passkey/login/start"
                | "/api/auth/passkey/login/finish"
        )
    {
        return state.auth.throttle.handle(req, next, &state.auth).await;
    }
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
    let proof = state.auth.workspace_root.is_some()
        && (path == "/api/auth/verify"
            || (req.method() == axum::http::Method::DELETE
                && path.starts_with("/api/auth/passkeys/")));
    if let Some(access) = req
        .extensions()
        .get::<SessionAccess>()
        .cloned()
        .or_else(|| state.auth.access(&req))
    {
        req.extensions_mut().insert(access);
        if proof {
            return state.auth.throttle.handle(req, next, &state.auth).await;
        }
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
    let cache_control = match req.uri().path() {
        crate::diagnostics::PATH => Some("no-store"),
        path if path.starts_with("/api/") || path == "/" => Some("private, no-store"),
        _ => None,
    };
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
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert(header::HeaderValue::from_static("SAMEORIGIN"));
    if let Some(cache_control) = cache_control {
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static(cache_control),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_launch_code_only_pairs_once_and_cannot_authorize_requests() {
        let mut auth =
            AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None).unwrap();
        auth.required = true;
        let superseded = auth.issue_launch_code().unwrap();
        let code = auth.issue_launch_code().unwrap();
        let req = Request::builder()
            .header(header::AUTHORIZATION, format!("Bearer {code}"))
            .body(axum::body::Body::empty())
            .unwrap();
        assert!(!auth.authenticated(&req));
        assert!(!auth.redeem_launch_code(&superseded));
        assert!(auth.clone().redeem_launch_code(&code));
        assert!(!auth.redeem_launch_code(&code));

        let expired = auth.issue_launch_code().unwrap();
        auth.launch_code.lock().unwrap().as_mut().unwrap().expires = std::time::Instant::now();
        assert!(!auth.redeem_launch_code(&expired));
    }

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
        let cookie = config
            .new_session(DeviceOptions::default().login(
                &host,
                &header::HeaderMap::new(),
                false,
                expires,
            ))
            .unwrap();
        let request = Request::builder()
            .uri("/api/ws")
            .header(header::HOST, host.as_str())
            .header(header::COOKIE, format!("{}={cookie}", config.cookie_name))
            .body(axum::body::Body::empty())
            .unwrap();
        let access = config.access(&request).unwrap();
        assert_eq!(
            access.0.as_ref().map(|browser| browser.expires),
            Some(expires)
        );
        tokio::time::timeout(Duration::from_secs(3), access.expires())
            .await
            .unwrap();
        assert!(!config.authenticated(&request));
    }
}
