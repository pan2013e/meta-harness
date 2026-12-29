use super::*;

impl SessionRuntime {
    pub(super) async fn chain_task(
        &self,
        chain_id: &str,
        max_hops: u32,
    ) -> Result<ChainTask, SwitchError> {
        let mut chains = self.chains.lock().await;
        let chain = chains
            .entry(chain_id.to_owned())
            .or_insert_with(|| ChainState::new(chain_id, max_hops));
        if chain.cancelled {
            return Err(SwitchError::Cancelled);
        }
        Ok(chain.reserve())
    }
}

impl SwitchEngine {
    pub(super) async fn try_consume_hop(
        &self,
        session_id: &str,
        chain_id: &str,
        pending_specs: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
        conflict: Option<(&ConflictResolution, ConflictResolver, &str)>,
    ) -> Result<(), SwitchError> {
        self.try_consume_hop_after(session_id, chain_id, pending_specs, cards, conflict, || {
            Ok(())
        })
        .await
    }

    pub(super) async fn try_consume_hop_after(
        &self,
        session_id: &str,
        chain_id: &str,
        pending_specs: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
        conflict: Option<(&ConflictResolution, ConflictResolver, &str)>,
        commit: impl FnOnce() -> Result<(), mh_store::StoreError>,
    ) -> Result<(), SwitchError> {
        let rt = self.runtime(session_id).await?;
        let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
        let mut chains = rt.chains.lock().await;
        let chain = chains
            .entry(chain_id.to_string())
            .or_insert_with(|| ChainState::new(chain_id, max_hops));

        if chain.cancelled {
            return Err(SwitchError::Cancelled);
        }
        if chain.hops_used >= chain.max_hops {
            if !chain.paused() {
                chain.paused_at = Some(chrono::Utc::now().timestamp_millis());
            }
            let mut target_names: Vec<String> = pending_specs
                .iter()
                .map(|dispatch| dispatch.spec.target.clone())
                .collect();
            if let Some((conflict, resolver, target)) = conflict {
                target_names.push(target.to_owned());
                chain.paused_conflicts.push((conflict.clone(), resolver));
            }
            for card in cards {
                self.update_dispatch_status(card, "paused")?;
            }
            chain.paused_dispatches.extend_from_slice(cards);
            chain.paused_targets.extend(pending_specs);
            let _ = self.events_tx.send(WsEvent::SwitchHopLimitPaused {
                session_id: session_id.to_string(),
                chain_id: chain_id.to_string(),
                hops_used: chain.hops_used,
                max_hops: chain.max_hops,
                pending_targets: target_names,
                handoff: chain.paused_handoff(),
            });
            return Err(SwitchError::HopLimitReached {
                chain_id: chain_id.to_string(),
                hops_used: chain.hops_used,
            });
        }

        commit()?;
        for dispatch in pending_specs {
            if let Some(message) = dispatch.peer_message {
                chain.queue_peer_handoff(dispatch.spec, message);
            }
        }
        chain.hops_used += 1;
        Ok(())
    }

    pub async fn continue_chain(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        extra_hops: u32,
    ) -> Result<(), SwitchError> {
        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or_else(|| SwitchError::NotFound(format!("chain {chain_id}")))?;
        let (pending_specs, cards, conflicts, _task) = {
            let mut chains = rt.chains.lock().await;
            let chain = chains
                .get_mut(chain_id)
                .ok_or_else(|| SwitchError::NotFound(format!("chain {chain_id}")))?;
            if chain.cancelled {
                return Err(SwitchError::Cancelled);
            }
            chain.max_hops = chain.max_hops.saturating_add(extra_hops.max(1));
            (
                std::mem::take(&mut chain.paused_targets),
                std::mem::take(&mut chain.paused_dispatches),
                std::mem::take(&mut chain.paused_conflicts),
                chain.reserve(),
            )
        };
        for (conflict, resolver) in conflicts {
            match resolver {
                ConflictResolver::Executor => {
                    self.schedule_executor_resolution(session_id, chain_id, conflict)
                        .await
                }
                ConflictResolver::Orchestrator => {
                    self.schedule_orchestrator_resolution(session_id, chain_id, conflict)
                        .await
                }
            }
        }
        if !pending_specs.is_empty() {
            self.enqueue_dispatch_batch(session_id, chain_id, pending_specs, &cards)
                .await?;
        }
        Ok(())
    }
}
