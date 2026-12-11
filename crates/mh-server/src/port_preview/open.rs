use axum::{
    extract::{Extension, Path, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::time::Duration;

use super::{allowed, connect_loopback, private, rewrite, session_open, unavailable};
use crate::{
    AppState,
    auth::{SessionAccess, authority_from},
    web_preview,
};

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
