use mh_core::{ActivityNotificationKind, MessageKind, TurnStatus, WsEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Kind;
use crate::{AppState, inbox};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub(super) enum Target {
    Blocker {
        session: String,
        id: String,
    },
    Turn {
        session: String,
        id: String,
        failed: bool,
    },
    Reply {
        session: String,
        chain: String,
        turn: String,
    },
    Check {
        session: String,
        head: String,
    },
    Review {
        session: String,
        base: String,
        head: String,
    },
}

impl Target {
    pub(super) fn session(&self) -> &str {
        match self {
            Self::Blocker { session, .. }
            | Self::Turn { session, .. }
            | Self::Reply { session, .. }
            | Self::Check { session, .. }
            | Self::Review { session, .. } => session,
        }
    }

    pub(super) fn kind(&self) -> Kind {
        match self {
            Self::Blocker { .. } => Kind::Blocker,
            Self::Turn { failed: true, .. } | Self::Check { .. } => Kind::Failed,
            Self::Turn { failed: false, .. } | Self::Reply { .. } => Kind::Reply,
            Self::Review { .. } => Kind::Ready,
        }
    }

    pub(super) fn snooze_key(&self) -> String {
        match self {
            Self::Blocker { id, .. } => id.clone(),
            Self::Turn { id, .. } => format!("turn:{id}"),
            Self::Reply { chain, .. } => format!("reply:{chain}"),
            Self::Check { head, .. } => format!("check:{head}"),
            Self::Review { base, head, .. } => format!("review:{base}:{head}"),
        }
    }

    pub(super) fn event_key(&self) -> String {
        format!("{}:{}", self.session(), self.snooze_key())
    }

    pub(super) fn from_event(event: &WsEvent) -> Option<Self> {
        match event {
            WsEvent::PermissionRequested { prompt } => Some(Self::Blocker {
                session: prompt.session_id.clone(),
                id: prompt.request_id.clone(),
            }),
            WsEvent::ChatMessageCreated { message }
                if message.kind == MessageKind::UserQuestion =>
            {
                Some(Self::Blocker {
                    session: message.session_id.clone(),
                    id: message.id.clone(),
                })
            }
            WsEvent::ChatMessageCreated { message }
                if message.kind == MessageKind::DispatchCard
                    && message.metadata["status"] == "awaiting_confirmation" =>
            {
                Some(Self::Blocker {
                    session: message.session_id.clone(),
                    id: message.metadata["dispatch_id"].as_str()?.into(),
                })
            }
            WsEvent::SwitchHopLimitPaused {
                session_id,
                chain_id,
                hops_used,
                ..
            } => Some(Self::Blocker {
                session: session_id.clone(),
                id: format!("{chain_id}:{hops_used}"),
            }),
            WsEvent::ActivityNotification {
                session_id,
                id,
                kind: ActivityNotificationKind::TurnFailed,
                ..
            } => Some(Self::Turn {
                session: session_id.clone(),
                id: id.clone(),
                failed: true,
            }),
            WsEvent::GitCheckUpdated { session_id, check }
                if check.status == mh_core::GitCheckOutcome::Failed =>
            {
                Some(Self::Check {
                    session: session_id.clone(),
                    head: check.commit_sha.clone(),
                })
            }
            _ => None,
        }
    }

    pub(super) async fn resolve(&self, state: &AppState) -> Option<Value> {
        let session = inbox::load_session(state, self.session()).await.ok()?;
        if session.archived_at.is_some() {
            return None;
        }
        let store = state.switch.store.clone();
        let id = session.id.clone();
        if tokio::task::spawn_blocking(move || store.is_scheduled_review_chat(&id))
            .await
            .ok()?
            .ok()?
        {
            return None;
        }

        let message = match self {
            Self::Blocker { id, .. } => inbox::push_request_target(state, &session.id, id).await?,
            Self::Turn { .. } | Self::Reply { .. } => {
                let (id, failed, chain) = match self {
                    Self::Turn { id, failed, .. } => (id.clone(), *failed, None),
                    Self::Reply { turn, chain, .. } => (turn.clone(), false, Some(chain.clone())),
                    _ => unreachable!(),
                };
                let session = session.id.clone();
                let store = state.switch.store.clone();
                Some(
                    tokio::task::spawn_blocking(move || {
                        let turn = store.get_trajectory(&id).ok()?;
                        let expected = if failed {
                            TurnStatus::Failed
                        } else {
                            TurnStatus::Completed
                        };
                        if turn.session_id != session || turn.status != expected {
                            return None;
                        }
                        let pointer = store.turn_reply_pointer(&session, &id).ok()??;
                        let message = store.get_message(&pointer.0).ok()?;
                        let recovery = &message.metadata["turn_recovery"]["state"];
                        if message.chain_id.starts_with("scheduled_follow_up_")
                            || chain.is_some_and(|chain| message.chain_id != chain)
                            || (failed
                                && matches!(
                                    recovery.as_str(),
                                    Some("stopped" | "resumed" | "handed_off")
                                ))
                            || (failed && store.has_newer_user_message(&session, pointer.1).ok()?)
                        {
                            return None;
                        }
                        if failed && store.resume_notice(&session, &id).ok()?.is_some() {
                            return None;
                        }
                        Some(pointer)
                    })
                    .await
                    .ok()
                    .flatten()?,
                )
            }
            Self::Check { head, .. } => {
                if !session.last_check_status.as_ref().is_some_and(|check| {
                    check.commit_sha == *head && check.status == mh_core::GitCheckOutcome::Failed
                }) {
                    return None;
                }
                let checkout = std::path::Path::new(session.integration_wt_path.as_deref()?);
                if mh_acp::worktree::get_head_sha(checkout).await.as_deref() != Some(head.as_str())
                {
                    return None;
                }
                let (store, id, key) = (
                    state.switch.store.clone(),
                    session.id.clone(),
                    self.snooze_key(),
                );
                if tokio::task::spawn_blocking(move || store.inbox_follow_up_dismissed(&id, &key))
                    .await
                    .ok()?
                    .ok()?
                {
                    return None;
                }
                None
            }
            Self::Review { base, head, .. } => {
                let review = inbox::review::review(state, &session).await.ok()??;
                if review.state != inbox::review::ReviewState::Ready
                    || !review
                        .revision
                        .is_some_and(|revision| revision.base == *base && revision.head == *head)
                {
                    return None;
                }
                let (store, id, key) = (
                    state.switch.store.clone(),
                    session.id.clone(),
                    format!("review:{head}"),
                );
                if tokio::task::spawn_blocking(move || store.inbox_follow_up_dismissed(&id, &key))
                    .await
                    .ok()?
                    .ok()?
                {
                    return None;
                }
                None
            }
        };
        Some(json!({
            "session_id": session.id, "project_id": session.project_id, "title": session.title,
            "parent_id": session.side_chat_parent_id, "kind": self.kind(),
            "message": message.map(|(id, seq)| json!({"id": id, "seq": seq})),
            "request_id": match self { Self::Blocker { id, .. } => Some(id), _ => None },
            "diff": matches!(self, Self::Check { .. } | Self::Review { .. }),
            "snoozable": self.kind() != Kind::Reply,
        }))
    }
}
