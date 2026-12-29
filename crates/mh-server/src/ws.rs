use std::collections::HashSet;

use axum::{
    Extension,
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::json;

use mh_core::WsEvent;

use crate::{
    AppState,
    auth::{SessionAccess, close_expired_socket},
};

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientWsCmd {
    Ping,
    SubscribeTrajectory {
        turn_id: Option<String>,
        turn_ids: Option<Vec<String>>,
        request_id: Option<u64>,
    },
    SetSession {
        session_id: Option<String>,
    },
}

const MAX_TRAJECTORY_SUBSCRIPTIONS: usize = 128;

pub(crate) async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<WsQuery>,
    State(state): State<AppState>,
    Extension(access): Extension<SessionAccess>,
) -> impl IntoResponse {
    ws.max_message_size(16 * 1024)
        .max_frame_size(16 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state, q.session_id, access))
}

async fn handle_socket(
    mut socket: WebSocket,
    state: AppState,
    mut active_session: Option<String>,
    access: SessionAccess,
) {
    let mut rx = state.switch.events_tx.subscribe();
    let mut subscribed_turns = HashSet::new();

    let pump = async {
        loop {
            tokio::select! {
                recv_res = rx.recv() => {
                    let ev = match recv_res {
                        Ok(event) => event,
                        // Reconnect to reload chat, permission, and hop state from a fresh snapshot.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)
                            | tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if !should_forward(&ev, active_session.as_deref(), &subscribed_turns) {
                        continue;
                    }
                    if let WsEvent::ActivityNotification { session_id, id, kind: mh_core::ActivityNotificationKind::ApprovalRequired, .. } = &ev
                        && state.switch.store.inbox_request_is_snoozed(session_id, id, chrono::Utc::now().timestamp_millis()).unwrap_or(false)
                    {
                        continue;
                    }
                    if let Ok(txt) = serde_json::to_string(&ev)
                        && socket.send(Message::Text(txt.into())).await.is_err() {
                            break;
                        }
                }
                ws_msg = socket.recv() => {
                    match ws_msg {
                        Some(Ok(Message::Text(txt))) => {
                            if let Ok(cmd) = serde_json::from_str::<ClientWsCmd>(&txt) {
                                match cmd {
                                    ClientWsCmd::Ping => {
                                        if socket.send(Message::Text(r#"{"type":"pong"}"#.into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    ClientWsCmd::SubscribeTrajectory { turn_id, turn_ids, request_id } => {
                                        subscribed_turns = trajectory_subscriptions(turn_id, turn_ids);
                                        if let Some(request_id) = request_id {
                                            let ack = json!({"type":"trajectory.subscription", "request_id":request_id});
                                            if socket.send(Message::Text(ack.to_string().into())).await.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    ClientWsCmd::SetSession { session_id } => {
                                        if active_session != session_id {
                                            subscribed_turns.clear();
                                        }
                                        active_session = session_id;
                                    }
                                }
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = socket.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
    };
    let expired = tokio::select! {
        () = access.expires() => true,
        () = pump => false,
    };
    if expired {
        close_expired_socket(&mut socket).await;
    }
}

fn trajectory_subscriptions(
    turn_id: Option<String>,
    turn_ids: Option<Vec<String>>,
) -> HashSet<String> {
    let mut turns = HashSet::new();
    for id in turn_ids.unwrap_or_else(|| turn_id.into_iter().collect()) {
        if turns.len() == MAX_TRAJECTORY_SUBSCRIPTIONS {
            break;
        }
        turns.insert(id);
    }
    turns
}

pub(crate) async fn publish_session_activity(
    engine: std::sync::Weak<mh_switch::SwitchEngine>,
    mut events: tokio::sync::broadcast::Receiver<WsEvent>,
    inbox_reviews: crate::inbox::review_cache::ReviewCache,
) {
    use tokio::sync::broadcast::error::{RecvError, TryRecvError};
    loop {
        let first = match events.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let mut sessions = HashSet::new();
        invalidate_review(&inbox_reviews, &first);
        sessions.extend(activity_session(&first).map(str::to_owned));
        for _ in 0..127 {
            match events.try_recv() {
                Ok(event) => {
                    invalidate_review(&inbox_reviews, &event);
                    sessions.extend(activity_session(&event).map(str::to_owned));
                }
                Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        if let Some(engine) = engine.upgrade() {
            for session in sessions {
                engine.publish_session_activity(&session).await;
            }
        } else {
            return;
        }
    }
}

fn invalidate_review(cache: &crate::inbox::review_cache::ReviewCache, event: &WsEvent) {
    match event {
        WsEvent::GitBranchUpdated { session_id, .. }
        | WsEvent::GitCheckUpdated { session_id, .. }
        | WsEvent::SessionDeleted { session_id, .. } => cache.invalidate(session_id),
        WsEvent::SessionUpdated { session } => cache.invalidate(&session.id),
        WsEvent::ProjectsChanged => cache.invalidate_all(),
        _ => {}
    }
}

fn activity_session(event: &WsEvent) -> Option<&str> {
    match event {
        WsEvent::SessionUpdated { session } => Some(&session.id),
        WsEvent::ChatMessageCreated { message } | WsEvent::ChatMessageCompleted { message } => {
            Some(&message.session_id)
        }
        WsEvent::MemberStatusChanged { session_id, .. }
        | WsEvent::GitBranchUpdated { session_id, .. }
        | WsEvent::GitCheckUpdated { session_id, .. }
        | WsEvent::PermissionResolved { session_id, .. }
        | WsEvent::SwitchHopLimitPaused { session_id, .. }
        | WsEvent::SwitchDispatchDecided { session_id, .. } => Some(session_id),
        WsEvent::PermissionRequested { prompt } => Some(&prompt.session_id),
        _ => None,
    }
}

fn should_forward(
    ev: &WsEvent,
    active_session: Option<&str>,
    subscribed_turns: &HashSet<String>,
) -> bool {
    let ev_session = match ev {
        WsEvent::TrajectoryEvent {
            session_id,
            turn_id,
            ..
        } => {
            return active_session == Some(session_id) && subscribed_turns.contains(turn_id);
        }
        WsEvent::ChatMessageCreated { message }
        | WsEvent::ChatMessageCompleted { message }
        | WsEvent::SwitchConsultUpdated { message, .. }
        | WsEvent::SwitchActivityPill { message, .. } => Some(message.session_id.as_str()),
        WsEvent::ChatRequestTurns { session_id, .. }
        | WsEvent::ChatMessageDelta { session_id, .. }
        | WsEvent::SwitchDispatchDecided { session_id, .. }
        | WsEvent::SwitchHopLimitPaused { session_id, .. }
        | WsEvent::MemberStatusChanged { session_id, .. }
        | WsEvent::TrajectoryCounters { session_id, .. }
        | WsEvent::GitBranchUpdated { session_id, .. }
        | WsEvent::SketchboardPlanUpdated { session_id, .. }
        | WsEvent::SessionBaseUpdateProgress { session_id, .. }
        | WsEvent::GitCheckUpdated { session_id, .. }
        | WsEvent::GitConflictEscalated { session_id, .. }
        | WsEvent::PermissionResolved { session_id, .. } => Some(session_id.as_str()),
        WsEvent::PermissionRequested { prompt } => Some(prompt.session_id.as_str()),
        WsEvent::SessionRosterChanged { session_id }
        | WsEvent::ContextUpdated { session_id, .. } => Some(session_id.as_str()),
        WsEvent::WhiteboardUpdated {
            project_id,
            session_id,
            ..
        }
        | WsEvent::WhiteboardListChanged {
            project_id,
            session_id,
        } => {
            if project_id.is_some() {
                None
            } else {
                session_id.as_deref()
            }
        }
        WsEvent::SessionActivityUpdated { .. }
        | WsEvent::QuotaUpdated { .. }
        | WsEvent::MemoryJobCurated { .. }
        | WsEvent::MemoryFactUpdated { .. }
        | WsEvent::ActivityNotification { .. }
        | WsEvent::ScheduledJobNotification { .. }
        | WsEvent::SessionDeleted { .. }
        | WsEvent::ProjectsChanged
        | WsEvent::SessionUpdated { .. }
        | WsEvent::SessionBaseStatus { .. } => None,
    };

    ev_session.is_none_or(|actual| active_session == Some(actual))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_core::{TrajectoryEvent, TrajectoryEventKind};

    #[test]
    fn only_subscribed_turns_in_the_active_session_receive_detail() {
        let empty = HashSet::new();
        let expanded = HashSet::from([String::from("running"), String::from("another")]);
        for id in 1..=500 {
            let detail = WsEvent::TrajectoryEvent {
                session_id: "chat".to_owned(),
                turn_id: "running".to_owned(),
                event: TrajectoryEvent {
                    id,
                    turn_id: "running".to_owned(),
                    event_kind: TrajectoryEventKind::Thought,
                    payload: json!({"text":"Detail"}),
                    created_at: 0,
                },
            };
            assert!(!should_forward(&detail, Some("chat"), &empty));
            assert!(!should_forward(&detail, Some("different"), &expanded));
            assert!(should_forward(&detail, Some("chat"), &expanded));
        }
        let counters = WsEvent::TrajectoryCounters {
            session_id: "chat".to_owned(),
            turn_id: "running".to_owned(),
            tool_calls: 0,
            file_edits: 0,
            thoughts: 500,
            latest_activity: None,
        };
        assert!(should_forward(&counters, Some("chat"), &empty));
    }

    #[test]
    fn accepts_legacy_and_multi_turn_subscriptions() {
        let legacy = serde_json::from_value::<ClientWsCmd>(
            json!({"type":"subscribe_trajectory","turn_id":"a"}),
        )
        .unwrap();
        assert!(
            matches!(legacy, ClientWsCmd::SubscribeTrajectory { turn_id: Some(id), turn_ids: None, request_id: None } if id == "a")
        );
        let multi = serde_json::from_value::<ClientWsCmd>(
            json!({"type":"subscribe_trajectory","turn_ids":["a","b"],"request_id":7}),
        )
        .unwrap();
        assert!(
            matches!(multi, ClientWsCmd::SubscribeTrajectory { turn_id: None, turn_ids: Some(ids), request_id: Some(7) } if ids == ["a", "b"])
        );
    }

    #[test]
    fn whiteboard_events_scope_by_project_or_quick_session() {
        let empty = HashSet::new();
        let proj_ev = WsEvent::WhiteboardListChanged {
            project_id: Some("p1".into()),
            session_id: None,
        };
        assert!(should_forward(&proj_ev, Some("other-session"), &empty));
        let quick_ev = WsEvent::WhiteboardListChanged {
            project_id: None,
            session_id: Some("q1".into()),
        };
        assert!(should_forward(&quick_ev, Some("q1"), &empty));
        assert!(!should_forward(&quick_ev, Some("q2"), &empty));
    }

    #[test]
    fn activity_summary_is_forwarded_to_inactive_authenticated_tabs() {
        let activity = WsEvent::SessionActivityUpdated {
            activity: mh_core::SessionActivity {
                session_id: "background".into(),
                project_id: Some("project".into()),
                active_turn_count: 1,
                pending_permission_count: 1,
                pending_question_count: 0,
                hop_paused: false,
                latest_msg_seq: 5,
                seen_msg_seq: None,
            },
        };
        let subscriptions = HashSet::new();
        for active in [None, Some("foreground"), Some("background")] {
            assert!(should_forward(&activity, active, &subscriptions));
        }
    }

    #[test]
    fn subscription_limit_counts_unique_turns() {
        let mut ids = vec![String::from("duplicate"); MAX_TRAJECTORY_SUBSCRIPTIONS];
        ids.extend((0..MAX_TRAJECTORY_SUBSCRIPTIONS).map(|index| index.to_string()));
        let selected = trajectory_subscriptions(None, Some(ids));
        assert_eq!(selected.len(), MAX_TRAJECTORY_SUBSCRIPTIONS);
        assert!(selected.contains("duplicate"));
        assert!(selected.contains("0"));
        assert!(!selected.contains(&(MAX_TRAJECTORY_SUBSCRIPTIONS - 1).to_string()));
    }
}
