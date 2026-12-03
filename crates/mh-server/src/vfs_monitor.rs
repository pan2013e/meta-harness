use std::{io, net::IpAddr, time::Duration};

use axum::{
    Json,
    extract::Path,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

#[derive(Deserialize)]
pub(crate) struct MonitorRequest {
    since: String,
}

pub(crate) async fn query(
    Path(mount): Path<String>,
    headers: HeaderMap,
    Json(request): Json<MonitorRequest>,
) -> Response {
    if headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match token
        .and_then(|token| mh_acp::virtual_worktrees::monitor_query(&mount, token, &request.since))
    {
        Some(bytes) => {
            ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response()
        }
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

pub async fn run(base: &str, mount: &str, version: u8, since: &str) -> io::Result<()> {
    if version != 2 || mount.len() != 32 || !mount.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid fsmonitor query.",
        ));
    }
    let mut url = reqwest::Url::parse(base).map_err(io::Error::other)?;
    if url.scheme() != "http"
        || url.path() != "/internal/vfs"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.host_str().is_some_and(|value| {
            value
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The fsmonitor listener must be on loopback.",
        ));
    }
    url.set_path(&format!("/internal/vfs/{mount}"));
    let token = std::env::var("MH_VFS_MONITOR_TOKEN").map_err(io::Error::other)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(io::Error::other)?;
    let response = client
        .post(url)
        .bearer_auth(token)
        .json(&serde_json::json!({"since":since}))
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?;
    let body = response.bytes().await.map_err(io::Error::other)?;
    let mut output = tokio::io::stdout();
    output.write_all(&body).await?;
    output.flush().await
}
