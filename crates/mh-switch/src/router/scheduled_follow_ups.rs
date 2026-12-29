use super::*;
use mh_core::job_schedule::{ScheduledJob, ScheduledJobSettings, ScheduledJobTarget};

impl SwitchEngine {
    pub(crate) async fn save_automatic_follow_up(
        &self,
        session_id: &str,
        caller: &str,
        turn: &ActiveMemberTurn,
        project_id: &str,
        mut settings: ScheduledJobSettings,
    ) -> Result<Option<ScheduledJob>, SwitchError> {
        let mut outcome = None;
        self.with_active_mcp_chain(session_id, caller, turn, |chain| {
            let chain = chain.ok_or(SwitchError::Cancelled)?;
            let budget = chain.request.budget;
            let remaining = budget.max_hops.saturating_sub(budget.hops_used);
            if remaining == 0 {
                outcome = Some(None);
                return Ok(());
            }
            if let ScheduledJobTarget::FollowUp { remaining_hops, .. } = &mut settings.target {
                *remaining_hops = Some(remaining - 1);
            }
            settings.enabled = true;
            let job = self.store.save_self_follow_up(
                &mut chain.request,
                project_id,
                settings,
                chrono::Utc::now(),
            )?;
            outcome = Some(Some(job));
            Ok(())
        })
        .await?;
        outcome.ok_or(SwitchError::Cancelled)
    }

    pub async fn execute_scheduled_follow_up(
        self: &Arc<Self>,
        session: &Session,
        run_id: &str,
        settings: &ScheduledJobSettings,
        stop: impl std::future::Future<Output = ()> + Send,
    ) -> Result<(), SwitchError> {
        let ScheduledJobTarget::FollowUp {
            handle,
            adapter_id,
            access,
            remaining_hops,
            ..
        } = &settings.target
        else {
            return Err(SwitchError::Validation("Expected a chat follow-up.".into()));
        };
        let member = self.store.get_member(&session.id, handle)?;
        if session.archived_at.is_some()
            || session.side_chat_parent_id.is_some()
            || member.adapter_id != *adapter_id
        {
            return Err(SwitchError::Validation(
                "The original chat or member is no longer available.".into(),
            ));
        }

        let runtime = self.runtime(&session.id).await?;
        let chain_id = format!("scheduled_follow_up_{run_id}");
        let mut session_signal = runtime.cancel_signal.subscribe();
        let (signal, _) = watch::channel(*session_signal.borrow_and_update());
        let message = {
            let _gate = self.scheduled_run_gate.lock().await;
            if !self.store.scheduled_run_is_running(run_id)? {
                return Err(SwitchError::Cancelled);
            }
            self.store.link_scheduled_run_session(run_id, &session.id)?;
            self.store.append_message(NewMessageParams {
                id: None,
                session_id: session.id.clone(),
                chain_id: chain_id.clone(),
                parent_msg_id: None,
                sender_kind: SenderKind::System,
                sender_id: "scheduler".into(),
                recipients: vec![handle.clone()],
                kind: MessageKind::SystemNotice,
                content: format!("Scheduled follow-up for @{handle} · {}", settings.title),
                turn_id: None,
                metadata: json!({"scheduled_run_id": run_id}),
            })?
        };
        let message_id = message.id.clone();
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
        let max_hops = session.max_hops.max(1);
        let _chain = self
            .chain_task(
                &runtime,
                &session.id,
                &chain_id,
                remaining_hops.unwrap_or(max_hops).min(max_hops),
            )
            .await?;
        let mut turn = self.execute_member_turn_with_context(
            &session.id,
            &chain_id,
            DispatchTaskSpec {
                target: handle.clone(),
                model: None,
                effort: None,
                task_brief: settings.instruction.clone(),
                mode: "parallel".into(),
                access: Default::default(),
            },
            TurnPurpose::ScheduledFollowUp,
            TurnContext::ScheduledFollowUp {
                cancellation: signal.clone(),
                message_id,
                run_id: run_id.into(),
                adapter_id: adapter_id.clone(),
                inherited_access: access.clone(),
            },
        );
        tokio::select! {
            biased;
            () = async {
                tokio::select! {
                    _ = stop => {}
                    _ = session_signal.changed() => {}
                }
            } => {
                signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                turn.await.map(|_| ())
            }
            result = &mut turn => result.map(|_| ()),
        }
    }
}
