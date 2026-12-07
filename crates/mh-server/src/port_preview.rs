use std::{future::Future, net::SocketAddr, time::Duration};

use axum::{
    body::Body,
    extract::{Extension, Path, Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header, uri::Authority},
    response::{Html, IntoResponse, Response},
};
use futures_util::StreamExt;
use http_body_util::{BodyStream, StreamBody};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Deserialize;

use crate::{
    AppState,
    auth::{SessionAccess, authority_from},
    web_preview,
};

mod rewrite;

#[derive(Clone)]
pub(crate) struct Config {
    ports: Vec<u16>,
}

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
pub struct PortRange {
    start: u16,
    end: u16,
}

impl Config {
    pub(crate) fn from_env(app: u16, bridge: u16) -> Result<Option<Self>, &'static str> {
        let ports = std::env::var("MH_PORT_PREVIEW_PORTS").unwrap_or_default();
        let published = std::env::var("MH_REMOTE_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(4411);
        Self::parse(&ports, [app, bridge, published])
    }

    fn parse(ports: &str, internal: [u16; 3]) -> Result<Option<Self>, &'static str> {
        if ports.trim().is_empty() {
            return Ok(None);
        }
        let mut allowed = vec![false; usize::from(u16::MAX) + 1];
        const INVALID: &str = "MH_PORT_PREVIEW_PORTS must list port numbers and inclusive ranges, such as 5173,8000-8010.";
        for spec in ports.split(',') {
            let (start, end) = spec.split_once('-').unwrap_or((spec, spec));
            let start: u16 = start.trim().parse().map_err(|_| INVALID)?;
            let end: u16 = end.trim().parse().map_err(|_| INVALID)?;
            if start == 0 || start > end {
                return Err(INVALID);
            }
            allowed[usize::from(start)..=usize::from(end)].fill(true);
        }
        allowed[..1024].fill(false);
        for port in [4410, 4411].into_iter().chain(internal) {
            allowed[usize::from(port)] = false;
        }
        let ports = (1024..=u16::MAX)
            .filter(|port| allowed[usize::from(*port)])
            .collect();
        Ok(Some(Self { ports }))
    }

    pub(crate) fn ranges(&self) -> Vec<PortRange> {
        self.ports
            .chunk_by(|previous, next| previous.checked_add(1) == Some(*next))
            .map(|range| PortRange {
                start: range[0],
                end: range[range.len() - 1],
            })
            .collect()
    }

    pub(crate) fn environment(&self) -> String {
        self.ports
            .chunk_by(|previous, next| previous.checked_add(1) == Some(*next))
            .map(|range| match range {
                [port] => port.to_string(),
                _ => format!("{}-{}", range[0], range[range.len() - 1]),
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn allows(&self, port: u16) -> bool {
        self.ports.binary_search(&port).is_ok()
    }
}

#[derive(Deserialize)]
pub struct OpenPreview {
    path: Option<String>,
    #[serde(default)]
    embedded: bool,
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum EmbeddedPreview {
    Ready { src: String, expires_at: u64 },
    Stopped,
    Disabled,
    Inactive,
    Invalid,
}

fn embedded_response(status: EmbeddedPreview) -> Response {
    private(axum::Json(status).into_response())
}

pub async fn open(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Path((id, port)): Path<(String, u16)>,
    Query(query): Query<OpenPreview>,
    request: Request,
) -> Response {
    if !allowed(&state, port) {
        if query.embedded {
            return embedded_response(EmbeddedPreview::Disabled);
        }
        return unavailable();
    }
    if !session_open(&state, &id) {
        if query.embedded {
            return embedded_response(EmbeddedPreview::Inactive);
        }
        return unavailable();
    }
    let Some(authority) = authority_from(request.uri(), request.headers()) else {
        return unavailable();
    };
    let target = query.path.as_deref().unwrap_or("/");
    let path = target.split_once('#').map_or(target, |(path, _)| path);
    if !path.starts_with('/')
        || path.starts_with("//")
        || !rewrite::safe_path(target)
        || target.contains('\\')
        || target.chars().any(char::is_control)
        || target.len() > 4096
        || path.parse::<axum::http::uri::PathAndQuery>().is_err()
    {
        if query.embedded {
            return embedded_response(EmbeddedPreview::Invalid);
        }
        return unavailable();
    }
    if query.embedded {
        // Probe only TCP. The iframe remains the only HTTP request to the demo.
        let connected = tokio::select! {
            () = login.clone().expires() => return private(StatusCode::UNAUTHORIZED.into_response()),
            result = tokio::time::timeout(Duration::from_secs(2), connect_loopback(port)) =>
                result.is_ok_and(|result| result.is_ok()),
        };
        if !session_open(&state, &id) {
            return embedded_response(EmbeddedPreview::Inactive);
        }
        if !connected {
            // A normal JSON status survives reverse proxies that substitute
            // their own HTML for a raw 502 response.
            return embedded_response(EmbeddedPreview::Stopped);
        }
        let (grant, expires) = web_preview::issue_with_expiry(
            &format!("port:{port}"),
            &id,
            authority.as_str(),
            &login,
        );
        return embedded_response(EmbeddedPreview::Ready {
            src: format!("/port-preview/{port}/{grant}{target}"),
            expires_at: expires.saturating_mul(1_000),
        });
    }
    let grant = web_preview::issue(&format!("port:{port}"), &id, authority.as_str(), &login);
    let src = format!("/port-preview/{port}/{grant}{target}");
    let src = src
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut response = Html(format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Port {port} preview</title><style>html,body{{margin:0;height:100%;overflow:hidden}}iframe{{height:100%;width:100%;border:0}}</style></head><body><iframe title="Demo on port {port}" sandbox="allow-scripts allow-forms" referrerpolicy="no-referrer" src="{src}"></iframe></body></html>"#
    )).into_response();
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; style-src 'unsafe-inline'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'",
    ));
    private(response)
}

