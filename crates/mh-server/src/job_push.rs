use std::time::{Duration, UNIX_EPOCH};

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::{SessionAccess, authority_from},
    routes::{ApiResult, err_resp},
};

use mh_core::job_schedule::JobEventKind;

#[derive(Serialize)]
pub(crate) struct JobNotification<'a> {
    pub kind: JobEventKind,
    pub project_id: &'a str,
    pub job_id: &'a str,
    pub session_id: Option<&'a str>,
    pub permission_request_id: Option<&'a str>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationRequest {
    kind: JobEventKind,
    project_id: String,
    job_id: String,
    session_id: Option<String>,
    permission_request_id: Option<String>,
}

impl NotificationRequest {
    fn notice(&self) -> JobNotification<'_> {
        JobNotification {
            kind: self.kind,
            project_id: &self.project_id,
            job_id: &self.job_id,
            session_id: self.session_id.as_deref(),
            permission_request_id: self.permission_request_id.as_deref(),
        }
    }
}

pub async fn snooze(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Json(input): Json<NotificationRequest>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    let valid_id = |text: &str| {
        !text.is_empty()
            && text.len() <= 100
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    };
    if !valid_id(&input.project_id)
        || !valid_id(&input.job_id)
        || input.session_id.as_deref().is_some_and(|id| !valid_id(id))
        || input
            .permission_request_id
            .as_deref()
            .is_some_and(|id| !valid_id(id))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Invalid job notification.",
        ));
    }
    let active = state
        .switch
        .store
        .job_push_device(login.binding(), now())
        .map_err(unavailable)?;
    if active.is_none() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Enable mobile push on this device first.",
        ));
    }
    if !job_alert_current(&state, &input).await {
        return Err(err_resp(
            StatusCode::GONE,
            "This scheduled alert is no longer current.",
        ));
    }
    let json = serde_json::to_string(&input).map_err(unavailable)?;
    state
        .switch
        .store
        .snooze_job_push(login.binding(), now() + 3600, &json)
        .map_err(unavailable)?;
    Ok(Json(json!({"snoozed":true})))
}

pub(crate) async fn open_notice(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Json(input): Json<NotificationRequest>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    if !job_alert_current(&state, &input).await {
        return Err(err_resp(
            StatusCode::GONE,
            "This scheduled alert is no longer current.",
        ));
    }
    if let Some(id) = input.session_id.as_deref() {
        let session = crate::inbox::load_session(&state, id).await?;
        if session.archived_at.is_some()
            || session.project_id.as_deref() != Some(input.project_id.as_str())
        {
            return Err(err_resp(
                StatusCode::GONE,
                "This scheduled chat is no longer available.",
            ));
        }
    }
    let message =
        if let (Some(session), Some(request)) = (&input.session_id, &input.permission_request_id) {
            crate::inbox::push_request_target(&state, session, request)
                .await
                .flatten()
                .map(|(id, seq)| json!({"id":id,"seq":seq}))
        } else {
            None
        };
    Ok(Json(
        json!({"kind":input.kind,"project_id":input.project_id,"session_id":input.session_id,"message":message,
            "diff":input.kind == JobEventKind::NeedsReview}),
    ))
}

async fn job_alert_current(state: &AppState, input: &NotificationRequest) -> bool {
    let visible = crate::routes::visible_projects(state, true).is_ok_and(|projects| {
        projects
            .iter()
            .any(|project| project.id == input.project_id)
    });
    visible
        && state
            .switch
            .store
            .get_scheduled_job(&input.project_id, &input.job_id)
            .is_ok()
        && input.session_id.as_ref().is_none_or(|id| {
            state
                .switch
                .store
                .scheduled_job_runs(&input.project_id, &input.job_id)
                .is_ok_and(|runs| runs.iter().any(|run| run.session_id.as_ref() == Some(id)))
        })
        && is_current_reminder(state, input).await
}

pub(crate) async fn send_snoozed(state: &AppState) {
    if state.auth.workspace_root.is_none() {
        return;
    }
    let _ = state.switch.store.expire_job_push_devices(now());
    if let Ok(reminders) = state.switch.store.due_job_push(now()) {
        for (login, message) in reminders {
            if let Ok(input) = serde_json::from_str::<NotificationRequest>(&message) {
                if !is_current_reminder(state, &input).await {
                    continue;
                }
                send_to(state, &input.notice(), Some(&login)).await;
            }
        }
    }
}

async fn is_current_reminder(state: &AppState, input: &NotificationRequest) -> bool {
    match input.kind {
        JobEventKind::NeedsApproval => {
            let (Some(session), Some(request)) = (&input.session_id, &input.permission_request_id)
            else {
                return false;
            };
            state
                .switch
                .list_pending_permissions(session)
                .await
                .iter()
                .any(|permission| &permission.request_id == request)
        }
        JobEventKind::NeedsReview => {
            let Ok(runs) = state
                .switch
                .store
                .scheduled_job_runs(&input.project_id, &input.job_id)
            else {
                return false;
            };
            runs.iter().any(|run| {
                run.status == mh_core::job_schedule::JobRunStatus::NeedsReview
                    && run.session_id == input.session_id
            })
        }
        _ => true,
    }
}

