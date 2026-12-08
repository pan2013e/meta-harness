use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header, uri::Authority},
};
use mh_store::DeviceLogin;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AuthConfig, BrowserSession, cookie_values, now, request_authority};
use crate::AppState;

pub(super) fn digest(value: &str) -> String {
    hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        value.as_bytes(),
    ))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct DeviceOptions {
    pub(super) remember: bool,
    time_zone: Option<String>,
    approximate_location: Option<[i16; 2]>,
    ipad: bool,
}

impl DeviceOptions {
    pub(super) fn login(
        self,
        authority: &Authority,
        headers: &HeaderMap,
        remembered: bool,
        expires_at: u64,
    ) -> DeviceLogin {
        let ua = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let browser = [
            ("Edg", "Edge"),
            ("Firefox/", "Firefox"),
            ("FxiOS/", "Firefox"),
            ("OPR/", "Opera"),
            ("Chrome/", "Chrome"),
            ("CriOS/", "Chrome"),
            ("Safari/", "Safari"),
        ]
        .into_iter()
        .find(|(marker, _)| ua.contains(marker))
        .map_or("Browser", |(_, name)| name);
        let os = if ua.contains("iPad") || (self.ipad && ua.contains("Macintosh")) {
            "iPadOS"
        } else if ua.contains("iPhone") || ua.contains("iPod") {
            "iOS"
        } else if ua.contains("Android") {
            "Android"
        } else if ua.contains("Windows") {
            "Windows"
        } else if ua.contains("CrOS") {
            "ChromeOS"
        } else if ua.contains("Mac OS") {
            "macOS"
        } else if ua.contains("Linux") {
            "Linux"
        } else {
            "Unknown OS"
        };
        let location = self
            .approximate_location
            .filter(|[lat, lon]| (-90..=90).contains(lat) && (-180..=180).contains(lon))
            .map(|[lat, lon]| format!("Approx. {lat}°, {lon}°"))
            .or_else(|| {
                self.time_zone
                    .filter(|z| {
                        !z.is_empty()
                            && z.len() <= 80
                            && z.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"/_-+".contains(&b))
                    })
                    .map(|z| format!("{z} (time zone)"))
            });
        let created_at = now();
        DeviceLogin {
            id: uuid::Uuid::new_v4().to_string(),
            authority: authority.as_str().to_ascii_lowercase(),
            browser: browser.into(),
            os: os.into(),
            location,
            created_at,
            last_seen_at: created_at,
            expires_at,
            remembered,
        }
    }
}

#[derive(Serialize)]
struct DeviceView<'a> {
    #[serde(flatten)]
    device: &'a DeviceLogin,
    current: bool,
}

fn remote_authority(state: &AppState, req: &Request) -> Result<Authority, StatusCode> {
    if state.auth.workspace_root.is_none() {
        return Err(StatusCode::FORBIDDEN);
    }
    request_authority(req).ok_or(StatusCode::FORBIDDEN)
}

pub(crate) async fn list_devices(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, StatusCode> {
    let authority = remote_authority(&state, &req)?;
    let sessions = state
        .auth
        .sessions
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let current: Vec<_> = cookie_values(req.headers(), &state.auth.cookie_name)
        .map(digest)
        .collect();
    let mut devices: Vec<_> = sessions
        .iter()
        .filter(|(_, s)| {
            s.login.authority.eq_ignore_ascii_case(authority.as_str()) && s.login.expires_at > now()
        })
        .map(|(hash, s)| DeviceView {
            device: &s.login,
            current: current.contains(hash),
        })
        .collect();
    devices.sort_by_key(|v| std::cmp::Reverse((v.current, v.device.last_seen_at, &v.device.id)));
    Ok(Json(json!({ "devices": devices })))
}

pub(super) fn revoke(
    auth: &AuthConfig,
    sessions: &mut HashMap<String, BrowserSession>,
    hash: &str,
) -> Result<(), StatusCode> {
    let session = sessions.get(hash).ok_or(StatusCode::NOT_FOUND)?;
    if session.login.remembered {
        let (store, _) = auth
            .remembered
            .as_ref()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        store
            .forget_device(&session.login.id)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }
    if let Some(session) = sessions.remove(hash) {
        session.revoked.cancel();
    }
    Ok(())
}

pub(crate) async fn revoke_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, StatusCode> {
    let authority = remote_authority(&state, &req)?;
    let mut sessions = state
        .auth
        .sessions
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let hash = sessions
        .iter()
        .find(|(_, s)| {
            s.login.authority.eq_ignore_ascii_case(authority.as_str()) && s.login.id == id
        })
        .map(|(hash, _)| hash.clone())
        .ok_or(StatusCode::NOT_FOUND)?;
    revoke(&state.auth, &mut sessions, &hash)?;
    state
        .switch
        .store
        .delete_job_push_device(&id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(json!({ "revoked":true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{REMEMBER_SECS, generate_random_hex_token};
    use axum::body::Body;
    #[tokio::test]
    async fn remembered_login_survives_restart_and_revocation_closes_existing_access() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let host: Authority = "workspace.example".parse().unwrap();
        let boot = || {
            let mut auth = AuthConfig::for_listener(
                "127.0.0.1:4410".parse().unwrap(),
                true,
                Some(generate_random_hex_token()),
            )
            .unwrap();
            auth.workspace_root = Some(dir.path().into());
            auth.restore_remembered_devices(mh_store::Store::open(&db).unwrap(), false)
                .unwrap();
            auth
        };
        let auth = boot();
        let opts = || DeviceOptions {
            time_zone: Some("Europe/Paris".into()),
            ..Default::default()
        };
        let headers = HeaderMap::new();
        let remembered = auth
            .new_session(opts().login(&host, &headers, true, now() + REMEMBER_SECS))
            .unwrap();
        let transient = auth
            .new_session(opts().login(&host, &headers, false, now() + 100))
            .unwrap();
        let request = |token: &str, host: &str| {
            Request::builder()
                .uri("/api/ws")
                .header(header::HOST, host)
                .header(header::COOKIE, format!("mh_session_4410={token}"))
                .body(Body::empty())
                .unwrap()
        };
        drop(auth);
        let auth = boot();
        assert!(!auth.authenticated(&request(&transient, host.as_str())));
        assert!(!auth.authenticated(&request(&remembered, "other.example")));
        let req = request(&remembered, host.as_str());
        let access = auth.access(&req).unwrap();
        assert!(!access.recently_verified());
        assert!(auth.preview_login_active(access.binding(), &host));
        auth.mark_verified(&access).unwrap();
        assert!(auth.access(&req).unwrap().recently_verified());
        revoke(
            &auth,
            &mut auth.sessions.lock().unwrap(),
            &digest(&remembered),
        )
        .unwrap();
        assert!(!auth.preview_login_active(access.binding(), &host));
        tokio::time::timeout(std::time::Duration::from_secs(1), access.expires())
            .await
            .unwrap();
        assert!(!boot().authenticated(&req));
    }
}