#[derive(Deserialize)]
pub struct ForwardPath {
    port: u16,
    grant: String,
}

pub async fn forward(
    State(state): State<AppState>,
    Path(path): Path<ForwardPath>,
    mut request: Request,
) -> Response {
    if !allowed(&state, path.port) {
        return unavailable();
    }
    let Some(authority) = authority_from(request.uri(), request.headers()) else {
        return unavailable();
    };
    if !grant_active(&state, path.port, &authority, &path.grant) {
        return private(
            (
                StatusCode::UNAUTHORIZED,
                "Open this preview from a signed-in Meta-Harness chat.",
            )
                .into_response(),
        );
    }
    if request.headers().contains_key("service-worker")
        || request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| origin != "null")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        let mut response = StatusCode::NO_CONTENT.into_response();
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"),
        );
        if let Some(headers) = request
            .headers()
            .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        {
            response
                .headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_HEADERS, headers.clone());
        }
        return sandboxed(response);
    }
    let prefix = format!("/port-preview/{}/{}", path.port, path.grant);
    let Some(upstream) = request
        .uri()
        .path_and_query()
        .and_then(|value| value.as_str().strip_prefix(&prefix))
        .filter(|rest| rest.starts_with('/') && !rest.starts_with("//"))
        .and_then(|value| value.parse::<Uri>().ok())
    else {
        return unavailable();
    };
    *request.uri_mut() = upstream;
    proxy(state, request, path, authority, prefix).await
}

fn allowed(state: &AppState, port: u16) -> bool {
    state
        .auth
        .port_preview
        .as_ref()
        .is_some_and(|config| config.allows(port))
}

fn grant_active(state: &AppState, port: u16, authority: &Authority, grant: &str) -> bool {
    web_preview::verify(&format!("port:{port}"), authority.as_str(), grant).is_some_and(
        |(owner, id)| session_open(state, &id) && state.auth.preview_login_active(owner, authority),
    )
}

