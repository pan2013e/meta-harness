use axum::{
    Extension, Json,
    extract::{Path, State},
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
    auth::{
        LoginSource, SessionAccess, authority_from, generate_random_hex_token, issue_session,
        local_authority,
    },
    routes::{ApiResult, err_resp},
};

enum Ceremony {
    Register {
        registration: PasskeyRegistration,
        owner: RegistrationOwner,
    },
    Verify {
        auth: PasskeyAuthentication,
        keys: Vec<(String, Passkey)>,
        purpose: Purpose,
    },
}

#[derive(PartialEq)]
enum RegistrationOwner {
    Login(String),
    Recovery(String),
}

#[derive(PartialEq)]
enum Purpose {
    SignIn,
    Reauthenticate(String),
    Remove { key: String, owner: String },
}

struct Pending {
    origin: String,
    public_source: Option<LoginSource>,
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
        "Passkey verification failed. Start again.",
    )
}

impl Ceremonies {
    pub(crate) fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn insert(
        &self,
        origin: String,
        ceremony: Ceremony,
        public_source: Option<LoginSource>,
    ) -> Result<String, Error> {
        let mut pending = self.0.lock().map_err(|_| unavailable())?;
        let now = Instant::now();
        pending.retain(|_, entry| entry.deadline > now);
        let public_count = pending
            .values()
            .filter(|p| p.public_source.is_some())
            .count();
        let full = match public_source {
            Some(source) => {
                public_count >= 224
                    || pending
                        .values()
                        .filter(|p| p.public_source == Some(source))
                        .count()
                        >= 8
            }
            None => pending.len() - public_count >= 32,
        };
        if full {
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
                public_source,
                deadline: now + Duration::from_secs(300),
                ceremony,
            },
        );
        Ok(id)
    }

    fn take(
        &self,
        id: &str,
        origin: &str,
        matches: impl FnOnce(&Ceremony) -> bool,
    ) -> Result<Ceremony, Error> {
        let mut pending = self.0.lock().map_err(|_| unavailable())?;
        if !pending.get(id).is_some_and(|p| {
            p.origin == origin && p.deadline > Instant::now() && matches(&p.ceremony)
        }) {
            return Err(invalid());
        }
        pending.remove(id).map(|p| p.ceremony).ok_or_else(invalid)
    }
}

// Hold the policy until a challenge or session is published. Switching modes
// takes the same lock before revoking old sessions and pending ceremonies.
type LoginGuard<'a> = std::sync::MutexGuard<'a, mh_store::HubLoginPolicy>;

// The outer authentication middleware has already checked the Origin against Host.
// Use the exact HTTPS origin as the namespace for persisted keys and pending requests.
fn relying_party<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<(String, Webauthn, LoginGuard<'a>), Error> {
    let (origin, rp, policy) = https_context(state, headers, uri)?;
    if !policy.permits_origin(&origin) {
        return Err(invalid());
    }
    Ok((origin, rp, policy))
}

fn https_context<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<(String, Webauthn, LoginGuard<'a>), Error> {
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
    let origin = url.origin().ascii_serialization();
    let policy = state.auth.login_policy.lock().map_err(|_| unavailable())?;
    Ok((origin, rp, policy))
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
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    let (origin, rp, policy) = relying_party(&state, &headers, &uri)?;
    if access.is_expired() || policy.passkey_origin.is_some() || !access.recently_verified() {
        return Err(err_resp(
            StatusCode::PRECONDITION_REQUIRED,
            "Verify your identity before adding a passkey.",
        ));
    }
    start_registration(
        &state,
        origin,
        rp,
        RegistrationOwner::Login(access.binding().to_owned()),
        None,
    )
}

fn start_registration(
    state: &AppState,
    origin: String,
    rp: Webauthn,
    owner: RegistrationOwner,
    source: Option<LoginSource>,
) -> ApiResult<Value> {
    let existing = match &owner {
        RegistrationOwner::Login(_) => credentials(state, &origin)?,
        RegistrationOwner::Recovery(_) => Vec::new(),
    };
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
    let id = state.auth.ceremonies.insert(
        origin,
        Ceremony::Register {
            registration: ceremony,
            owner,
        },
        source,
    )?;
    Ok(Json(json!({ "id":id, "options":options })))
}