#[derive(Deserialize, Serialize)]
pub struct DeviceSettings {
    pub(crate) subscription: webpush::Subscription,
    pub(crate) events: Vec<JobEventKind>,
    #[serde(default)]
    pub(crate) added_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) chat: Option<crate::chat_push::Preferences>,
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn interactive_device(
    state: &AppState,
    login: &SessionAccess,
) -> Result<(), (StatusCode, Json<Value>)> {
    if state.auth.workspace_root.is_none() || login.binding() == "bearer" || login.is_expired() {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Sign in on the HTTPS Docker workspace to enable mobile push.",
        ));
    }
    Ok(())
}

pub async fn status(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    let key = push_key(&state).map_err(unavailable)?;
    let any_devices = !state
        .switch
        .store
        .job_push_devices(now())
        .map_err(unavailable)?
        .is_empty();
    let settings: Option<DeviceSettings> = state
        .switch
        .store
        .job_push_device(login.binding(), now())
        .map_err(unavailable)?
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(unavailable)?;
    Ok(Json(
        json!({"public_key":key.public_key(), "events":settings.as_ref().map(|setting| &setting.events),
            "chat":settings.as_ref().and_then(|setting| setting.chat.as_ref()),
            "added_at":settings.and_then(|setting| setting.added_at), "any_devices":any_devices}),
    ))
}

pub async fn save(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    headers: HeaderMap,
    uri: Uri,
    Json(mut input): Json<DeviceSettings>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    if let Some(chat) = &input.chat {
        chat.validate()?;
    }
    if input.subscription.endpoint.len() > 4096
        || !supported_endpoint(&input.subscription.endpoint)
        || input.subscription.validate().is_err()
        || input.events.len() > 4
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "This browser push subscription is unsupported.",
        ));
    }
    let authority = authority_from(&uri, &headers)
        .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "The workspace origin is missing."))?;
    input.added_at = Some(
        state
            .switch
            .store
            .job_push_device(login.binding(), now())
            .map_err(unavailable)?
            .as_deref()
            .and_then(|data| serde_json::from_str::<DeviceSettings>(data).ok())
            .filter(|previous| previous.subscription.endpoint == input.subscription.endpoint)
            .and_then(|previous| previous.added_at)
            .unwrap_or_else(now),
    );
    let encoded = serde_json::to_string(&input).map_err(unavailable)?;
    state
        .switch
        .store
        .save_job_push_device(
            login.binding(),
            authority.as_str(),
            login.until(u64::MAX),
            &encoded,
        )
        .map_err(unavailable)?;
    Ok(Json(json!({"enabled":true,"added_at":input.added_at})))
}

pub async fn test_push(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    let settings: DeviceSettings = state
        .switch
        .store
        .job_push_device(login.binding(), now())
        .map_err(unavailable)?
        .as_deref()
        .ok_or_else(|| {
            err_resp(
                StatusCode::CONFLICT,
                "Enable mobile push on this device first.",
            )
        })
        .and_then(|data| serde_json::from_str(data).map_err(unavailable))?;
    if !supported_endpoint(&settings.subscription.endpoint) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "This browser push subscription is unsupported.",
        ));
    }
    let key = push_key(&state).map_err(unavailable)?;
    let push = webpush::Client::new(key, "https://github.com/pan2013e/meta-harness")
        .map_err(unavailable)?;
    let payload =
        serde_json::to_vec(&json!({"kind":"test", "job_id":"test"})).map_err(unavailable)?;
    let request = push
        .request(&settings.subscription, &payload)
        .map_err(unavailable)?;
    let request = reqwest::Request::try_from(request).map_err(unavailable)?;
    let client = mh_acp::platform::outbound_http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(push_service_unreachable)?;
    let reply = client
        .execute(request)
        .await
        .map_err(push_service_unreachable)?;
    if matches!(reply.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
        state
            .switch
            .store
            .delete_job_push_device(login.binding())
            .map_err(unavailable)?;
    }
    if !reply.status().is_success() {
        return Err(err_resp(
            StatusCode::BAD_GATEWAY,
            "The push service did not accept the test notification.",
        ));
    }
    Ok(Json(json!({"sent":true})))
}

pub async fn remove(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    interactive_device(&state, &login)?;
    state
        .switch
        .store
        .delete_job_push_device(login.binding())
        .map_err(unavailable)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn worker(State(state): State<AppState>) -> impl IntoResponse {
    if state.auth.workspace_root.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("job_push_worker.js"),
    )
        .into_response()
}