async fn wait_for_grant_end(state: AppState, port: u16, authority: Authority, grant: String) {
    while grant_active(&state, port, &authority, &grant) {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

fn stop_body_when(body: Body, stop: impl Future<Output = ()> + Send + 'static) -> Body {
    Body::new(StreamBody::new(BodyStream::new(body).take_until(stop)))
}

fn session_open(state: &AppState, id: &str) -> bool {
    state
        .switch
        .store
        .get_session(id)
        .is_ok_and(|session| session.archived_at.is_none())
}

fn unavailable() -> Response {
    private(
        (
            StatusCode::NOT_FOUND,
            "Port preview unavailable. Open an allowed port from an active Meta-Harness chat.",
        )
            .into_response(),
    )
}

fn private(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn sandboxed(mut response: Response) -> Response {
    let headers = response.headers_mut();
    // A directly opened preview document must be opaque as well as the one in our iframe.
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox allow-scripts allow-forms; frame-ancestors 'self'"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("null"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("cross-origin"),
    );
    private(response)
}

async fn connect_loopback(port: u16) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    match tokio::net::TcpStream::connect(address).await {
        Ok(stream) => Ok((stream, address)),
        Err(_) => {
            let fallback = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port));
            let stream = tokio::net::TcpStream::connect(fallback).await?;
            Ok((stream, fallback))
        }
    }
}

async fn proxy(
    state: AppState,
    mut request: Request,
    path: ForwardPath,
    authority: Authority,
    prefix: String,
) -> Response {
    if request.method() == Method::CONNECT || request.method() == Method::TRACE {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let port = path.port;
    let websocket = request
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let incoming = websocket.then(|| hyper::upgrade::on(&mut request));
    let has_origin = request.headers().contains_key(header::ORIGIN);
    let head = *request.method() == Method::HEAD;
    scrub(request.headers_mut(), websocket);
    request.headers_mut().insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    *request.version_mut() = axum::http::Version::HTTP_11;
    let send = async {
        let (stream, address) = connect_loopback(port).await.map_err(|error| {
            (
                "Could not connect to the demo on this loopback port.",
                error,
            )
        })?;
        if let Ok(value) = HeaderValue::from_str(&address.to_string()) {
            request.headers_mut().insert(header::HOST, value);
        }
        if has_origin && let Ok(value) = HeaderValue::from_str(&format!("http://{address}")) {
            request.headers_mut().insert(header::ORIGIN, value);
        }
        let (mut sender, connection) =
            http1::handshake(TokioIo::new(stream))
                .await
                .map_err(|error| {
                    (
                        "The demo server did not complete the HTTP connection.",
                        std::io::Error::other(error),
                    )
                })?;
        tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        sender
            .send_request(request)
            .await
            .map_err(|error| ("The demo server accepted the connection but did not send a valid HTTP response. Check the demo logs.", std::io::Error::other(error)))
    };
    let mut response = match tokio::time::timeout(Duration::from_secs(15), send).await {
        Ok(Ok(response)) => response,
        Ok(Err((message, error))) => {
            tracing::debug!(port, %error, "Demo preview upstream failed");
            return upstream_error(message);
        }
        Err(_) => {
            return upstream_error(
                "The demo did not respond on this loopback port within 15 seconds.",
            );
        }
    };
    let upgraded = response.status() == StatusCode::SWITCHING_PROTOCOLS;
    if upgraded {
        let Some(incoming) = incoming else {
            return unavailable();
        };
        let outgoing = hyper::upgrade::on(&mut response);
        let grant_end =
            wait_for_grant_end(state.clone(), port, authority.clone(), path.grant.clone());
        tokio::spawn(async move {
            let (Ok(incoming), Ok(outgoing)) = tokio::join!(incoming, outgoing) else {
                return;
            };
            let (mut incoming, mut outgoing) = (TokioIo::new(incoming), TokioIo::new(outgoing));
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing) => {},
                _ = grant_end => {},
            }
        });
    }
    scrub(response.headers_mut(), upgraded);
    let headers = response.headers_mut();
    if let Some(location) = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
    {
        if !rewrite::safe_path(location) {
            return unavailable();
        }
        if let Some(location) = rewrite::resource_url(location, port, &prefix)
            && let Ok(value) = HeaderValue::from_str(&location)
        {
            headers.insert(header::LOCATION, value);
        } else if rewrite::absolute_url(location).is_some_and(|url| rewrite::loopback(&url)) {
            return unavailable();
        }
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let (mut parts, body) = response.into_parts();
    let body = Body::new(body);
    if head || upgraded {
        return sandboxed(Response::from_parts(parts, body));
    }
    let grant_end = wait_for_grant_end(state, port, authority, path.grant);
    if !rewrite::supported(&mime) {
        return sandboxed(Response::from_parts(parts, stop_body_when(body, grant_end)));
    }
    if parts.headers.contains_key(header::CONTENT_ENCODING) {
        return upstream_error(
            "The demo server must serve uncompressed HTML, CSS, and JavaScript for this preview.",
        );
    }
    let Ok(Ok(bytes)) = tokio::time::timeout(
        Duration::from_secs(15),
        axum::body::to_bytes(body, 16 * 1024 * 1024),
    )
    .await
    else {
        return upstream_error("The demo document could not be read within the preview limits.");
    };
    let Ok(rewritten) = rewrite::body(&String::from_utf8_lossy(&bytes), &mime, port, &prefix)
    else {
        return upstream_error("The demo document could not be adapted for its preview URL.");
    };
    for field in [
        header::CONTENT_LENGTH,
        header::ETAG,
        header::LAST_MODIFIED,
        header::CONTENT_RANGE,
    ] {
        parts.headers.remove(field);
    }
    if let Ok(content_type) = HeaderValue::from_str(&format!("{mime}; charset=utf-8")) {
        parts.headers.insert(header::CONTENT_TYPE, content_type);
    }
    sandboxed(Response::from_parts(
        parts,
        stop_body_when(Body::from(rewritten), grant_end),
    ))
}