#[derive(Deserialize)]
pub(crate) struct Finish<T> {
    id: String,
    credential: T,
    #[serde(default)]
    label: Option<String>,
    #[serde(flatten)]
    device: crate::auth::DeviceOptions,
}

pub(crate) async fn register_finish(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Finish<RegisterPublicKeyCredential>>,
) -> ApiResult<Value> {
    let (origin, rp, _guard) = relying_party(&state, &headers, &uri)?;
    if access.is_expired() {
        return Err(invalid());
    }
    finish_registration(
        &state,
        &origin,
        rp,
        body,
        RegistrationOwner::Login(access.binding().to_owned()),
        _guard,
    )
}

fn finish_registration(
    state: &AppState,
    origin: &str,
    rp: Webauthn,
    body: Finish<RegisterPublicKeyCredential>,
    expected: RegistrationOwner,
    mut policy: LoginGuard<'_>,
) -> ApiResult<Value> {
    let Ceremony::Register {
        registration: ceremony,
        ..
    } = state.auth.ceremonies.take(
        &body.id,
        origin,
        |c| matches!(c, Ceremony::Register { owner, .. } if owner == &expected),
    )?
    else {
        return Err(invalid());
    };
    let key = rp
        .finish_passkey_registration(&body.credential, &ceremony)
        .map_err(|_| invalid())?;
    let label = body
        .label
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if label.is_some_and(|name| name.chars().count() > 64 || name.chars().any(char::is_control)) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Use up to 64 characters for the passkey name.",
        ));
    }
    let raw = serde_json::to_string(&key).map_err(|_| unavailable())?;
    let id = key.cred_id().as_ref();
    match expected {
        RegistrationOwner::Login(_) => state
            .switch
            .store
            .register_passkey(origin, id, &raw, label)
            .map_err(|_| unavailable())?,
        RegistrationOwner::Recovery(digest) => {
            state
                .auth
                .replace_login_policy(&mut policy, || {
                    state.switch.store.complete_hub_recovery(
                        origin,
                        &digest,
                        crate::auth::now(),
                        id,
                        &raw,
                        label,
                    )
                })
                .map_err(|_| invalid())?;
        }
    }
    Ok(Json(json!({"registered":true})))
}

#[derive(Deserialize)]
pub(crate) struct RecoveryStart {
    code: String,
}

#[derive(Deserialize)]
pub(crate) struct RecoveryFinish {
    code: String,
    #[serde(flatten)]
    finish: Finish<RegisterPublicKeyCredential>,
}

fn recovery_context<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    uri: &Uri,
    code: &str,
) -> Result<(String, Webauthn, LoginGuard<'a>, RegistrationOwner), Error> {
    let (origin, rp, policy) = https_context(state, headers, uri)?;
    let digest = crate::auth::credential_digest(code);
    if policy.passkey_origin.is_none()
        || !state
            .switch
            .store
            .hub_recovery_valid(&origin, &digest, crate::auth::now())
            .map_err(|_| unavailable())?
    {
        return Err(invalid());
    }
    Ok((origin, rp, policy, RegistrationOwner::Recovery(digest)))
}

pub(crate) async fn recovery_start(
    State(state): State<AppState>,
    Extension(source): Extension<LoginSource>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<RecoveryStart>,
) -> ApiResult<Value> {
    let (origin, rp, _guard, owner) = recovery_context(&state, &headers, &uri, &body.code)?;
    start_registration(&state, origin, rp, owner, Some(source))
}

pub(crate) async fn recovery_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<RecoveryFinish>,
) -> ApiResult<Value> {
    let (origin, rp, guard, owner) = recovery_context(&state, &headers, &uri, &body.code)?;
    finish_registration(&state, &origin, rp, body.finish, owner, guard)
}

pub(crate) async fn login_start(
    State(state): State<AppState>,
    source: Option<Extension<LoginSource>>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    verification_start(
        &state,
        &headers,
        &uri,
        Purpose::SignIn,
        Some(source.map(|s| s.0).unwrap_or_default()),
    )
}

