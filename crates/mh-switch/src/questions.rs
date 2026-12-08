use std::collections::{HashMap, HashSet};

use mh_core::{
    ChatMessage, MessageKind, Question, QuestionAction, QuestionResponse, SenderKind, WsEvent,
};
use mh_store::NewMessageParams;
use serde_json::json;
use tokio::sync::oneshot;

use crate::{SwitchEngine, SwitchError};

#[derive(Default)]
pub(crate) struct UserQuestions {
    pub active_turns: HashSet<String>,
    pending: HashMap<String, PendingQuestion>,
}

impl UserQuestions {
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.active_turns.is_empty() && self.pending.is_empty()
    }
}

struct PendingQuestion {
    turn_id: String,
    question: Question,
    reply: oneshot::Sender<QuestionResponse>,
}

impl SwitchEngine {
    pub(crate) async fn monitor_questions(&self, id: &str) -> Vec<serde_json::Value> {
        let Some(runtime) = self.get_runtime(id).await else {
            return Vec::new();
        };
        runtime
            .user_questions
            .lock()
            .await
            .pending
            .iter()
            .map(|(id, entry)| {
                json!({
                    "id": id, "turn_id": entry.turn_id, "question": entry.question,
                })
            })
            .collect()
    }

    pub(crate) async fn ask_user(
        &self,
        session_id: &str,
        caller: &str,
        question: Question,
    ) -> Result<QuestionResponse, SwitchError> {
        let runtime = self.get_runtime(session_id).await.ok_or_else(|| {
            SwitchError::Validation("Questions require an active chat turn.".into())
        })?;
        let turn_id = runtime
            .member_statuses
            .read()
            .await
            .get(caller)
            .and_then(|(_, turn)| turn.clone())
            .ok_or_else(|| {
                SwitchError::Validation("Questions require an active chat turn.".into())
            })?;
        let chain_id = self.active_chain_for_member(session_id, caller).await;
        let (reply, awaiting) = oneshot::channel();
        let mut state = runtime.user_questions.lock().await;
        if !state.active_turns.contains(&turn_id) {
            return Err(SwitchError::Validation(
                "Questions require an active chat turn.".into(),
            ));
        }
        if state.pending.values().any(|entry| entry.turn_id == turn_id) {
            return Err(SwitchError::Validation(
                "Wait for the current answer before asking another question.".into(),
            ));
        }
        let message = self.store.append_message(NewMessageParams {
            id: None, session_id: session_id.into(), chain_id, parent_msg_id: None,
            sender_kind: SenderKind::Member, sender_id: caller.into(), recipients: Vec::new(),
            kind: MessageKind::UserQuestion, content: question.message.clone(), turn_id: Some(turn_id.clone()),
            metadata: json!({ "fields": question.fields, "question_state": "pending", "turn_complete": false }),
        })?;
        state.pending.insert(
            message.id.clone(),
            PendingQuestion {
                turn_id,
                question,
                reply,
            },
        );
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
        drop(state);
        Ok(awaiting.await.unwrap_or(QuestionResponse {
            action: QuestionAction::Cancel,
            content: None,
        }))
    }

    pub async fn answer_question(
        &self,
        session_id: &str,
        id: &str,
        mut answer: QuestionResponse,
    ) -> Result<ChatMessage, SwitchError> {
        let runtime = self
            .get_runtime(session_id)
            .await
            .ok_or_else(|| SwitchError::NotFound("This question is no longer open.".into()))?;
        let mut state = runtime.user_questions.lock().await;
        let request = state
            .pending
            .get(id)
            .ok_or_else(|| SwitchError::NotFound("This question is no longer open.".into()))?;
        request
            .question
            .validate(&mut answer)
            .map_err(SwitchError::Validation)?;
        let original = self.store.get_message(id)?;
        let mut metadata = original.metadata;
        metadata["question_state"] = json!(answer.action);
        if let Some(content) = &answer.content {
            metadata["answer"] = json!(content);
        }
        let message = self.store.resolve_question(id, &metadata)?;
        if let Some(entry) = state.pending.remove(id) {
            let _ = entry.reply.send(answer);
        }
        let _ = self.events_tx.send(WsEvent::ChatMessageCompleted {
            message: message.clone(),
        });
        Ok(message)
    }

    pub(crate) async fn close_questions(&self, session_id: &str, turn: Option<&str>) {
        let Some(runtime) = self.get_runtime(session_id).await else {
            return;
        };
        let ids = {
            let mut state = runtime.user_questions.lock().await;
            if let Some(turn) = turn {
                state.active_turns.remove(turn);
            } else {
                state.active_turns.clear();
            }
            state
                .pending
                .iter()
                .filter(|(_, entry)| turn.is_none_or(|turn| entry.turn_id == turn))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        };
        for id in ids {
            if self
                .answer_question(
                    session_id,
                    &id,
                    QuestionResponse {
                        action: QuestionAction::Cancel,
                        content: None,
                    },
                )
                .await
                .is_err()
            {
                runtime.user_questions.lock().await.pending.remove(&id);
            }
        }
    }

    pub async fn mark_inactive_questions(&self, session_id: &str, messages: &mut [ChatMessage]) {
        if !messages
            .iter()
            .any(|message| message.kind == MessageKind::UserQuestion)
        {
            return;
        }
        let runtime = self.get_runtime(session_id).await;
        let state = match &runtime {
            Some(runtime) => Some(runtime.user_questions.lock().await),
            None => None,
        };
        for message in messages {
            if message.kind == MessageKind::UserQuestion
                && message.metadata["question_state"] == "pending"
                && !state
                    .as_ref()
                    .is_some_and(|state| state.pending.contains_key(&message.id))
            {
                if let Ok(current) = self.store.get_message(&message.id) {
                    message.metadata = current.metadata;
                }
                if message.metadata["question_state"] == "pending" {
                    message.metadata["question_state"] = json!("cancel");
                }
            }
        }
    }
}
