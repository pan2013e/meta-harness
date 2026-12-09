use mh_acp::supervisor::{
    HarnessConversationAction, OneOffConversationObserver, update_harness_conversations,
};
use mh_store::{Store, StoreError};

use crate::SwitchEngine;

pub(crate) struct ConversationRecorder(pub Store);

impl OneOffConversationObserver for ConversationRecorder {
    fn created(&self, adapter: &str, reference: &str) {
        let now = chrono::Utc::now().timestamp_millis();
        if let Err(error) = self.0.enqueue_conversation_cleanup(
            adapter,
            reference,
            "ephemeral",
            "delete",
            now + 86_400_000,
        ) {
            tracing::warn!(%adapter, %error, "Could not record a one-off harness conversation");
        }
    }

    fn cleaned(&self, adapter: &str, reference: &str) {
        if let Err(error) = self.0.remove_one_off_conversation(adapter, reference) {
            tracing::warn!(%adapter, %error, "Could not clear the completed harness conversation cleanup");
        }
    }
}

impl SwitchEngine {
    pub async fn retry_harness_conversation_cleanup(&self) -> Result<(), StoreError> {
        let now = chrono::Utc::now().timestamp_millis();
        let adapters = self.config.read().await.adapters.clone();
        for entry in self.store.next_conversation_cleanup(now)? {
            let Ok(_idle) = self
                .supervisor
                .adapter_activity(&entry.adapter_id)
                .await
                .try_write_owned()
            else {
                continue;
            };
            let Some(adapter) = adapters
                .get(&entry.adapter_id)
                .filter(|adapter| adapter.enabled)
            else {
                continue;
            };
            let action = match entry.action.as_str() {
                "archive" => HarnessConversationAction::Archive,
                "restore" => HarnessConversationAction::Restore,
                _ => HarnessConversationAction::Delete,
            };
            if self
                .supervisor
                .conversation_is_loaded(&entry.adapter_id, &entry.reference)
                .await
            {
                continue;
            }
            let complete = update_harness_conversations(
                adapter,
                action,
                std::slice::from_ref(&entry.reference),
            )
            .await;
            if complete && matches!(action, HarnessConversationAction::Delete) {
                self.store
                    .record_deleted_conversation(&entry.adapter_id, &entry.reference)?;
                continue;
            }
            self.store.finish_conversation_cleanup(
                &entry,
                chrono::Utc::now().timestamp_millis(),
                (!complete).then_some("The harness did not complete the conversation operation."),
            )?;
        }
        Ok(())
    }
}
