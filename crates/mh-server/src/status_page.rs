use std::{
    collections::HashMap,
    io::{Cursor, Write},
    sync::LazyLock,
};

use axum::{
    Extension, Json,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use lol_html::{RewriteStrSettings, element, html_content::ContentType, rewrite_str};
use mh_core::status_page::{MonitorConfig, StatusRevision};
use mh_switch::{SwitchEngine, SwitchError, status_mime};
use regex::{Captures, Regex};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::{SessionAccess, authority_from},
    routes::{ApiResult, err_resp},
    web_preview,
};

#[derive(Deserialize)]
pub struct RevisionQuery {
    revision: Option<u64>,
}

fn error(error: SwitchError) -> (StatusCode, Json<Value>) {
    match error {
        SwitchError::NotFound(_) | SwitchError::Store(mh_store::StoreError::NotFound(_)) => {
            err_resp(StatusCode::NOT_FOUND, error.to_string())
        }
        SwitchError::Validation(_) => err_resp(StatusCode::BAD_REQUEST, error.to_string()),
        _ => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

pub async fn get_monitor(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    Ok(Json(json!(
        state.switch.monitor_state(&id).await.map_err(error)?
    )))
}

pub async fn put_monitor(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(config): Json<MonitorConfig>,
) -> ApiResult<Value> {
    Ok(Json(json!(
        state
            .switch
            .configure_monitor(&id, config)
            .await
            .map_err(error)?
    )))
}

pub async fn refresh(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    state.switch.refresh_monitor(&id).await.map_err(error)?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn revisions(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    state
        .switch
        .store
        .get_session(&id)
        .map_err(SwitchError::from)
        .map_err(error)?;
    let revisions = state
        .switch
        .store
        .status_revisions(&id)
        .map_err(SwitchError::from)
        .map_err(error)?;
    Ok(Json(json!({ "revisions": revisions })))
}

fn find_revision(
    engine: &SwitchEngine,
    id: &str,
    number: Option<u64>,
) -> Result<StatusRevision, SwitchError> {
    engine.store.get_session(id)?;
    engine
        .store
        .status_revision(id, number)?
        .ok_or_else(|| SwitchError::NotFound("Status-page revision not found.".into()))
}

pub async fn open(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Path(id): Path<String>,
    Query(query): Query<RevisionQuery>,
    request: Request,
) -> ApiResult<Value> {
    let revision = find_revision(&state.switch, &id, query.revision).map_err(error)?;
    let authority = authority_from(request.uri(), request.headers()).ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "The preview authority is unavailable.",
        )
    })?;
    let (grant, expires_at) = web_preview::issue_with_expiry(
        &format!("status:{id}"),
        &revision.revision.to_string(),
        authority.as_str(),
        &login,
    );
    Ok(Json(json!({
        "src": format!("/status-preview/{id}/{grant}/index.html"),
        "revision": revision.revision,
        "expires_at": expires_at * 1000,
    })))
}

pub async fn read(
    State(state): State<AppState>,
    Path((id, grant, path)): Path<(String, String, String)>,
    headers: HeaderMap,
    uri: Uri,
    method: Method,
) -> Response {
    let Some(authority) = authority_from(&uri, &headers) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some((owner, revision)) =
        web_preview::verify(&format!("status:{id}"), authority.as_str(), &grant)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(revision) = revision
        .parse::<u64>()
        .ok()
        .filter(|_| state.auth.preview_login_active(owner, &authority))
        .and_then(|revision| find_revision(&state.switch, &id, Some(revision)).ok())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(mime) = status_mime(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(bytes) = state.switch.status_file(&id, &revision, &path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // An opaque preview can load files only from this signed revision.
    let allow = format!(
        "http://{authority}/status-preview/{id}/{grant}/ https://{authority}/status-preview/{id}/{grant}/"
    );
    let policy = if mime.starts_with("text/html") {
        format!(
            "sandbox allow-scripts; default-src 'none'; script-src {allow} 'unsafe-inline'; style-src {allow} 'unsafe-inline'; img-src {allow} data:; font-src {allow} data:; connect-src 'none'; form-action 'none'; frame-src 'none'; base-uri 'none'; frame-ancestors 'self'"
        )
    } else {
        "sandbox; default-src 'none'; base-uri 'none'; frame-ancestors 'self'".to_owned()
    };
    let length = bytes.len().to_string();
    let bytes = if method == Method::HEAD {
        Vec::new()
    } else {
        bytes
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, policy.as_str()),
            (header::CONTENT_LENGTH, length.as_str()),
        ],
        bytes,
    )
        .into_response();
    if headers
        .get(header::ORIGIN)
        .is_some_and(|value| value == "null")
    {
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            header::HeaderValue::from_static("null"),
        );
    }
    response
}

