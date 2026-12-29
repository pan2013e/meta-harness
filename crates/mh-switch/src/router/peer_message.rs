use super::*;

impl ChainState {
    pub(super) fn queue_peer_handoff(&mut self, spec: DispatchTaskSpec, message: Arc<ChatMessage>) {
        self.peer_handoffs
            .entry(spec.target)
            .or_default()
            .push(message);
    }

    pub(super) fn pending_peer_handoffs(
        &self,
        target: &str,
        trigger_seq: i64,
    ) -> Option<Vec<Arc<ChatMessage>>> {
        if !self
            .peer_handoffs
            .get(target)?
            .iter()
            .any(|message| message.seq == trigger_seq)
        {
            return None;
        }
        let mut messages = self.peer_handoffs.get(target)?.clone();
        messages.sort_unstable_by_key(|message| message.seq);
        Some(messages)
    }

    pub(super) fn record_peer_handoff_recovery(
        &mut self,
        target: &str,
        batch: &[Arc<ChatMessage>],
    ) {
        if let Some(messages) = self.peer_handoffs.get_mut(target) {
            messages.retain(|message| !batch.iter().any(|saved| saved.seq == message.seq));
            if messages.is_empty() {
                self.peer_handoffs.remove(target);
            }
        }
    }
}

impl SwitchEngine {
    pub(crate) async fn send_peer_message(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        to: Vec<String>,
        content: String,
        turn: &ActiveMemberTurn,
    ) -> Result<Value, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let members = self.store.list_members(session_id)?;
        let valid_handles: HashSet<String> = members.iter().map(|m| m.handle.clone()).collect();
        let chain_id = &turn.chain_id;

        let mentioned = parse_mentions(&content, &valid_handles);
        let mut target_handles = Vec::new();
        for handle in to
            .into_iter()
            .chain(mentioned.targets.into_iter().map(|target| target.handle))
        {
            if valid_handles.contains(&handle)
                && handle != caller
                && !target_handles.contains(&handle)
            {
                target_handles.push(handle);
            }
        }
        if !target_handles.is_empty() {
            let available = self.available_members(&members).await;
            validate_available_targets(target_handles.iter().map(String::as_str), &available)?;
        }

        let sender_kind = if self.tool_scope(&session, caller).await.is_orchestrator {
            SenderKind::Orchestrator
        } else {
            SenderKind::Member
        };

        // An orchestrator can delegate by direct handoff as well as by card.
        // Explicit overrides in the current chain still take priority at launch.
        let direct = if sender_kind == SenderKind::Orchestrator && !target_handles.is_empty() {
            self.store.direct_settings(session_id)?
        } else {
            HashMap::new()
        };

        let mut message = None;
        self.with_active_mcp_turn(session_id, caller, turn, || {
            message = Some(self.store.append_message(NewMessageParams {
                id: None,
                session_id: session_id.to_string(),
                chain_id: chain_id.clone(),
                parent_msg_id: None,
                sender_kind,
                sender_id: caller.to_string(),
                recipients: target_handles.clone(),
                kind: MessageKind::Text,
                content,
                turn_id: Some(turn.turn_id.clone()),
                metadata: json!({ "via": "mcp_chat_send_message" }),
            })?);
            Ok(())
        })
        .await?;
        let msg = message.ok_or(SwitchError::Cancelled)?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: msg.clone(),
        });

        if !target_handles.is_empty() {
            let peer_message = Arc::new(msg.clone());
            let dispatches = target_handles
                .into_iter()
                .map(|target| {
                    let mut spec = DispatchTaskSpec {
                        access: mh_core::AccessScopeSpec {
                            read_only: turn.task_read_only,
                            ..Default::default()
                        },
                        model: None,
                        effort: None,
                        target,
                        task_brief: String::new(),
                        mode: "parallel".into(),
                    };
                    dispatch::apply_member_selection(&mut spec, &direct);
                    QueuedDispatch {
                        spec,
                        peer_message: Some(Arc::clone(&peer_message)),
                    }
                })
                .collect();
            match self
                .enqueue_dispatch_batch(session_id, chain_id, dispatches, &[])
                .await
            {
                Ok(()) => {}
                Err(SwitchError::HopLimitReached { .. }) => {
                    return Ok(json!({
                        "message_id":msg.id, "seq":msg.seq, "recipients":msg.recipients,
                        "posted": true, "dispatch":"paused_at_hop_limit", "chain_id":chain_id,
                        "owner_action":"Continue", "detail":"Posted. The owner can select Continue to start the queued handoff. Do not resend or relay it."
                    }));
                }
                Err(error) => return Err(error),
            }
        }

        Ok(json!({"message_id":msg.id, "seq":msg.seq, "recipients":msg.recipients, "posted":true}))
    }
}
