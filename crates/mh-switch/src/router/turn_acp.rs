use super::*;
use mh_acp::ManagedMemberClient;

pub(super) struct AcpTurnInput<'a> {
    pub(super) spawn_spec: &'a MemberSpawnSpec,
    pub(super) preserve_fork: bool,
    pub(super) startup_deadline: tokio::time::Instant,
    pub(super) deadline: Option<tokio::time::Instant>,
    pub(super) cancellation: &'a mut watch::Receiver<u64>,
    pub(super) stream_listener: &'a SwitchStreamListener,
    pub(super) turn_id: &'a str,
    pub(super) member: &'a SessionMember,
    pub(super) task: &'a DispatchTaskSpec,
    pub(super) purpose: &'a TurnPurpose,
    pub(super) workspace_ready_ms: u128,
}

pub(super) struct ReadyAcpTurn {
    pub(super) family: TokenizerFamily,
    pub(super) managed: Arc<ManagedMemberClient>,
    pub(super) effective_model: Option<String>,
    pub(super) effective_effort: Option<String>,
}

impl SwitchEngine {
    pub(super) async fn start_acp_turn(
        &self,
        input: AcpTurnInput<'_>,
    ) -> Result<ReadyAcpTurn, SwitchError> {
        let AcpTurnInput {
            spawn_spec,
            preserve_fork,
            startup_deadline,
            deadline,
            cancellation,
            stream_listener,
            turn_id,
            member,
            task,
            purpose,
            workspace_ready_ms,
        } = input;
        let callbacks = &stream_listener.callbacks;
        let launch = || async {
            if preserve_fork {
                self.supervisor
                    .resume_forked_member(spawn_spec.clone(), callbacks.clone())
                    .await
            } else {
                self.supervisor
                    .get_or_spawn(spawn_spec.clone(), callbacks.clone())
                    .await
            }
        };
        let launch_start = std::time::Instant::now();
        let mut launched = launch().await;
        for delay in [Duration::from_secs(1), Duration::from_secs(3)] {
            let Err(error) = &launched else {
                break;
            };
            if !error.can_retry_startup() || tokio::time::Instant::now() + delay >= startup_deadline
            {
                break;
            }
            callbacks
                .record_trajectory_event(
                    turn_id,
                    TrajectoryEventKind::Thought,
                    json!({
                        "kind": "network", "text": "Retrying the harness connection.",
                        "detail": error.to_string(),
                    }),
                )
                .await;
            tokio::select! {
                biased;
                _ = cancellation.changed() => { launched = Err(AcpError::Cancelled); break; }
                () = tokio::time::sleep(delay) => {}
            }
            launched = launch().await;
        }
        let managed = match launched {
            Ok(m) => m,
            Err(e) => {
                stream_listener
                    .finish_failed_turn(turn_id, &e, "startup")
                    .await?;
                if matches!(e, AcpError::Cancelled) {
                    return Err(SwitchError::Cancelled);
                }
                return Err(e.into());
            }
        };

        tracing::debug!(adapter = %member.adapter_id, workspace_ready_ms, acp_ready_ms = launch_start.elapsed().as_millis(), "Harness startup timings");
        *managed.active_turn_id.write().await = Some(turn_id.to_owned());

        let adapter_pref = self
            .store
            .get_adapter_model_pref(&member.adapter_id)
            .ok()
            .flatten();
        let wanted_model = task
            .model
            .as_deref()
            .or(member.active_model.as_deref())
            .or_else(|| {
                adapter_pref
                    .as_ref()
                    .and_then(|p| p.default_model.as_deref())
            });
        let wanted_model = if matches!(purpose, TurnPurpose::MemoryCuration)
            && task.model.as_deref() == Some("harness_default")
        {
            None
        } else {
            wanted_model
        };
        let wanted_effort = match purpose {
            TurnPurpose::MemoryCuration => task.effort.as_deref(),
            _ => task
                .effort
                .as_deref()
                .or(member.active_effort.as_deref())
                .or_else(|| {
                    adapter_pref
                        .as_ref()
                        .and_then(|p| p.default_effort.as_deref())
                }),
        };

        let model_default_effort = if let Some(model) = wanted_model
            && wanted_effort.is_none()
        {
            self.supervisor
                .model_default_effort(&member.adapter_id, model)
                .await
        } else {
            None
        };
        let configure = managed.client.apply_model_and_effort(
            wanted_model,
            wanted_effort,
            model_default_effort.as_deref(),
        );
        let configure_limit = tokio::time::Instant::now() + Duration::from_secs(10);
        let configured = tokio::select! {
            biased;
            _ = cancellation.changed() => Err(AcpError::Cancelled),
            result = tokio::time::timeout_at(deadline.map_or(configure_limit, |end| end.min(configure_limit)), configure)
                => result.map_err(|_| AcpError::Timeout("Configuring the harness".into())),
        };
        let configured = configured.and_then(|configured| {
            if matches!(purpose, TurnPurpose::MemoryCuration)
                && wanted_model.is_some()
                && configured.0.is_none()
            {
                Err(AcpError::ModelUnavailable(
                    "The harness did not accept the memory curation model.".into(),
                ))
            } else {
                Ok(configured)
            }
        });
        let (applied_model, applied_effort) = match configured {
            Ok(configured) => configured,
            Err(error) => {
                *managed.active_turn_id.write().await = None;
                self.supervisor
                    .retire_member(&spawn_spec.session_id, &member.handle)
                    .await;
                stream_listener
                    .finish_failed_turn(turn_id, &error, "configuration")
                    .await?;
                if matches!(error, AcpError::Cancelled) {
                    return Err(SwitchError::Cancelled);
                }
                return Err(error.into());
            }
        };

        let (reported_model, reported_effort) = managed.client.current_model_and_effort().await;
        let effective_model = reported_model.or(applied_model);
        let effective_effort = reported_effort.or(applied_effort);
        Ok(ReadyAcpTurn {
            family: TokenizerFamily::for_model(effective_model.as_deref().or(wanted_model)),
            managed,
            effective_model,
            effective_effort,
        })
    }
}