pub async fn export(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<RevisionQuery>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let revision = find_revision(&state.switch, &id, query.revision).map_err(error)?;
    let name = format!("status-{}-rev-{}", id, revision.revision);
    let (bytes, mime, extension) = tokio::task::spawn_blocking(move || {
        let files = revision
            .files
            .iter()
            .map(|file| {
                Ok((
                    file.path.as_str(),
                    state.switch.status_file(&id, &revision, &file.path)?,
                ))
            })
            .collect::<Result<HashMap<_, _>, SwitchError>>()?;
        if revision.files.iter().any(|file| file.binary) {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for entry in &revision.files {
                zip.start_file(&entry.path, zip::write::SimpleFileOptions::default())
                    .map_err(std::io::Error::other)?;
                zip.write_all(&files[entry.path.as_str()])?;
            }
            return Ok((
                zip.finish().map_err(std::io::Error::other)?.into_inner(),
                "application/zip",
                "zip",
            ));
        }
        Ok((
            inline_html(&files)?.into_bytes(),
            "text/html; charset=utf-8",
            "html",
        ))
    })
    .await
    .map_err(|cause| error(std::io::Error::other(cause).into()))?
    .map_err(error)?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{name}.{extension}\""),
            ),
        ],
        bytes,
    )
        .into_response())
}

fn local_path(base: &str, target: &str) -> Option<String> {
    let target = target.trim().split(['?', '#']).next()?;
    if target.starts_with('/') || target.is_empty() || target.contains(':') {
        return None;
    }
    let mut parts: Vec<_> = base
        .rsplit_once('/')
        .map(|(directory, _)| directory.split('/').collect())
        .unwrap_or_default();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    mh_switch::status_path(&path).ok()?;
    Some(path)
}

fn inline_html(files: &HashMap<&str, Vec<u8>>) -> Result<String, SwitchError> {
    let content = |path: &str| {
        files
            .get(path)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    };
    let index = content("index.html")
        .ok_or_else(|| SwitchError::Validation("Status page has no index.html.".into()))?;
    let policy = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline' data:; img-src data:; font-src data:; form-action 'none'; base-uri 'none'">"#;
    let rewritten = rewrite_str(
        index,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("head", |element| {
                element.prepend(policy, ContentType::Html);
                Ok(())
            }))
            .append_element_content_handler(element!(
                "base, meta[http-equiv=refresh i]",
                |element| {
                    element.remove();
                    Ok(())
                }
            ))
            .append_element_content_handler(element!("link[rel=stylesheet][href]", |element| {
                if let Some(path) = element
                    .get_attribute("href")
                    .and_then(|href| local_path("", &href))
                    && let Some(style) = content(&path)
                {
                    let style = inline_css(files, &path, style, 0);
                    let data = STANDARD.encode(style);
                    element.set_attribute(
                        "href",
                        &format!("data:text/css;charset=utf-8;base64,{data}"),
                    )?;
                }
                Ok(())
            }))
            .append_element_content_handler(element!("script[src]", |element| {
                if let Some(path) = element
                    .get_attribute("src")
                    .and_then(|src| local_path("", &src))
                    && let Some(script) = content(&path)
                {
                    element.set_attribute(
                        "src",
                        &format!(
                            "data:application/javascript;charset=utf-8;base64,{}",
                            STANDARD.encode(script)
                        ),
                    )?;
                    element.remove_attribute("integrity");
                }
                Ok(())
            }))
            .append_element_content_handler(element!(
                "img[src], source[src], image[href], link[rel=icon][href]",
                |element| {
                    for attribute in ["src", "href"] {
                        if let Some(path) = element
                            .get_attribute(attribute)
                            .and_then(|value| local_path("", &value))
                            && let Some(bytes) = files.get(path.as_str())
                            && let Some(mime) = status_mime(&path)
                        {
                            element.set_attribute(
                                attribute,
                                &format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
                            )?;
                        }
                    }
                    Ok(())
                }
            )),
    )
    .map_err(std::io::Error::other)?;
    if rewritten.contains(policy) {
        Ok(rewritten)
    } else {
        // Fragments have an implicit head, which the streaming rewriter does not visit.
        Ok(format!("<!doctype html>{policy}{rewritten}"))
    }
}

fn inline_css(files: &HashMap<&str, Vec<u8>>, base: &str, css: &str, depth: u8) -> String {
    static ASSET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)url\(\s*["']?([^"')\s]+)["']?\s*\)|(@import\s+)["']([^"']+)["']"#)
            .unwrap()
    });
    if depth > 6 {
        return String::new();
    }
    ASSET
        .replace_all(css, |captures: &Captures<'_>| {
            let url = captures
                .get(1)
                .or_else(|| captures.get(3))
                .map_or("", |item| item.as_str());
            let data = local_path(base, url).and_then(|path| {
                let mime = status_mime(&path)?;
                let bytes = files.get(path.as_str())?;
                let encoded = if mime.starts_with("text/css") {
                    STANDARD.encode(inline_css(
                        files,
                        &path,
                        std::str::from_utf8(bytes).ok()?,
                        depth + 1,
                    ))
                } else {
                    STANDARD.encode(bytes)
                };
                Some(format!("data:{mime};base64,{encoded}"))
            });
            data.map_or_else(
                || captures[0].to_owned(),
                |data| {
                    let prefix = captures.get(2).map_or("", |item| item.as_str());
                    format!("{prefix}url(\"{data}\")")
                },
            )
        })
        .into_owned()
}
