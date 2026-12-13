use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use mh_core::{MessageKind, SenderKind, WsEvent};
use tokio::sync::{broadcast, mpsc};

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
    reply_session: Option<&str>,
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
    let reply_tag = reply_session.map(|session| {
        // Scope replacement to this login without sharing the session identifier.
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, row.login_id.as_bytes());
        let tag = ring::hmac::sign(&key, session.as_bytes());
        hex::encode(&tag.as_ref()[..16])
    });
    match deliver(
        state,
        &settings.subscription,
        kind,
        id,
        reply_tag.as_deref(),
    )
    .await
    {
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
        deliveries.push(reserve_and_send(
            state,
            row,
            settings,
            target,
            key.clone(),
            data.clone(),
            preferences.quiet(chrono::Utc::now()),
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
    target: &Target,
    key: String,
    data: String,
    quiet: bool,
) {
    let kind = target.kind();
    let notice = uuid::Uuid::new_v4().simple().to_string();
    let (store, login, id) = (
        state.switch.store.clone(),
        row.login_id.clone(),
        notice.clone(),
    );
    let reserved = tokio::task::spawn_blocking(move || {
        store.reserve_chat_push(
            &id,
            &login,
            &key,
            &data,
            now(),
            quiet && kind != Kind::Reply,
        )
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(false);
    if reserved && !quiet {
        let reply_session = (kind == Kind::Reply).then(|| target.session());
        send(state, row, settings, kind, &notice, reply_session).await;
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
    let catch_up = select_due(due, |target| async move {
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
        send(state, row, settings, Kind::CatchUp, &id, None).await;
    }
}

async fn select_due<F, Fut>(due: Vec<mh_store::ChatPushNotice>, mut current: F) -> Option<String>
where
    F: FnMut(Target) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for notice in due {
        let Ok(target) = serde_json::from_str::<Target>(&notice.data) else {
            continue;
        };
        if target.kind() != Kind::Reply && current(target).await {
            return Some(notice.id);
        }
    }
    None
}

struct ReviewProbe {
    next_check: u64,
    expires_at: u64,
}

async fn scan_reviews(
    state: &AppState,
    ready: &mut HashMap<String, ReviewProbe>,
    devices: &[Device],
) {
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
    ready.retain(|_, probe| probe.expires_at > current);
    let sessions = ready
        .iter_mut()
        .filter(|(_, probe)| probe.next_check <= current)
        .take(32)
        .map(|(id, probe)| {
            probe.next_check = current + 15;
            id.clone()
        })
        .collect::<Vec<_>>();
    for id in sessions {
        if state.switch.session_has_pending_work(&id).await {
            continue;
        }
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

#[derive(Debug)]
enum Work {
    Deliver(Target),
    Reply { session: String, chain: String },
    Review(String),
    RecoverBlockers,
}

async fn receive(mut events: broadcast::Receiver<WsEvent>, queue: mpsc::UnboundedSender<Work>) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "Chat push event receiver lagged. Rescanning open requests"
                );
                if queue.send(Work::RecoverBlockers).is_err() {
                    return;
                }
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if let Some(target) = Target::from_event(&event)
            && queue.send(Work::Deliver(target)).is_err()
        {
            return;
        }
        let work = match event {
            WsEvent::GitBranchUpdated { session_id, .. }
            | WsEvent::GitCheckUpdated { session_id, .. } => Work::Review(session_id),
            WsEvent::ChatMessageCompleted { message }
                if message.kind == MessageKind::Text
                    && matches!(
                        message.sender_kind,
                        SenderKind::Member | SenderKind::Orchestrator
                    )
                    && message.metadata["turn_complete"] == true =>
            {
                Work::Reply {
                    session: message.session_id,
                    chain: message.chain_id,
                }
            }
            _ => continue,
        };
        if queue.send(work).is_err() {
            return;
        }
    }
}

async fn scan_replies(
    state: &AppState,
    pending: &mut HashSet<(String, String)>,
    devices: &[Device],
) {
    if !devices
        .iter()
        .any(|(_, device)| device.chat.as_ref().is_some_and(|chat| chat.replies))
    {
        pending.clear();
        return;
    }
    let mut settled = Vec::new();
    let mut replies = Vec::new();
    for (session, chain) in pending.iter() {
        match state.switch.chain_settled(session, chain).await {
            Some(false) => continue,
            None => settled.push((session.clone(), chain.clone())),
            Some(true) => {
                let (store, session_id, chain_id) =
                    (state.switch.store.clone(), session.clone(), chain.clone());
                if let Ok(Ok(reply)) = tokio::task::spawn_blocking(move || {
                    store.chat_push_chain_reply(&session_id, &chain_id)
                })
                .await
                {
                    settled.push((session.clone(), chain.clone()));
                    if let Some((turn, seq)) = reply {
                        replies.push((
                            seq,
                            Target::Reply {
                                session: session.clone(),
                                chain: chain.clone(),
                                turn,
                            },
                        ));
                    }
                }
            }
        }
    }
    for key in settled {
        pending.remove(&key);
    }
    // When several chains settle together, send in transcript order so the
    // session's replacement tag ends up on the newest reply.
    replies.sort_unstable_by_key(|(seq, _)| *seq);
    for (_, target) in replies {
        publish(state, &target, devices).await;
    }
}

async fn recover_blockers(state: &AppState) {
    let devices = devices(state).await;
    if !devices
        .iter()
        .any(|(_, device)| device.chat.as_ref().is_some_and(|chat| chat.blockers))
    {
        return;
    }
    match inbox::open_push_requests(state).await {
        Ok(requests) => {
            for (session, id) in requests {
                publish(state, &Target::Blocker { session, id }, &devices).await;
            }
        }
        Err(error) => tracing::warn!(status = %error.0, "Could not rescan open requests for push"),
    }
}

async fn deliver_queued(state: AppState, mut queue: mpsc::UnboundedReceiver<Work>) {
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut maintenance = 0;
    let mut ready = HashMap::new();
    let mut replies = HashSet::new();
    loop {
        tokio::select! {
            work = queue.recv() => match work {
                Some(Work::Deliver(target)) => publish(&state, &target, &devices(&state).await).await,
                Some(Work::Reply {session, chain}) => { replies.insert((session, chain)); }
                Some(Work::Review(session)) => {
                    let current = now();
                    ready.entry(session).or_insert(ReviewProbe { next_check: current, expires_at: current + 120 });
                }
                Some(Work::RecoverBlockers) => recover_blockers(&state).await,
                None => return,
            },
            _ = tick.tick() => {
                let current = now();
                if !ready.is_empty() || !replies.is_empty() || current >= maintenance {
                    let devices = devices(&state).await;
                    if !replies.is_empty() { scan_replies(&state, &mut replies, &devices).await; }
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

pub(crate) async fn run(state: AppState, events: broadcast::Receiver<WsEvent>) {
    // Draining broadcast events must be independent of Git, SQLite, and
    // provider round trips. Both futures share the scheduler's lifetime.
    let (queue, work) = mpsc::unbounded_channel();
    tokio::join!(receive(events, queue), deliver_queued(state, work));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handoff(hops_used: u32) -> WsEvent {
        WsEvent::SwitchHopLimitPaused {
            session_id: "chat".into(),
            chain_id: "chain".into(),
            hops_used,
            max_hops: hops_used,
            pending_targets: vec!["codex".into()],
            handoff: None,
        }
    }

    #[tokio::test]
    async fn receives_blockers_while_delivery_is_busy() {
        let (events, receiver) = broadcast::channel(2);
        let (queue, mut work) = mpsc::unbounded_channel();
        let intake = tokio::spawn(receive(receiver, queue));
        // Keep the delivery side idle while sending far more than the event
        // channel capacity. Let intake run between events.
        for count in 1..=16 {
            events.send(handoff(count)).unwrap();
            tokio::task::yield_now().await;
        }
        drop(events);
        intake.await.unwrap();
        for count in 1..=16 {
            assert!(matches!(
                work.recv().await,
                Some(Work::Deliver(Target::Blocker { id, .. })) if id == format!("chain:{count}")
            ));
        }
        assert!(work.recv().await.is_none());
    }

    #[tokio::test]
    async fn event_overflow_schedules_a_blocker_rescan() {
        let (events, receiver) = broadcast::channel(1);
        let (queue, mut work) = mpsc::unbounded_channel();
        events.send(handoff(1)).unwrap();
        events.send(handoff(2)).unwrap();
        drop(events);
        receive(receiver, queue).await;
        assert!(matches!(work.recv().await, Some(Work::RecoverBlockers)));
        assert!(matches!(
            work.recv().await,
            Some(Work::Deliver(Target::Blocker { id, .. })) if id == "chain:2"
        ));
    }

    #[tokio::test]
    async fn catch_up_skips_resolved_and_snoozed_work_and_selects_only_one_alert() {
        let mut due = ["resolved", "snoozed", "current", "another"]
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
            .collect::<Vec<_>>();
        due.insert(
            0,
            mh_store::ChatPushNotice {
                id: "old-reply".into(),
                login_id: "phone".into(),
                data: serde_json::to_string(&Target::Turn {
                    session: "chat".into(),
                    id: "old-turn".into(),
                    failed: false,
                })
                .unwrap(),
            },
        );
        let result = select_due(due, |target| async move {
            assert_ne!(target.kind(), Kind::Reply);
            matches!(target, Target::Blocker { id, .. } if id == "current" || id == "another")
        })
        .await;
        assert_eq!(result, Some("current".into()));
    }
}