fn verification_start(
    state: &AppState,
    headers: &HeaderMap,
    uri: &Uri,
    purpose: Purpose,
    public_source: Option<LoginSource>,
) -> ApiResult<Value> {
    let (origin, rp, _guard) = relying_party(state, headers, uri)?;
    let existing = credentials(state, &origin)?;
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
    let id = state.auth.ceremonies.insert(
        origin,
        Ceremony::Verify {
            auth: ceremony,
            keys: existing,
            purpose,
        },
        public_source,
    )?;
    Ok(Json(json!({ "id":id, "options":options })))
}

pub(crate) async fn login_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Json(mut body): Json<Finish<PublicKeyCredential>>,
) -> Result<Response, Error> {
    let device = std::mem::take(&mut body.device);
    let (_, _guard) = verify_assertion(&state, &headers, &uri, body, Purpose::SignIn)?;
    Ok(issue_session(
        &state.auth,
        &authority_from(&uri, &headers).ok_or_else(invalid)?,
        &headers,
        device,
    ))
}

fn verify_assertion<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    uri: &Uri,
    body: Finish<PublicKeyCredential>,
    expected: Purpose,
) -> Result<(String, LoginGuard<'a>), Error> {
    let (origin, rp, guard) = relying_party(state, headers, uri)?;
    let Ceremony::Verify {
        auth: ceremony,
        keys: existing,
        ..
    } = state.auth.ceremonies.take(
        &body.id,
        &origin,
        |c| matches!(c, Ceremony::Verify { purpose, .. } if purpose == &expected),
    )?
    else {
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
    Ok((origin, guard))
}

pub(crate) async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    // Same-origin GET requests can omit Origin. Browser sessions are already bound to this authority.
    let authority = authority_from(&uri, &headers).ok_or_else(invalid)?;
    if state.auth.workspace_root.is_none() || local_authority(&authority) {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Passkey management requires a remote hostname.",
        ));
    }
    let url = Url::parse(&format!("https://{authority}")).map_err(|_| invalid())?;
    let keys = state
        .switch
        .store
        .passkey_summaries(&url.origin().ascii_serialization())
        .map_err(|_| unavailable())?;
    Ok(Json(json!({"passkeys": keys})))
}

pub(crate) async fn remove_start(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    verification_start(
        &state,
        &headers,
        &uri,
        Purpose::Remove {
            key: id,
            owner: access.binding().to_owned(),
        },
        None,
    )
}

pub(crate) async fn verify_start(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Value> {
    verification_start(
        &state,
        &headers,
        &uri,
        Purpose::Reauthenticate(access.binding().to_owned()),
        None,
    )
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum RemovalProof {
    Pairing { token: String },
    Passkey(Box<Finish<PublicKeyCredential>>),
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
    Path(id): Path<String>,
    Json(proof): Json<RemovalProof>,
) -> ApiResult<Value> {
    let (origin, _guard) = verify_proof(
        &state,
        &headers,
        &uri,
        proof,
        Purpose::Remove {
            key: id.clone(),
            owner: access.binding().to_owned(),
        },
    )?;
    let bytes =
        hex::decode(id).map_err(|_| err_resp(StatusCode::BAD_REQUEST, "Invalid passkey ID."))?;
    if !state
        .switch
        .store
        .remove_passkey(&origin, &bytes)
        .map_err(|_| unavailable())?
    {
        return Err(err_resp(
            StatusCode::NOT_FOUND,
            "Passkey was already removed.",
        ));
    }
    Ok(Json(json!({"removed":true})))
}

pub(crate) async fn reauthenticate(
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
    Json(proof): Json<RemovalProof>,
) -> ApiResult<Value> {
    let (_, _guard) = verify_proof(
        &state,
        &headers,
        &uri,
        proof,
        Purpose::Reauthenticate(access.binding().to_owned()),
    )?;
    state
        .auth
        .mark_verified(&access)
        .map_err(|s| err_resp(s, "Could not verify this login."))?;
    Ok(Json(json!({"verified": true})))
}

fn verify_proof<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    uri: &Uri,
    proof: RemovalProof,
    purpose: Purpose,
) -> Result<(String, LoginGuard<'a>), Error> {
    match proof {
        RemovalProof::Pairing { token } => {
            let (origin, _, guard) = relying_party(state, headers, uri)?;
            if !state.auth.accepts_pairing_token(&token) {
                return Err(invalid());
            }
            Ok((origin, guard))
        }
        RemovalProof::Passkey(proof) => verify_assertion(state, headers, uri, *proof, purpose),
    }
}
