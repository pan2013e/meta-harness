use std::{collections::HashMap, time::Duration};

use futures_util::{StreamExt, stream};
use mh_core::WsEvent;
use tokio::sync::broadcast;

use super::{Kind, Preferences, deliver, targets::Target};
use crate::{
    AppState, inbox,
    job_push::{DeviceSettings, now},
};

type Device = (mh_store::JobPushDevice, DeviceSettings);

async fn devices(state: &AppState) -> Vec<Device> {
    let store = state.switch.store.clone();
    let Ok(Ok(rows)) = tokio::task::spawn_blocking(move || store.job_push_devices(now())).await
    else {
        return Vec::new();
    };
    let candidates = rows.into_iter().filter_map(|row| {
        let settings: DeviceSettings = serde_json::from_str(&row.data).ok()?;
        if !row
            .authority
            .parse()
            .is_ok_and(|authority| state.auth.preview_login_active(&row.login_id, &authority))
        {
            return None;
        }
        Some((row, settings))
    });
    let mut endpoints: HashMap<String, Device> = HashMap::new();
    for device in candidates {
        let endpoint = device.1.subscription.endpoint.clone();
        match endpoints.entry(endpoint) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(device);
            }
            std::collections::hash_map::Entry::Occupied(mut entry)
                if entry.get().1.added_at < device.1.added_at =>
            {
                entry.insert(device);
            }
            _ => {}
        }
    }
    endpoints
        .into_values()
        .filter(|(_, settings)| settings.chat.is_some())
        .collect()
}

