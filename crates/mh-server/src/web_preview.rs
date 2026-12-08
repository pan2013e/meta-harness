use std::{
    path::Path as FilePath,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{Path, State},
    http::{Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use ring::hmac;

use crate::{
    AppState,
    auth::generate_random_hex_token,
    routes::{FileAccess, read_session_worktree_file},
};

const VALID_FOR_SECS: u64 = 30 * 60;
pub(crate) const GRANT_HEADER: &str = "x-meta-harness-preview";

pub(crate) fn issue(
    session_id: &str,
    entry: &str,
    host: &str,
    login: &crate::auth::SessionAccess,
) -> String {
    issue_with_expiry(session_id, entry, host, login).0
}

pub(crate) fn issue_with_expiry(
    session_id: &str,
    entry: &str,
    host: &str,
    login: &crate::auth::SessionAccess,
) -> (String, u64) {
    let expires = login.until(now() + VALID_FOR_SECS);
    (
        sign(session_id, entry, host, login.binding(), expires),
        expires,
    )
}

fn sign(session_id: &str, entry: &str, host: &str, owner: &str, expires: u64) -> String {
    let entry = hex::encode(entry.as_bytes());
    let tag = hmac::sign(
        key(),
        &signed_value(session_id, host, owner, expires, &entry),
    );
    format!("{expires}.{owner}.{entry}.{}", hex::encode(tag.as_ref()))
}

pub async fn read(
    State(state): State<AppState>,
    Path((session_id, token, file)): Path<(String, String, String)>,
    request_headers: header::HeaderMap,
    uri: Uri,
    method: Method,
) -> Response {
    let entry = crate::auth::authority_from(&uri, &request_headers).and_then(|authority| {
        let (owner, entry) = verify(&session_id, authority.as_str(), &token)?;
        state
            .auth
            .preview_login_active(owner, &authority)
            .then_some(entry)
    });
    let Some(entry) = entry else {
        return (StatusCode::NOT_FOUND, "Preview expired. Reopen the file.").into_response();
    };

    let mut response = read_session_worktree_file(
        &state,
        &session_id,
        &file,
        FileAccess::SharedPreview { entry: &entry },
        method,
    )
    .await;
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    // The opaque preview origin needs CORS for local ES modules and fonts.
    if request_headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin == "null")
    {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            header::HeaderValue::from_static("null"),
        );
    }
    response
}

pub(crate) fn permits_file(entry: &FilePath, file: &FilePath, mime: &str) -> bool {
    if file == entry && mime.starts_with("text/html") {
        return true;
    }
    if file
        .components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    {
        return false;
    }
    if !entry
        .parent()
        .is_some_and(|directory| file.starts_with(directory))
    {
        return false;
    }
    if mime.starts_with("text/html") {
        return true;
    }
    [
        "text/css",
        "application/javascript",
        "image/",
        "font/",
        "audio/",
        "video/",
        "application/wasm",
    ]
    .iter()
    .any(|prefix| mime.starts_with(prefix))
}

pub(crate) fn verify<'a>(
    session_id: &str,
    host: &str,
    token: &'a str,
) -> Option<(&'a str, String)> {
    let (expiry, rest) = token.split_once('.')?;
    let (owner, rest) = rest.split_once('.')?;
    let (entry, tag) = rest.split_once('.')?;
    let expires = expiry.parse::<u64>().ok()?;
    if expires <= now()
        || owner.len() > 40
        || tag.len() != 64
        || entry.is_empty()
        || entry.len() > 8192
    {
        return None;
    }
    let signature = hex::decode(tag).ok()?;
    hmac::verify(
        key(),
        &signed_value(session_id, host, owner, expires, entry),
        &signature,
    )
    .ok()?;
    Some((owner, String::from_utf8(hex::decode(entry).ok()?).ok()?))
}

fn signed_value(session_id: &str, host: &str, owner: &str, expires: u64, entry: &str) -> Vec<u8> {
    format!(
        "{session_id}\n{}\n{owner}\n{expires}\n{entry}",
        host.to_ascii_lowercase()
    )
    .into_bytes()
}

fn key() -> &'static hmac::Key {
    static KEY: OnceLock<hmac::Key> = OnceLock::new();
    KEY.get_or_init(|| hmac::Key::new(hmac::HMAC_SHA256, generate_random_hex_token().as_bytes()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_grant_is_bound_to_the_session_and_expiry() {
        let host = "workspace.example";
        let grant = sign(
            "s_first",
            "site/index.html",
            host,
            "browser-id",
            now() + VALID_FOR_SECS,
        );
        assert_eq!(
            verify("s_first", host, &grant),
            Some(("browser-id", "site/index.html".into()))
        );
        assert!(verify("s_other", host, &grant).is_none());
        assert!(verify("s_first", "other.example", &grant).is_none());
        let expired = sign(
            "s_first",
            "site/index.html",
            host,
            "browser-id",
            now().saturating_sub(1),
        );
        assert!(verify("s_first", host, &expired).is_none());
    }

    #[test]
    fn preview_scope_keeps_static_assets_and_excludes_private_files() {
        let entry = FilePath::new("site/index.html");
        for (path, mime, allowed) in [
            ("site/index.html", "text/html", true),
            ("site/about.html", "text/html", true),
            ("site/styles/site.css", "text/css", true),
            ("styles/site.css", "text/css", false),
            ("private/notes.html", "text/html", false),
            (".private/config.js", "application/javascript", false),
            (".env", "application/octet-stream", false),
            ("site/settings.json", "application/json", false),
        ] {
            assert_eq!(permits_file(entry, FilePath::new(path), mime), allowed);
        }
    }
}
