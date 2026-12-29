use super::*;

impl SwitchEngine {
    pub(super) fn request_queue<'a>(
        &self,
        queues: &'a mut HashMap<String, ChainState>,
        session_id: &str,
        id: &str,
        initial: RequestBudget,
    ) -> Result<&'a mut ChainState, SwitchError> {
        use std::collections::hash_map::Entry;
        let chain = match queues.entry(id.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let request = self.store.open_request(session_id, id, initial)?;
                entry.insert(ChainState::for_request(request))
            }
        };
        if chain.request.stopped {
            return Err(SwitchError::Cancelled);
        }
        Ok(chain)
    }

    pub(super) async fn chain_task(
        &self,
        runtime: &SessionRuntime,
        session_id: &str,
        chain_id: &str,
        max_hops: u32,
    ) -> Result<ChainTask, SwitchError> {
        let mut queues = runtime.chains.lock().await;
        Ok(self
            .request_queue(
                &mut queues,
                session_id,
                chain_id,
                RequestBudget::new(max_hops),
            )?
            .reserve())
    }

    pub(super) async fn try_consume_hop(
        &self,
        session_id: &str,
        chain_id: &str,
        pending_specs: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
        conflict: Option<(&ConflictResolution, ConflictResolver, &str)>,
    ) -> Result<(), SwitchError> {
        self.try_consume_hop_after(
            session_id,
            chain_id,
            pending_specs,
            cards,
            conflict,
            |request| self.store.spend_request_hop(request),
        )
        .await
    }

    pub(super) async fn try_consume_hop_after(
        &self,
        session_id: &str,
        chain_id: &str,
        pending_specs: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
        conflict: Option<(&ConflictResolution, ConflictResolver, &str)>,
        commit: impl FnOnce(&mh_store::Request) -> Result<mh_store::Request, mh_store::StoreError>,
    ) -> Result<(), SwitchError> {
        let rt = self.runtime(session_id).await?;
        let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
        let mut chains = rt.chains.lock().await;
        let chain = self.request_queue(
            &mut chains,
            session_id,
            chain_id,
            RequestBudget::new(max_hops),
        )?;
        let budget = chain.request.budget;
        if budget.hops_used >= budget.max_hops {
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
                hops_used: budget.hops_used,
                max_hops: budget.max_hops,
                pending_targets: target_names,
                handoff: chain.paused_handoff(),
            });
            return Err(SwitchError::HopLimitReached {
                chain_id: chain_id.to_string(),
                hops_used: budget.hops_used,
            });
        }

        chain.request = commit(&chain.request)?;
        for dispatch in pending_specs {
            if let DispatchOrigin::Peer(message) = dispatch.origin {
                chain.queue_peer_handoff(dispatch.spec, message);
            }
        }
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
            if chain.request.stopped {
                return Err(SwitchError::Cancelled);
            }
            chain.request = self.store.extend_request(&chain.request, extra_hops)?;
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