async fn snoozed(state: &AppState, target: &Target) -> bool {
    let (store, session, key) = (
        state.switch.store.clone(),
        target.session().to_owned(),
        target.snooze_key(),
    );
    tokio::task::spawn_blocking(move || {
        store.inbox_request_is_snoozed(&session, &key, now() as i64 * 1000)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(true)
}

async fn send(
    state: &AppState,
    row: &mh_store::JobPushDevice,
    settings: &DeviceSettings,
    kind: Kind,
    id: &str,
) {
    if !row
        .authority
        .parse()
        .is_ok_and(|authority| state.auth.preview_login_active(&row.login_id, &authority))
    {
        return;
    }
    let (store, login, expected) = (
        state.switch.store.clone(),
        row.login_id.clone(),
        row.data.clone(),
    );
    if !tokio::task::spawn_blocking(move || {
        store.job_push_device(&login, now()).ok().flatten().as_ref() == Some(&expected)
    })
    .await
    .unwrap_or(false)
    {
        return;
    }
    match deliver(state, &settings.subscription, kind, id).await {
        Ok(reqwest::StatusCode::GONE | reqwest::StatusCode::NOT_FOUND) => {
            let (store, login, expected) = (
                state.switch.store.clone(),
                row.login_id.clone(),
                row.data.clone(),
            );
            let _ = tokio::task::spawn_blocking(move || {
                store.delete_job_push_device_if_current(&login, &expected)
            })
            .await;
        }
        Ok(code) if !code.is_success() => {
            tracing::warn!(status = %code, "Push service rejected a chat alert")
        }
        Err(()) => tracing::warn!("Could not deliver a chat alert to the push service"),
        _ => {}
    }
}

async fn publish(state: &AppState, target: &Target, devices: &[Device]) {
    let kind = target.kind();
    let eligible: Vec<_> = devices
        .iter()
        .filter_map(|(row, settings)| {
            let preferences = settings.chat.as_ref()?;
            preferences
                .allows(kind)
                .then_some((row, settings, preferences))
        })
        .collect();
    if eligible.is_empty() || snoozed(state, target).await || target.resolve(state).await.is_none()
    {
        return;
    }
    let Ok(data) = serde_json::to_string(target) else {
        return;
    };
    let key = target.event_key();
    let mut deliveries = Vec::with_capacity(eligible.len());
    for (row, settings, preferences) in eligible {
        let deferred = preferences.quiet(chrono::Utc::now());
        if deferred && kind == Kind::Reply {
            continue;
        }
        deliveries.push(reserve_and_send(
            state,
            row,
            settings,
            kind,
            key.clone(),
            data.clone(),
            deferred,
        ));
    }
    stream::iter(deliveries)
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
}

async fn reserve_and_send(
    state: &AppState,
    row: &mh_store::JobPushDevice,
    settings: &DeviceSettings,
    kind: Kind,
    key: String,
    data: String,
    deferred: bool,
) {
    let notice = uuid::Uuid::new_v4().simple().to_string();
    let (store, login, id) = (
        state.switch.store.clone(),
        row.login_id.clone(),
        notice.clone(),
    );
    let reserved = tokio::task::spawn_blocking(move || {
        store.reserve_chat_push(&id, &login, &key, &data, now(), deferred)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(false);
    if reserved && !deferred {
        send(state, row, settings, kind, &notice).await;
    }
}

async fn still_actionable(state: &AppState, preferences: &Preferences, target: &Target) -> bool {
    preferences.allows(target.kind())
        && !snoozed(state, target).await
        && target.resolve(state).await.is_some()
}

async fn flush_device(state: &AppState, row: &mh_store::JobPushDevice, settings: &DeviceSettings) {
    let Some(preferences) = &settings.chat else {
        return;
    };
    if preferences.quiet(chrono::Utc::now()) {
        return;
    }
    let boundary = now();
    let (store, login) = (state.switch.store.clone(), row.login_id.clone());
    let Ok(Ok(due)) =
        tokio::task::spawn_blocking(move || store.due_chat_push(&login, boundary)).await
    else {
        return;
    };
    if due.is_empty() {
        return;
    }
    let (catch_up, reply) = select_due(due, |target| async move {
        still_actionable(state, preferences, &target).await
    })
    .await;
    let (store, login) = (state.switch.store.clone(), row.login_id.clone());
    if !matches!(
        tokio::task::spawn_blocking(move || store.clear_due_chat_push(&login, boundary)).await,
        Ok(Ok(true))
    ) {
        return;
    }
    if let Some(id) = catch_up {
        send(state, row, settings, Kind::CatchUp, &id).await;
    } else if let Some(id) = reply {
        send(state, row, settings, Kind::Reply, &id).await;
    }
}

async fn select_due<F, Fut>(
    due: Vec<mh_store::ChatPushNotice>,
    mut current: F,
) -> (Option<String>, Option<String>)
where
    F: FnMut(Target) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut catch_up = None;
    let mut reply = None;
    for notice in due {
        let Ok(target) = serde_json::from_str::<Target>(&notice.data) else {
            continue;
        };
        let selected = if target.kind() == Kind::Reply {
            &mut reply
        } else {
            &mut catch_up
        };
        if selected.is_none() && current(target).await {
            *selected = Some(notice.id);
        }
        if catch_up.is_some() && reply.is_some() {
            break;
        }
    }
    (catch_up, reply)
}

async fn scan_reviews(state: &AppState, ready: &mut HashMap<String, u64>, devices: &[Device]) {
    if !devices
        .iter()
        .any(|(_, device)| device.chat.as_ref().is_some_and(|chat| chat.reviews))
    {
        ready.clear();
        return;
    }
    let current = now();
    // A completion event can precede the final checkout/check release. Retry
    // only these affected sessions for a bounded window.
    let sessions = ready.keys().take(32).cloned().collect::<Vec<_>>();
    ready.retain(|_, expiry| *expiry > current);
    for id in sessions {
        let Ok(session) = inbox::load_session(state, &id).await else {
            ready.remove(&id);
            continue;
        };
        let Some(review) = inbox::review::review(state, &session).await.ok().flatten() else {
            continue;
        };
        if review.state == inbox::review::ReviewState::Ready
            && let Some(revision) = review.revision
        {
            let target = Target::Review {
                session: id.clone(),
                base: revision.base,
                head: revision.head,
            };
            publish(state, &target, devices).await;
            ready.remove(&id);
        } else if !matches!(
            review.state,
            inbox::review::ReviewState::Working | inbox::review::ReviewState::Checking
        ) {
            ready.remove(&id);
        }
    }
}

pub(crate) async fn run(state: AppState, mut events: broadcast::Receiver<WsEvent>) {
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut maintenance = 0;
    let mut ready = HashMap::new();
    loop {
        tokio::select! {
            event = events.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let changed = match &event {
                    WsEvent::GitBranchUpdated { session_id, .. } | WsEvent::GitCheckUpdated { session_id, .. } => Some(session_id),
                    _ => None,
                };
                if let Some(session) = changed { ready.insert(session.clone(), now() + 120); }
                if let Some(target) = Target::from_event(&event) { publish(&state, &target, &devices(&state).await).await; }
            }
            _ = tick.tick() => {
                let current = now();
                if !ready.is_empty() || current >= maintenance {
                    let devices = devices(&state).await;
                    if !ready.is_empty() { scan_reviews(&state, &mut ready, &devices).await; }
                    if current >= maintenance {
                        maintenance = current + 30;
                        for (row, settings) in &devices { flush_device(&state, row, settings).await; }
                        let store = state.switch.store.clone();
                        let _ = tokio::task::spawn_blocking(move || store.prune_chat_push(current.saturating_sub(48 * 3600))).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catch_up_skips_resolved_and_snoozed_work_and_selects_only_one_alert() {
        let due = ["resolved", "snoozed", "current", "another"]
            .into_iter()
            .map(|id| mh_store::ChatPushNotice {
                id: id.into(),
                login_id: "phone".into(),
                data: serde_json::to_string(&Target::Blocker {
                    session: "chat".into(),
                    id: id.into(),
                })
                .unwrap(),
            })
            .collect();
        let result = select_due(due, |target| async move {
            matches!(target, Target::Blocker { id, .. } if id == "current" || id == "another")
        })
        .await;
        assert_eq!(result, (Some("current".into()), None));
    }
}
