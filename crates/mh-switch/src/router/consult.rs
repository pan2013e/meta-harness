use super::*;

impl SwitchEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_peer_consult_task(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        target: &str,
        question: &str,
        context_turn_id: Option<String>,
        mut turn: ActiveMemberTurn,
        mut dropped: oneshot::Receiver<()>,
    ) -> Result<Value, SwitchError> {
        if self.store.get_session(session_id)?.isolation_mode == IsolationMode::SharedCwd {
            return Err(SwitchError::Validation(
                "Synchronous consultations require isolated worktrees. Use chat_send_message in shared folder sessions.".into(),
            ));
        }
        let member = self.store.get_member(session_id, target)?;
        let available = self.available_members(&[member]).await;
        validate_available_targets([target], &available)?;
        let chain_id = &turn.chain_id;
        self.require_active_mcp_turn(session_id, caller, Some(&turn))
            .await?;

        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or(SwitchError::Cancelled)?;
        {
            let mut dag = rt.wait_for_graph.lock().await;
            if let Err(cycle) = dag.try_acquire_edge(caller, target) {
                return Err(SwitchError::CycleDetected(cycle));
            }
        }

        // Guard ensuring DAG edge always releases even if task cancels/errors
        struct DagReleaseGuard {
            rt: Arc<SessionRuntime>,
            caller: String,
            target: String,
            released: bool,
        }
        impl DagReleaseGuard {
            async fn release(mut self) {
                self.rt
                    .wait_for_graph
                    .lock()
                    .await
                    .release_edge(&self.caller, &self.target);
                self.released = true;
            }
        }
        impl Drop for DagReleaseGuard {
            fn drop(&mut self) {
                if self.released {
                    return;
                }
                if let Ok(mut graph) = self.rt.wait_for_graph.try_lock() {
                    graph.release_edge(&self.caller, &self.target);
                    return;
                }
                let rt = Arc::clone(&self.rt);
                let c = self.caller.clone();
                let t = self.target.clone();
                tokio::spawn(async move {
                    rt.wait_for_graph.lock().await.release_edge(&c, &t);
                });
            }
        }
        let dag_guard = DagReleaseGuard {
            rt: Arc::clone(&rt),
            caller: caller.to_string(),
            target: target.to_string(),
            released: false,
        };

        self.require_active_mcp_turn(session_id, caller, Some(&turn))
            .await?;
        if !matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(SwitchError::Cancelled);
        }
        // Dependent readers can use their ancestor's checkout reservation while
        // that turn waits for the answer. Queued writers cannot intervene.
        let dependent = turn
            .checkout
            .as_ref()
            .map(|checkout| Arc::clone(&checkout.dependents).try_read_owned())
            .transpose()
            .map_err(|_| SwitchError::Cancelled)?;
        self.try_consume_hop(session_id, chain_id, vec![], &[], None)
            .await?;
        let q_msg = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.to_string(),
            chain_id: chain_id.clone(),
            parent_msg_id: None,
            sender_kind: SenderKind::Member,
            sender_id: caller.to_string(),
            recipients: vec![target.to_string()],
            kind: MessageKind::ConsultThread,
            content: question.to_string(),
            turn_id: context_turn_id.clone(),
            metadata: json!({
                "consult_role": "question",
                "caller": caller,
                "target": target,
            }),
        })?;
        let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
            session_id: session_id.to_string(),
            message: q_msg.clone(),
        });

        self.update_consult_status(session_id, caller, &turn.turn_id, MemberStatus::Consulting)
            .await;

        let timeout_secs = self
            .config
            .read()
            .await
            .switch
            .peer_consult_timeout_secs
            .max(10);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        let brief = if let Some(ctid) = &context_turn_id {
            format!(
                "[Consult from @{caller}] {question}\n(Context turn_id: {ctid}; you may call `trajectory_read` if needed. Answer concisely.)"
            )
        } else {
            format!("[Consult from @{caller}] {question}\n(Answer concisely.)")
        };

        let brief = format!("{brief}\nAnswer directly. Do not write a plan or call ExitPlanMode.");

        let (signal, _) = watch::channel(turn.cancel_epoch);
        let child = self.execute_member_turn_with_context(
            session_id,
            chain_id,
            DispatchTaskSpec {
                access: Default::default(),
                target: target.to_string(),
                model: None,
                effort: None,
                task_brief: brief,
                mode: "parallel".into(),
            },
            TurnPurpose::PeerConsult {
                caller: caller.to_string(),
                deadline,
            },
            TurnContext::Consult {
                caller_turn_id: turn.turn_id.clone(),
                cancellation: signal.clone(),
                checkout: turn.checkout.clone(),
            },
        );
        tokio::pin!(child);
        let result = tokio::select! {
            biased;
            _ = &mut dropped => None,
            _ = turn.finished.changed() => None,
            _ = turn.cancellation.changed() => None,
            result = &mut child => Some(result),
        };
        let result = match result {
            Some(result) => result,
            None => {
                signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                let _ = child.await;
                Err(SwitchError::Cancelled)
            }
        };
        // Release the graph edge and checkout before the caller receives its answer.
        dag_guard.release().await;
        drop(dependent);
        let result = match result {
            Ok(_)
                if self
                    .require_active_mcp_turn(session_id, caller, Some(&turn))
                    .await
                    .is_err()
                    || !matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Empty)) =>
            {
                Err(SwitchError::Cancelled)
            }
            result => result,
        };

        if let Err(error) = &result {
            let status = match error {
                SwitchError::Timeout(_) | SwitchError::Acp(AcpError::Timeout(_)) => "Timed out",
                SwitchError::Cancelled | SwitchError::Acp(AcpError::Cancelled) => "Cancelled",
                _ => "Failed",
            };
            let mut metadata = q_msg.metadata.clone();
            metadata["consult_status"] = json!(status);
            if let Ok(message) =
                self.store
                    .update_message(&q_msg.id, &q_msg.content, Some(metadata))
            {
                let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
                    session_id: session_id.to_string(),
                    message,
                });
            }
        }
        self.update_consult_status(session_id, caller, &turn.turn_id, MemberStatus::Thinking)
            .await;

        match result {
            Ok((turn_id, answer)) => {
                let a_msg = self.store.append_message(NewMessageParams {
                    id: None,
                    session_id: session_id.to_string(),
                    chain_id: chain_id.clone(),
                    parent_msg_id: Some(q_msg.id.clone()),
                    sender_kind: SenderKind::Member,
                    sender_id: target.to_string(),
                    recipients: vec![caller.to_string()],
                    kind: MessageKind::ConsultThread,
                    content: answer.clone(),
                    turn_id: Some(turn_id.clone()),
                    metadata: json!({
                        "consult_role": "answer",
                        "caller": caller,
                        "target": target,
                    }),
                })?;
                let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
                    session_id: session_id.to_string(),
                    message: a_msg,
                });
                Ok(json!({
                    "target": target,
                    "turn_id": turn_id,
                    "answer": answer,
                }))
            }
            Err(SwitchError::Timeout(_) | SwitchError::Acp(AcpError::Timeout(_))) => {
                Err(SwitchError::Timeout(format!(
                    "peer_consult to @{target} timed out after {timeout_secs}s"
                )))
            }
            Err(e) => Err(e),
        }
    }

    async fn update_consult_status(
        &self,
        session_id: &str,
        caller: &str,
        turn_id: &str,
        status: MemberStatus,
    ) {
        let Some(rt) = self.get_runtime(session_id).await else {
            return;
        };
        let chain_id = rt.active_member_chain.read().await.get(caller).cloned();
        let mut statuses = rt.member_statuses.write().await;
        let graph = rt.wait_for_graph.lock().await;
        if status == MemberStatus::Thinking && graph.has_pending_consult(caller) {
            return;
        }
        let Some((current, id)) = statuses.get_mut(caller) else {
            return;
        };
        if id.as_deref() != Some(turn_id) {
            return;
        }
        *current = status;
        self.publish_member_status(session_id, caller, status, id.clone(), chain_id);
    }
}
