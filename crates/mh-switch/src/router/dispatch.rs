use super::*;

/// A selection belongs to one target. Replace the model and effort together,
/// including a missing component, so different sources never form a mixed pair.
pub(super) fn apply_member_selection(
    task: &mut DispatchTaskSpec,
    selections: &HashMap<String, TurnModelSelection>,
) {
    if let Some(selection) = selections.get(&task.target) {
        task.model.clone_from(&selection.model);
        task.effort.clone_from(&selection.effort);
    }
}

impl SwitchEngine {
    async fn validate_dispatch_targets<'a>(
        &self,
        session_id: &str,
        targets: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), SwitchError> {
        let members = self.store.list_members(session_id)?;
        let available = self.available_members(&members).await;
        validate_available_targets(targets, &available)
    }

    pub async fn submit_orchestrator_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        rationale: String,
        dispatches: Vec<DispatchTaskSpec>,
    ) -> Result<String, SwitchError> {
        self.submit_dispatch(session_id, caller, rationale, dispatches, None)
            .await
    }

    pub(crate) async fn submit_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        rationale: String,
        mut dispatches: Vec<DispatchTaskSpec>,
        turn: Option<&ActiveMemberTurn>,
    ) -> Result<String, SwitchError> {
        let session = self.store.get_session(session_id)?;
        // Resolve once so the card, the persisted confirmation and the eventual
        // executor all agree, including after a restart or hop-limit pause.
        let direct = self.store.direct_settings(session_id)?;
        for dispatch in &mut dispatches {
            dispatch.target = dispatch.target.trim().trim_start_matches('@').to_string();
            apply_member_selection(dispatch, &direct);
            dispatch.access.read_only |= turn.is_some_and(|turn| turn.task_read_only);
            dispatch.access = std::mem::take(&mut dispatch.access)
                .validate()
                .map_err(|error| SwitchError::Validation(error.to_string()))?;
        }
        self.validate_dispatch_targets(
            session_id,
            dispatches.iter().map(|task| task.target.as_str()),
        )
        .await?;
        let chain_id = if let Some(turn) = turn {
            self.require_active_mcp_turn(session_id, caller, Some(turn))
                .await?
                .chain_id
        } else {
            self.active_chain_for_member(session_id, caller).await
        };
        let rt = self.runtime(session_id).await?;
        let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
        let _task = self
            .chain_task(&rt, session_id, &chain_id, max_hops)
            .await?;
        // Serialize publication with Stop All so a cancelled turn cannot leave a
        // newly actionable card behind after its chain has been stopped.
        let chains = rt.chains.lock().await;
        if chains
            .get(&chain_id)
            .is_some_and(|chain| chain.request.stopped)
            || turn.is_some_and(|turn| turn.cancellation.has_changed().unwrap_or(true))
        {
            return Err(SwitchError::Cancelled);
        }
        if turn.is_some() {
            rt.orchestrator_dispatched_turn
                .lock()
                .await
                .insert(chain_id.clone());
        }

        let dispatch_id = format!("dsp_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let status = if session.confirm_before_dispatch {
            "awaiting_confirmation"
        } else {
            "pending"
        };

        let recipients: Vec<String> = dispatches.iter().map(|d| d.target.clone()).collect();
        let card = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.to_string(),
            chain_id: chain_id.clone(),
            parent_msg_id: None,
            sender_kind: SenderKind::Orchestrator,
            sender_id: caller.to_string(),
            recipients,
            kind: MessageKind::DispatchCard,
            content: rationale.clone(),
            turn_id: turn.map(|turn| turn.turn_id.clone()),
            metadata: json!({
                "dispatch_id": dispatch_id,
                "status": status,
                "dispatches": dispatches,
            }),
        })?;
        let pending = PendingDispatch {
            dispatch_id: dispatch_id.clone(),
            message_id: card.id.clone(),
            chain_id: chain_id.clone(),
            caller: caller.to_string(),
            rationale,
            dispatches: dispatches.clone(),
        };

        if session.confirm_before_dispatch {
            rt.pending_dispatches
                .lock()
                .await
                .insert(dispatch_id.clone(), pending.clone());
        }
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: card.clone(),
        });
        let _ = self.events_tx.send(WsEvent::SwitchDispatchDecided {
            session_id: session_id.to_string(),
            dispatch_id: dispatch_id.clone(),
            message_id: card.id.clone(),
            status: status.into(),
            rationale: pending.rationale.clone(),
            dispatches: dispatches.clone(),
        });
        drop(chains);

        if !session.confirm_before_dispatch {
            self.launch_dispatch_tasks(session_id, pending, &card)
                .await?;
        }

        Ok(dispatch_id)
    }

    pub async fn confirm_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        dispatch_id: &str,
    ) -> Result<(), SwitchError> {
        let (card, pending, _task) = self
            .take_dispatch_decision(session_id, dispatch_id, "pending")
            .await?;
        self.launch_dispatch_tasks(session_id, pending, &card).await
    }

    async fn take_dispatch_decision(
        &self,
        session_id: &str,
        dispatch_id: &str,
        status: &str,
    ) -> Result<(ChatMessage, PendingDispatch, Option<ChainTask>), SwitchError> {
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Cancelled);
        }
        let rt = self.runtime(session_id).await?;
        let mut chains = rt.chains.lock().await;
        let mut pending_dispatches = rt.pending_dispatches.lock().await;
        let (card, payload) = self
            .store
            .take_awaiting_dispatch(session_id, dispatch_id, status)?
            .ok_or_else(|| SwitchError::NotFound(format!("dispatch {dispatch_id}")))?;
        let pending = pending_dispatches
            .remove(dispatch_id)
            .unwrap_or_else(|| PendingDispatch {
                dispatch_id: payload.dispatch_id,
                message_id: card.id.clone(),
                chain_id: card.chain_id.clone(),
                caller: card.sender_id.clone(),
                rationale: card.content.clone(),
                dispatches: payload.dispatches,
            });
        let task = if status == "pending" {
            Some(
                self.request_queue(
                    &mut chains,
                    session_id,
                    &pending.chain_id,
                    RequestBudget::new(session.max_hops.max(1)),
                )?
                .reserve(),
            )
        } else {
            None
        };
        Ok((card, pending, task))
    }

    pub(super) fn update_dispatch_status(
        &self,
        pending: &PendingDispatch,
        status: &str,
    ) -> Result<(), SwitchError> {
        let updated = self.store.update_message(
            &pending.message_id,
            &pending.rationale,
            Some(json!({
                "dispatch_id": pending.dispatch_id,
                "status": status,
                "dispatches": pending.dispatches,
            })),
        )?;
        self.publish_dispatch_status(updated, pending, status);
        Ok(())
    }

    fn publish_dispatch_status(
        &self,
        message: ChatMessage,
        pending: &PendingDispatch,
        status: &str,
    ) {
        let session_id = message.session_id.clone();
        let _ = self
            .events_tx
            .send(WsEvent::ChatMessageCompleted { message });
        let _ = self.events_tx.send(WsEvent::SwitchDispatchDecided {
            session_id,
            dispatch_id: pending.dispatch_id.clone(),
            message_id: pending.message_id.clone(),
            status: status.into(),
            rationale: pending.rationale.clone(),
            dispatches: pending.dispatches.clone(),
        });
    }

    pub async fn cancel_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        dispatch_id: &str,
    ) -> Result<(), SwitchError> {
        let (message, pending, _) = self
            .take_dispatch_decision(session_id, dispatch_id, "cancelled")
            .await?;
        self.publish_dispatch_status(message, &pending, "cancelled");
        self.schedule_reports();
        Ok(())
    }

    async fn launch_dispatch_tasks(
        self: &Arc<Self>,
        session_id: &str,
        pending: PendingDispatch,
        card: &ChatMessage,
    ) -> Result<(), SwitchError> {
        let source = card.turn_id.as_ref().map(|_| card.id.clone());
        self.enqueue_dispatch_batch(
            session_id,
            &pending.chain_id,
            pending
                .dispatches
                .iter()
                .cloned()
                .map(|spec| QueuedDispatch {
                    spec,
                    origin: DispatchOrigin::Card(source.clone()),
                })
                .collect(),
            std::slice::from_ref(&pending),
        )
        .await
    }

    pub(super) async fn enqueue_dispatch_batch(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        dispatches: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
    ) -> Result<(), SwitchError> {
        let result = async {
            let runtime = self.runtime(session_id).await?;
            let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
            let task = self
                .chain_task(&runtime, session_id, chain_id, max_hops)
                .await?;
            self.validate_dispatch_targets(
                session_id,
                dispatches
                    .iter()
                    .map(|dispatch| dispatch.spec.target.as_str()),
            )
            .await?;
            self.try_consume_hop(session_id, chain_id, dispatches.clone(), cards, None)
                .await?;
            Ok(task)
        }
        .await;
        let status = match &result {
            Ok(_) => Some("dispatched"),
            Err(SwitchError::Cancelled) => Some("cancelled"),
            Err(SwitchError::HopLimitReached { .. }) => None,
            Err(_) => Some("failed"),
        };
        if let Some(status) = status {
            for card in cards {
                self.update_dispatch_status(card, status)?;
            }
            if let Err(error) = &result {
                let reason = error.to_string();
                for card in cards {
                    self.store.fail_pending_handoffs(
                        session_id,
                        &card.message_id,
                        None,
                        &reason,
                    )?;
                }
                for dispatch in &dispatches {
                    if let DispatchOrigin::Peer(message) = &dispatch.origin {
                        self.store
                            .fail_pending_handoffs(session_id, &message.id, None, &reason)?;
                    }
                }
                self.schedule_reports();
            }
        }
        let task = result?;

        let mut sequential = Vec::new();
        for QueuedDispatch { spec, origin } in dispatches {
            let context = match origin {
                DispatchOrigin::Peer(message) => TurnContext::PeerHandoff(message),
                DispatchOrigin::Card(Some(id)) => TurnContext::DispatchCard(id),
                DispatchOrigin::Card(None) => TurnContext::FollowUp,
            };
            if spec.mode == "sequential" {
                sequential.push((spec, context));
            } else {
                let engine = Arc::clone(self);
                let sid = session_id.to_string();
                let cid = chain_id.to_string();
                let target = spec.target.clone();
                let queued = task.clone();
                tokio::spawn(async move {
                    let _task = queued;
                    match engine
                        .execute_member_turn_with_context(
                            &sid,
                            &cid,
                            spec,
                            TurnPurpose::AgentDispatch,
                            context,
                        )
                        .await
                    {
                        Ok(_) | Err(SwitchError::Cancelled) => {}
                        Err(error) => {
                            warn!(%error, session_id = %sid, chain_id = %cid, target = %target, "spawned dispatch turn failed");
                        }
                    }
                });
            }
        }

        if !sequential.is_empty() {
            let engine = Arc::clone(self);
            let sid = session_id.to_string();
            let cid = chain_id.to_string();
            tokio::spawn(async move {
                let _task = task;
                let mut remaining = sequential.into_iter();
                while let Some((spec, context)) = remaining.next() {
                    if engine
                        .execute_member_turn_with_context(
                            &sid,
                            &cid,
                            spec,
                            TurnPurpose::AgentDispatch,
                            context,
                        )
                        .await
                        .is_err()
                    {
                        for (spec, context) in remaining {
                            if let TurnContext::DispatchCard(message) = context
                                && let Err(error) = engine.store.fail_pending_handoffs(
                                    &sid,
                                    &message,
                                    Some(&spec.target),
                                    "An earlier sequential assignment failed.",
                                )
                            {
                                warn!(%error, "Could not close an unstarted sequential assignment");
                            }
                        }
                        engine.schedule_reports();
                        break;
                    }
                }
            });
        }

        Ok(())
    }

    pub(super) fn stop_requests(&self, session_id: &str, ids: &[&str]) -> bool {
        match self.store.stop_requests(session_id, ids) {
            Ok(stopped) => {
                let requests = stopped
                    .request_ids
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                self.publish_chat_turns(session_id, &requests);
                for message in stopped.cards {
                    if let Ok(payload) = serde_json::from_value::<mh_store::PendingDispatchPayload>(
                        message.metadata.clone(),
                    ) {
                        let pending = PendingDispatch {
                            dispatch_id: payload.dispatch_id,
                            message_id: message.id.clone(),
                            chain_id: message.chain_id.clone(),
                            caller: message.sender_id.clone(),
                            rationale: message.content.clone(),
                            dispatches: payload.dispatches,
                        };
                        self.publish_dispatch_status(message, &pending, "cancelled");
                    } else {
                        let _ = self
                            .events_tx
                            .send(WsEvent::ChatMessageCompleted { message });
                    }
                }
                true
            }
            Err(error) => {
                warn!(%error, "Could not persist Stop and cancel awaiting dispatch cards");
                false
            }
        }
    }
}
