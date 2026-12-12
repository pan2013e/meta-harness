use std::time::Duration;

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::SessionAccess,
    job_push::{self, interactive_device, now, unavailable},
    routes::{ApiResult, err_resp},
};

mod delivery;
mod targets;
pub(crate) use delivery::run;
use targets::Target;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Blocker,
    Failed,
    Ready,
    Reply,
    CatchUp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preferences {
    blockers: bool,
    failures: bool,
    reviews: bool,
    replies: bool,
    quiet_hours: Option<QuietHours>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuietHours {
    start: u32,
    end: u32,
    time_zone: chrono_tz::Tz,
}

impl Preferences {
    pub(crate) fn validate(&self) -> Result<(), (StatusCode, Json<Value>)> {
        if self.quiet_hours.as_ref().is_some_and(|hours| {
            hours.start >= 1440 || hours.end >= 1440 || hours.start == hours.end
        }) {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Choose distinct quiet hours within the day.",
            ));
        }
        Ok(())
    }

    fn allows(&self, kind: Kind) -> bool {
        match kind {
            Kind::Blocker => self.blockers,
            Kind::Failed => self.failures,
            Kind::Ready => self.reviews,
            Kind::Reply => self.replies,
            Kind::CatchUp => false,
        }
    }

    fn quiet(&self, now: chrono::DateTime<Utc>) -> bool {
        self.quiet_hours.as_ref().is_some_and(|hours| {
            let local = now.with_timezone(&hours.time_zone);
            let minute = local.hour() * 60 + local.minute();
            if hours.start < hours.end {
                (hours.start..hours.end).contains(&minute)
            } else {
                minute >= hours.start || minute < hours.end
            }
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct SettingsUpdate {
    chat: Option<Preferences>,
}

pub(crate) async fn settings(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Json(input): Json<SettingsUpdate>,
) -> ApiResult<Value> {
    interactive_device(&state, &login)?;
    if let Some(chat) = &input.chat {
        chat.validate()?;
    }
    let data = serde_json::to_string(&input.chat).map_err(unavailable)?;
    let (store, id) = (state.switch.store.clone(), login.binding().to_owned());
    let updated =
        tokio::task::spawn_blocking(move || store.update_chat_push_settings(&id, now(), &data))
            .await
            .map_err(unavailable)?
            .map_err(unavailable)?;
    if !updated {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Enable mobile push on this device first.",
        ));
    }
    Ok(Json(json!({"chat": input.chat})))
}

type RouteError = (StatusCode, Json<Value>);

fn expired_notice() -> RouteError {
    err_resp(
        StatusCode::GONE,
        "This alert is no longer current. Check the Inbox for outstanding work.",
    )
}

async fn target(
    state: &AppState,
    login: &SessionAccess,
    notice: &str,
) -> Result<Target, RouteError> {
    interactive_device(state, login)?;
    if uuid::Uuid::parse_str(notice).is_err() {
        return Err(expired_notice());
    }
    let (store, login, notice) = (
        state.switch.store.clone(),
        login.binding().to_owned(),
        notice.to_owned(),
    );
    let data = tokio::task::spawn_blocking(move || {
        if store.job_push_device(&login, now())?.is_none() {
            return Ok(None);
        }
        store.chat_push_target(&notice, &login)
    })
    .await
    .map_err(unavailable)?
    .map_err(unavailable)?
    .ok_or_else(expired_notice)?;
    serde_json::from_str(&data).map_err(unavailable)
}

pub(crate) async fn open(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Path(notice): Path<String>,
) -> ApiResult<Value> {
    let target = target(&state, &login, &notice).await?;
    Ok(Json(
        target.resolve(&state).await.ok_or_else(expired_notice)?,
    ))
}

pub(crate) async fn snooze(
    State(state): State<AppState>,
    Extension(login): Extension<SessionAccess>,
    Path(notice): Path<String>,
) -> ApiResult<Value> {
    let target = target(&state, &login, &notice).await?;
    if target.kind() == Kind::Reply {
        return Err(expired_notice());
    }
    target.resolve(&state).await.ok_or_else(expired_notice)?;
    let (store, login, session, key) = (
        state.switch.store.clone(),
        login.binding().to_owned(),
        target.session().to_owned(),
        target.snooze_key(),
    );
    tokio::task::spawn_blocking(move || {
        store.snooze_chat_push(&notice, &login, &session, &key, now() + 3600)
    })
    .await
    .map_err(unavailable)?
    .map_err(unavailable)?;
    state
        .switch
        .publish_session_activity(target.session())
        .await;
    Ok(Json(json!({"snoozed": true})))
}

async fn deliver(
    state: &AppState,
    subscription: &webpush::Subscription,
    kind: Kind,
    id: &str,
    reply_tag: Option<&str>,
) -> Result<reqwest::StatusCode, ()> {
    if !job_push::supported_endpoint(&subscription.endpoint) {
        return Err(());
    }
    let key = job_push::push_key(state)?;
    let push =
        webpush::Client::new(key, "https://github.com/pan2013e/meta-harness").map_err(|_| ())?;
    let mut payload = json!({"chat_alert":kind,"notice_id":id});
    if let Some(tag) = reply_tag {
        payload["reply_tag"] = json!(tag);
    }
    let payload = serde_json::to_vec(&payload).map_err(|_| ())?;
    let request = push.request(subscription, &payload).map_err(|_| ())?;
    let request = reqwest::Request::try_from(request).map_err(|_| ())?;
    let client = mh_acp::platform::outbound_http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| ())?;
    client
        .execute(request)
        .await
        .map(|reply| reply.status())
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn quiet_hours_follow_local_time_across_midnight_and_daylight_saving() {
        let mut prefs = Preferences {
            blockers: true,
            failures: true,
            reviews: false,
            replies: false,
            quiet_hours: Some(QuietHours {
                start: 22 * 60,
                end: 7 * 60,
                time_zone: chrono_tz::America::Los_Angeles,
            }),
        };
        assert!(prefs.validate().is_ok());
        let winter = Utc.with_ymd_and_hms(2026, 1, 7, 14, 30, 0).unwrap();
        let summer = Utc.with_ymd_and_hms(2026, 7, 7, 14, 30, 0).unwrap();
        assert!(prefs.quiet(winter));
        assert!(!prefs.quiet(summer));
        prefs.quiet_hours.as_mut().unwrap().end = 22 * 60;
        assert!(prefs.validate().is_err());
    }
}