pub(crate) fn supported_endpoint(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            host == "fcm.googleapis.com"
                || host == "updates.push.services.mozilla.com"
                || host == "web.push.apple.com"
                || host.ends_with(".push.apple.com")
                || host.ends_with(".notify.windows.com")
        })
}

pub(crate) fn push_key(state: &AppState) -> Result<webpush::VapidKey, ()> {
    let value = state
        .switch
        .store
        .job_push_key(|| webpush::VapidKey::generate().to_base64())
        .map_err(|_| ())?;
    value.parse().map_err(|_| ())
}

fn push_service_unreachable(_: reqwest::Error) -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::BAD_GATEWAY,
        "Could not reach the mobile push service. Check the server's network connection and try again.",
    )
}

pub(crate) fn unavailable(_: impl Sized) -> (StatusCode, Json<Value>) {
    err_resp(
        StatusCode::SERVICE_UNAVAILABLE,
        "Could not access mobile push settings.",
    )
}

pub(crate) async fn send(state: &AppState, notice: &JobNotification<'_>) {
    send_to(state, notice, None).await;
}

async fn send_to(state: &AppState, notice: &JobNotification<'_>, only: Option<&str>) {
    if state.auth.workspace_root.is_none() {
        return;
    }
    let Ok(devices) = state.switch.store.job_push_devices(now()) else {
        return;
    };
    if devices.is_empty() {
        return;
    }
    let Ok(key) = push_key(state) else {
        return;
    };
    let Ok(push) = webpush::Client::new(key, "https://github.com/pan2013e/meta-harness") else {
        return;
    };
    let Ok(http) = mh_acp::platform::outbound_http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
    else {
        return;
    };
    let Ok(payload) = serde_json::to_vec(notice) else {
        return;
    };
    for device in devices {
        if only.is_some_and(|login| device.login_id != login) {
            continue;
        }
        let still_active = device.authority.parse().is_ok_and(|authority| {
            state
                .auth
                .preview_login_active(&device.login_id, &authority)
        });
        if !still_active {
            let _ = state.switch.store.delete_job_push_device(&device.login_id);
            continue;
        }
        let Ok(settings) = serde_json::from_str::<DeviceSettings>(&device.data) else {
            continue;
        };
        if !settings.events.contains(&notice.kind)
            || !supported_endpoint(&settings.subscription.endpoint)
        {
            continue;
        }
        let Ok(request) = push.request(&settings.subscription, &payload) else {
            continue;
        };
        let Ok(request) = reqwest::Request::try_from(request) else {
            continue;
        };
        match http.execute(request).await {
            Ok(reply) if matches!(reply.status(), StatusCode::NOT_FOUND | StatusCode::GONE) => {
                let _ = state.switch.store.delete_job_push_device(&device.login_id);
            }
            Ok(reply) if !reply.status().is_success() => {
                tracing::warn!(status=%reply.status(), "Push service rejected a job notification")
            }
            Err(_) => tracing::warn!("Could not reach the job push service"),
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_browser_endpoints_and_rejects_lookalikes() {
        assert!(supported_endpoint(
            "https://fcm.googleapis.com/fcm/send/sample"
        ));
        assert!(supported_endpoint("https://web.push.apple.com/sample"));
        for endpoint in [
            "http://fcm.googleapis.com/sample",
            "https://fcm.googleapis.com.invalid/sample",
            "https://fcm.googleapis.com@localhost/sample",
            "https://web.push.apple.com:8080/sample",
        ] {
            assert!(!supported_endpoint(endpoint), "{endpoint}");
        }
    }

    #[test]
    fn job_notifications_only_serialize_event_and_identifiers() {
        let notice = JobNotification {
            kind: JobEventKind::NeedsApproval,
            project_id: "p",
            job_id: "j",
            session_id: Some("s"),
            permission_request_id: Some("r"),
        };
        assert_eq!(
            serde_json::to_value(notice).unwrap(),
            json!({
                "kind":"needs_approval", "project_id":"p", "job_id":"j", "session_id":"s", "permission_request_id":"r"
            })
        );
    }
    #[test]
    fn encrypts_job_envelopes_for_the_subscribed_device() {
        let device = webpush::UserAgent::generate();
        let subscription = device.subscription("https://fcm.googleapis.com/fcm/send/fixture");
        let key = webpush::VapidKey::generate();
        let push = webpush::Client::new(key, "https://github.com/pan2013e/meta-harness").unwrap();
        let notice = JobNotification {
            kind: JobEventKind::NeedsApproval,
            project_id: "p",
            job_id: "j",
            session_id: Some("s"),
            permission_request_id: Some("r"),
        };
        let envelope = serde_json::to_vec(&notice).unwrap();
        let request = push.request(&subscription, &envelope).unwrap();
        assert_ne!(request.body(), &envelope);
        assert_eq!(device.decrypt(request.body()).unwrap(), envelope);
    }
}