fn upstream_error(message: &'static str) -> Response {
    sandboxed((StatusCode::BAD_GATEWAY, message).into_response())
}

fn scrub(headers: &mut HeaderMap, upgrade: bool) {
    let nominated: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in nominated {
        if !upgrade || name != header::UPGRADE {
            headers.remove(name);
        }
    }
    for name in [
        "host",
        "authorization",
        "cookie",
        "set-cookie",
        "connection",
        "proxy-authorization",
        "proxy-authenticate",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "access-control-allow-origin",
        "access-control-allow-credentials",
        "access-control-allow-headers",
        "access-control-allow-methods",
        // An upstream preview cannot change how browsers treat the workspace origin.
        "alt-svc",
        "clear-site-data",
        "nel",
        "report-to",
        "reporting-endpoints",
        "strict-transport-security",
        "refresh",
        "link",
        "x-frame-options",
        "service-worker-allowed",
    ] {
        headers.remove(name);
    }
    if upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    } else {
        headers.remove(header::UPGRADE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_body_stops_during_an_idle_stream_when_authorization_ends() {
        use axum::body::Bytes;

        let first =
            futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"first"))]);
        let idle = futures_util::stream::pending();
        let (end, revoked) = tokio::sync::oneshot::channel();
        let body = Body::from_stream(first.chain(idle));
        let mut stream = stop_body_when(body, async {
            let _ = revoked.await;
        })
        .into_data_stream();
        assert_eq!(stream.next().await.unwrap().unwrap(), "first");
        end.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), stream.next())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn proxy_requires_a_live_login_and_cannot_forward_reserved_ports() {
        use mh_core::{AppConfig, AppPaths, IsolationMode, PermissionPolicy};
        use mh_store::{Store, sessions::CreateSessionParams};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = upstream.local_addr().unwrap().port();
        let empty_reply = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let empty_reply_port = empty_reply.local_addr().unwrap().port();
        let empty_reply_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut stream, _) = empty_reply.accept().await.unwrap();
            let _ = stream.read(&mut [0; 2048]).await;
        });
        let asset_requests = Arc::new(AtomicUsize::new(0));
        let served_assets = Arc::clone(&asset_requests);
        let upstream_task = tokio::spawn(async move {
            axum::serve(
                upstream,
                axum::Router::new()
                    .route(
                        "/",
                        axum::routing::get(|| async {
                            (
                                [(header::SET_COOKIE, "upstream=fixture")],
                                Html(r#"<!doctype html><a href="/deep/asset">Asset</a>"#),
                            )
                        }),
                    )
                    .route(
                        "/deep/asset",
                        axum::routing::get(move |headers: HeaderMap| {
                            let served_assets = Arc::clone(&served_assets);
                            async move {
                                assert!(!headers.contains_key(header::AUTHORIZATION));
                                assert!(!headers.contains_key(header::COOKIE));
                                served_assets.fetch_add(1, Ordering::Relaxed);
                                "demo asset"
                            }
                        }),
                    )
                    .route(
                        "/socket",
                        axum::routing::get(|upgrade: axum::extract::WebSocketUpgrade| async move {
                            upgrade.on_upgrade(|mut socket| async move {
                                let _ = socket
                                    .send(axum::extract::ws::Message::Text("hot reload".into()))
                                    .await;
                            })
                        }),
                    ),
            )
            .await
            .unwrap();
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: temp.path().join("config"),
            data_dir: temp.path().join("data"),
            workspaces_dir: temp.path().join("workspaces"),
        };
        let store = Store::open_in_memory().unwrap();
        let session = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Demo".into(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: IsolationMode::SharedCwd,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let switch = mh_switch::SwitchEngine::new_with_paths(
            AppConfig::default(),
            store,
            mh_acp::AcpSupervisor::new(5),
            Arc::new(mh_acp::QuotaTracker::new()),
            std::env::current_exe().unwrap(),
            String::new(),
            String::new(),
            paths,
        );
        let secret = crate::auth::generate_random_hex_token();
        let mut auth =
            crate::auth::AuthConfig::for_listener(addr, true, Some(secret.clone())).unwrap();
        auth.workspace_root = Some(temp.path().to_owned());
        auth.port_preview = Config::parse(
            &format!("{port},{empty_reply_port},4410,{}", addr.port()),
            [addr.port(), 19090, 4411],
        )
        .unwrap();
        let state = AppState {
            switch,
            auth,
            harness_jobs: Default::default(),
            github: Default::default(),
            terminals: Default::default(),
        };
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::build_router(state))
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let root = format!("http://{addr}");
        let launch = format!(
            "{root}/api/sessions/{}/ports/{port}/open?path=%2Fdeep%2Fasset",
            session.id
        );
        assert_eq!(
            client.get(&launch).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let embedded = format!("{launch}&embedded=true");
        assert_eq!(
            client.get(&embedded).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("{root}/port-preview/{port}/invalid/deep/asset"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("{root}/port-preview/4410/invalid/"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );

        let paired = client
            .post(format!("{root}/api/auth/session"))
            .json(&serde_json::json!({"token": secret}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let paired_cookie = paired.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let embedded = client
            .get(embedded)
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let embedded_src = embedded["src"].as_str().unwrap();
        assert_eq!(embedded["status"], "ready");
        assert!(embedded["expires_at"].as_u64().is_some());
        assert_eq!(asset_requests.load(Ordering::Relaxed), 0);
        assert!(embedded_src.starts_with(&format!("/port-preview/{port}/")));
        let embedded_asset = format!("{root}{embedded_src}");
        assert_eq!(
            client
                .get(&embedded_asset)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "demo asset"
        );
        assert_eq!(asset_requests.load(Ordering::Relaxed), 1);
        let issued = client
            .get(&launch)
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(issued.status(), StatusCode::OK);
        let wrapper = issued.text().await.unwrap();
        assert!(wrapper.contains("sandbox=\"allow-scripts allow-forms\""));
        let (path, _) = wrapper
            .split_once("src=\"")
            .unwrap()
            .1
            .split_once('"')
            .unwrap();
        assert!(path.starts_with(&format!("/port-preview/{port}/")));
        let asset = format!("{root}{path}");
        let response = client
            .get(&asset)
            .header(header::ORIGIN, "null")
            .header(header::COOKIE, paired_cookie)
            .header(header::AUTHORIZATION, "Bearer fixture-only")
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "null"
        );
        assert!(
            response.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .starts_with("sandbox ")
        );
        assert_eq!(response.text().await.unwrap(), "demo asset");
        assert_eq!(
            client
                .get(&asset)
                .header(header::ORIGIN, "https://elsewhere.example")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        let prefix = path.strip_suffix("/deep/asset").unwrap();
        assert_eq!(
            client
                .get(format!("{root}{prefix}/missing"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let document = client.get(format!("{root}{prefix}/")).send().await.unwrap();
        assert_eq!(document.status(), StatusCode::OK);
        assert!(!document.headers().contains_key(header::SET_COOKIE));
        assert!(
            document
                .text()
                .await
                .unwrap()
                .contains(&format!("{prefix}/deep/asset"))
        );

        let mut upgrade = format!("ws://{addr}{prefix}/socket")
            .into_client_request()
            .unwrap();
        upgrade
            .headers_mut()
            .insert(header::ORIGIN, "null".parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::connect_async(upgrade).await.unwrap();
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(message.to_text().unwrap(), "hot reload");
        let empty_launch = format!(
            "{root}/api/sessions/{}/ports/{empty_reply_port}/open",
            session.id
        );
        let wrapper = client
            .get(empty_launch)
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let empty_path = wrapper
            .split_once("src=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let empty = client
            .get(format!("{root}{empty_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(empty.status(), StatusCode::BAD_GATEWAY);
        assert!(
            empty
                .text()
                .await
                .unwrap()
                .contains("accepted the connection")
        );
        empty_reply_task.await.unwrap();
        upstream_task.abort();
        upstream_task.await.unwrap_err();
        let embedded_url = format!("{launch}&embedded=true");
        let stopped = client
            .get(&embedded_url)
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(stopped.status(), StatusCode::OK);
        assert_eq!(
            stopped.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert_eq!(
            stopped.json::<serde_json::Value>().await.unwrap(),
            serde_json::json!({"status":"stopped"})
        );
        assert_eq!(
            client.get(&asset).send().await.unwrap().status(),
            StatusCode::BAD_GATEWAY
        );

        let restarted = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
        let restarted = tokio::spawn(async move {
            axum::serve(
                restarted,
                axum::Router::new().route(
                    "/deep/asset",
                    axum::routing::get(|| async { "restarted demo" }),
                ),
            )
            .await
            .unwrap();
        });
        let retry = client
            .get(&embedded_url)
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(retry["status"], "ready");
        assert_eq!(
            client
                .get(format!("{root}{}", retry["src"].as_str().unwrap()))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "restarted demo"
        );
        let disabled = client
            .get(format!(
                "{root}/api/sessions/{}/ports/4410/open?embedded=true",
                session.id
            ))
            .header(header::COOKIE, paired_cookie)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(disabled, serde_json::json!({"status":"disabled"}));
        assert!(
            client
                .post(format!("{root}/api/auth/logout"))
                .header(header::COOKIE, paired_cookie)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert_eq!(
            client.get(&asset).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client.get(embedded_asset).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        restarted.abort();
        server.abort();
    }

    #[tokio::test]
    async fn preview_availability_can_connect_to_an_ipv6_only_demo() {
        let listener = match tokio::net::TcpListener::bind(("::1", 0)).await {
            Ok(listener) => listener,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
                ) =>
            {
                return;
            }
            Err(error) => panic!("could not set up IPv6 test loopback: {error}"),
        };
        let address = listener.local_addr().unwrap();
        let (_client, connected) = connect_loopback(address.port()).await.unwrap();
        assert_eq!(connected, address);
    }

    #[test]
    fn inclusive_ranges_remove_protected_ports_and_combine_overlaps() {
        let config = Config::parse(
            " 80,4409-4412,8887-8890, 8890-8892,9999,32323",
            [8888, 32323, 8891],
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.ports, vec![4409, 4412, 8887, 8889, 8890, 8892, 9999]);
        assert_eq!(config.environment(), "4409,4412,8887,8889-8890,8892,9999");
        assert_eq!(
            serde_json::to_value(config.ranges()).unwrap(),
            serde_json::json!([
                serde_json::json!({"start": 4409, "end": 4409}),
                serde_json::json!({"start": 4412, "end": 4412}),
                serde_json::json!({"start": 8887, "end": 8887}),
                serde_json::json!({"start": 8889, "end": 8890}),
                serde_json::json!({"start": 8892, "end": 8892}),
                serde_json::json!({"start": 9999, "end": 9999}),
            ])
        );
        assert!(Config::parse("9001-9000", [1, 2, 3]).is_err());
        assert!(Config::parse("70000", [1, 2, 3]).is_err());
        assert!(Config::parse(" ", [1, 2, 3]).unwrap().is_none());
    }
}
