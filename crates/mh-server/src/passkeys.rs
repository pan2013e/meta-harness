use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use webauthn_rs::prelude::*;

use crate::{
    AppState,
    auth::{authority_from, generate_random_hex_token, issue_session, local_authority},
    routes::{ApiResult, err_resp},
};

enum Ceremony {
    Register(PasskeyRegistration),
    Login(PasskeyAuthentication, Vec<(String, Passkey)>),
}

struct Pending {
    origin: String,
    deadline: Instant,
    ceremony: Ceremony,
}

#[derive(Clone, Default)]
pub(crate) struct Ceremonies(Arc<Mutex<HashMap<String, Pending>>>);

type Error = (StatusCode, Json<Value>);
fn unavailable() -> Error {
    err_resp(
        StatusCode::SERVICE_UNAVAILABLE,
        "Passkey service unavailable.",
    )
}
fn invalid() -> Error {
    err_resp(
        StatusCode::UNAUTHORIZED,
        "Passkey verification failed. Start again or use your pairing token.",
    )
}

impl Ceremonies {
    fn insert(&self, origin: String, ceremony: Ceremony) -> Result<String, Error> {
        let mut pending = self.0.lock().map_err(|_| unavailable())?;
        let now = Instant::now();
        pending.retain(|_, entry| entry.deadline > now);
        if pending.len() >= 256 {
            return Err(err_resp(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many pending passkey requests.",
            ));
        }
        let id = generate_random_hex_token();
        pending.insert(
            id.clone(),
            Pending {
                origin,
                deadline: now + Duration::from_secs(300),
                ceremony,
            },
        );
        Ok(id)
    }

    fn take(&self, id: &str, origin: &str) -> Result<Ceremony, Error> {
        self.0
            .lock()
            .map_err(|_| unavailable())?
            .remove(id)
            .filter(|p| p.origin == origin && p.deadline > Instant::now())
            .map(|p| p.ceremony)
            .ok_or_else(invalid)
    }
}

// The outer authentication middleware has already checked the Origin against Host.
// Use the exact HTTPS origin as the namespace for persisted keys and pending requests.
fn relying_party(
    state: &AppState,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<(String, Webauthn), Error> {
    let authority = authority_from(uri, headers).ok_or_else(invalid)?;
    let url = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Url::parse(v).ok())
        .filter(|u| u.scheme() == "https")
        .ok_or_else(invalid)?;
    if !state.auth.required || state.auth.workspace_root.is_none() || local_authority(&authority) {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Passkeys require remote HTTPS access.",
        ));
    }
    let rp = WebauthnBuilder::new(url.domain().ok_or_else(invalid)?, &url)
        .and_then(|b| b.rp_name("Meta-Harness").build())
        .map_err(|_| invalid())?;
    Ok((url.origin().ascii_serialization(), rp))
}

fn credentials(state: &AppState, origin: &str) -> Result<Vec<(String, Passkey)>, Error> {
    state
        .switch
        .store
        .passkeys(origin)
        .map_err(|_| unavailable())?
        .into_iter()
        .map(|raw| {
            serde_json::from_str(&raw)
                .map(|key| (raw, key))
                .map_err(|_| unavailable())
        })
        .collect()
}

pub(crate) async fn register_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    let (origin, rp) = relying_party(&state, &headers, &uri)?;
    let existing = credentials(&state, &origin)?;
    if existing.len() >= 32 {
        return Err(err_resp(StatusCode::CONFLICT, "Passkey limit reached."));
    }
    // One server owner account per origin. A stable opaque user handle lets multiple devices enroll.
    let digest = ring::digest::digest(&ring::digest::SHA256, origin.as_bytes());
    let user = Uuid::from_slice(&digest.as_ref()[..16]).map_err(|_| unavailable())?;
    let exclude = existing
        .iter()
        .map(|(_, key)| key.cred_id().clone())
        .collect();
    let (options, ceremony) = rp
        .start_passkey_registration(user, "owner", "Meta-Harness owner", Some(exclude))
        .map_err(|_| invalid())?;
    let id = state
        .auth
        .ceremonies
        .insert(origin, Ceremony::Register(ceremony))?;
    Ok(Json(json!({ "id":id, "options":options })))
}

#[derive(Deserialize)]
pub(crate) struct Finish<T> {
    id: String,
    credential: T,
}

pub(crate) async fn register_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Finish<RegisterPublicKeyCredential>>,
) -> ApiResult<Value> {
    let (origin, rp) = relying_party(&state, &headers, &uri)?;
    let Ceremony::Register(ceremony) = state.auth.ceremonies.take(&body.id, &origin)? else {
        return Err(invalid());
    };
    let key = rp
        .finish_passkey_registration(&body.credential, &ceremony)
        .map_err(|_| invalid())?;
    let raw = serde_json::to_string(&key).map_err(|_| unavailable())?;
    state
        .switch
        .store
        .register_passkey(&origin, key.cred_id().as_ref(), &raw)
        .map_err(|_| unavailable())?;
    Ok(Json(json!({"registered":true})))
}

pub(crate) async fn login_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    let (origin, rp) = relying_party(&state, &headers, &uri)?;
    let existing = credentials(&state, &origin)?;
    if existing.is_empty() {
        return Err(err_resp(
            StatusCode::UNAUTHORIZED,
            "Pair with the access token first, then add a passkey in Authentication settings.",
        ));
    }
    let keys: Vec<_> = existing.iter().map(|(_, key)| key.clone()).collect();
    let (options, ceremony) = rp
        .start_passkey_authentication(&keys)
        .map_err(|_| invalid())?;
    let id = state
        .auth
        .ceremonies
        .insert(origin, Ceremony::Login(ceremony, existing))?;
    Ok(Json(json!({ "id":id, "options":options })))
}

pub(crate) async fn login_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Finish<PublicKeyCredential>>,
) -> Result<Response, Error> {
    let (origin, rp) = relying_party(&state, &headers, &uri)?;
    let Ceremony::Login(ceremony, existing) = state.auth.ceremonies.take(&body.id, &origin)? else {
        return Err(invalid());
    };
    let result = rp
        .finish_passkey_authentication(&body.credential, &ceremony)
        .map_err(|_| invalid())?;
    let (previous, mut key) = existing
        .into_iter()
        .find(|(_, k)| k.cred_id() == result.cred_id())
        .ok_or_else(invalid)?;
    key.update_credential(&result);
    let raw = serde_json::to_string(&key).map_err(|_| unavailable())?;
    if !state
        .switch
        .store
        .update_passkey(&origin, key.cred_id().as_ref(), &previous, &raw)
        .map_err(|_| unavailable())?
    {
        return Err(invalid());
    }
    Ok(issue_session(
        &state.auth,
        &authority_from(&uri, &headers).ok_or_else(invalid)?,
        &headers,
    ))
}
