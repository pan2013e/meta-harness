use std::collections::BTreeMap;

use mh_store::StoreError;

use mh_core::{
    sketchboard_plan::{PlanPreview, PlanRun, PlanRunStatus, PlanTaskSpec, PlanTaskStatus},
    task::{
        StartWorkflow, TaskSettings, WorkflowRole, WorkflowSnapshot, WorkflowTemplate,
        effective_guidance,
    },
};

use super::*;

fn validation(message: impl Into<String>) -> SwitchError {
    SwitchError::Validation(message.into())
}

fn reset_step(task: &mut mh_core::sketchboard_plan::PlanTask) {
    task.status = PlanTaskStatus::Pending;
    task.turn_id = None;
    task.outcome = None;
}

fn check_sha(command: &str) -> String {
    hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        command.as_bytes(),
    ))
}

fn review_verdict(reply: &str) -> Option<&'static str> {
    let decoration = |c: char| c.is_whitespace() || matches!(c, '*' | '_' | '`');
    let mut verdicts = reply
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(3)
        .filter_map(|line| {
            let (label, value) = line.trim_matches(decoration).split_once(':')?;
            if !label
                .trim_matches(decoration)
                .eq_ignore_ascii_case("verdict")
            {
                return None;
            }
            let value = value
                .trim_start_matches(decoration)
                .trim_end_matches(|c| {
                    decoration(c) || matches!(c, '.' | '!' | '?' | ',' | ';' | ':')
                })
                .to_ascii_lowercase()
                .replace('_', " ");
            let mut words = value.split_whitespace();
            Some(match (words.next(), words.next(), words.next()) {
                (Some("approve"), None, None) => Some("approve"),
                (Some("request"), Some("changes"), None) => Some("request_changes"),
                _ => None,
            })
        });
    let first = verdicts.next()??;
    verdicts
        .all(|verdict| verdict == Some(first))
        .then_some(first)
}

pub(super) struct WorkflowTurn {
    pub(super) cancel: watch::Sender<u64>,
    pub(super) turn_id: String,
    pub(super) settings: TaskSettings,
    pub(super) expected_head: Option<String>,
    pub(super) inherited_access: Vec<mh_core::AccessScopeSpec>,
}

impl SwitchEngine {
    pub async fn workflow_default_check(
        &self,
        session: &str,
    ) -> Result<Option<String>, SwitchError> {
        self.effective_check_command(session)
    }

    pub async fn start_workflow(
        self: &Arc<Self>,
        session_id: &str,
        mut input: StartWorkflow,
    ) -> Result<PlanRun, SwitchError> {
        let runtime = self.runtime(session_id).await?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some()
            || session.side_chat_parent_id.is_some()
            || session.isolation_mode != IsolationMode::WorktreePerMember
        {
            return Err(validation(
                "Open a group chat with isolated Git worktrees to run a workflow.",
            ));
        }
        if self.plans.active.lock().await.contains_key(session_id) {
            return Err(validation(
                "Wait for the previous plan or workflow to finish.",
            ));
        }
        input.task = input.task.trim().into();
        if input.task.is_empty()
            || input.task.chars().count() > 12_000
            || input
                .steps
                .iter()
                .map(|step| step.role)
                .ne(input.template.steps().iter().copied())
        {
            return Err(validation(
                "Supply a task and keep the template's required step order.",
            ));
        }
        let check_command = input
            .check_command
            .map(|command| command.trim().to_owned())
            .filter(|command| !command.is_empty());
        if input.template == WorkflowTemplate::ImplementReviewTest
            && check_command
                .as_ref()
                .is_none_or(|command| command.len() > 8_000 || command.contains('\0'))
        {
            return Err(validation(
                "Set a valid check command before running this workflow.",
            ));
        }
        let mut access = BTreeMap::new();
        let mut roles = BTreeMap::new();
        for step in &input.steps {
            if step.instruction.len() > 8_000
                || (step.optional && step.role != WorkflowRole::Explain)
                || (step.role == WorkflowRole::Test && step.assignee.is_some())
            {
                return Err(validation(
                    "The template's required steps and server-run check cannot be reassigned or skipped.",
                ));
            }
            if let Some(handle) = &step.assignee {
                let member = self.store.get_member(session_id, handle)?;
                if step.role == WorkflowRole::Implement && member.access.read_only {
                    return Err(validation("Choose a writable member for Implement."));
                }
                access.insert(handle.clone(), member.access);
                roles.insert(step.role.id().to_owned(), handle.clone());
            }
        }
        let shared = self
            .workflow_reviewer_pool(session_id, roles.get("implement"), roles.get("review"))
            .await?;
        let mut previous = None;
        let tasks = input
            .steps
            .iter()
            .map(|step| {
                let id = step.role.id().to_owned();
                let dependencies = previous.replace(id.clone()).into_iter().collect();
                PlanTaskSpec {
                    card_id: id,
                    title: step.role.title().into(),
                    dependencies,
                    estimated_input_tokens: 0,
                }
            })
            .collect();
        let mut run = PlanRun::new(
            session_id.into(),
            PlanPreview {
                board_id: String::new(),
                group_id: None,
                revision: 0,
                hop_budget: session.max_hops.max(1),
                tasks,
            },
            &roles,
        );
        run.workflow = Some(WorkflowSnapshot {
            template: input.template,
            task: input.task,
            steps: input.steps,
            check_command,
            guidance: effective_guidance(&self.store.list_task_guidance(session_id)?),
            access,
            reviewers_shared_quota: shared,
            reviewed_head: None,
            checked_head: None,
            requested_fixes: None,
        });
        let message = self.store.start_workflow_plan(
            &run,
            NewMessageParams {
                id: None,
                session_id: session_id.into(),
                chain_id: run.id.clone(),
                parent_msg_id: None,
                sender_kind: SenderKind::User,
                sender_id: "user".into(),
                recipients: roles.values().cloned().collect(),
                kind: MessageKind::Text,
                content: run
                    .workflow
                    .as_ref()
                    .expect("workflow snapshot")
                    .task
                    .clone(),
                turn_id: None,
                metadata: json!({"workflow_id":run.id}),
            },
        )?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
        self.broadcast_plan(&run);
        self.launch_plan_worker(&run, &runtime).await;
        Ok(run)
    }

    async fn workflow_reviewer_pool(
        &self,
        session: &str,
        builder: Option<&String>,
        reviewer: Option<&String>,
    ) -> Result<bool, SwitchError> {
        let Some((builder, reviewer)) = builder.zip(reviewer) else {
            return Ok(false);
        };
        if builder == reviewer {
            return Err(validation(
                "Choose a distinct member to review the implementation.",
            ));
        }
        let builder = self.store.get_member(session, builder)?;
        let reviewer = self.store.get_member(session, reviewer)?;
        let config = self.config.read().await;
        let shared = config
            .adapters
            .get(&builder.adapter_id)
            .zip(config.adapters.get(&reviewer.adapter_id))
            .is_some_and(|(left, right)| {
                left.quota_provider != "manual"
                    && left.quota_provider == right.quota_provider
                    && left.profile_dir == right.profile_dir
            });
        Ok(builder.adapter_id == reviewer.adapter_id || shared)
    }

    pub(super) async fn control_workflow(
        self: &Arc<Self>,
        runtime: &Arc<SessionRuntime>,
        old: PlanRun,
        action: PlanControl,
    ) -> Result<PlanRun, SwitchError> {
        let session = &old.session_id;
        let id = &old.id;
        let workflow = old
            .workflow
            .as_ref()
            .ok_or_else(|| validation("Choose a workflow."))?;
        let mut assignment = None;
        let mut shared_pool = workflow.reviewers_shared_quota;
        if let PlanControl::Retry {
            card_id,
            assignee: Some(handle),
        } = &action
        {
            let member = self.store.get_member(session, handle)?;
            let role = workflow
                .steps
                .iter()
                .find(|step| step.role.id() == card_id)
                .ok_or_else(|| validation("Unknown workflow step."))?
                .role;
            if role == WorkflowRole::Test
                || (role == WorkflowRole::Implement && member.access.read_only)
            {
                return Err(validation("Choose an eligible member for this step."));
            }
            let get = |id: &str| {
                old.tasks
                    .iter()
                    .find(|task| task.spec.card_id == id)
                    .and_then(|task| task.assignee.as_ref())
            };
            shared_pool = self
                .workflow_reviewer_pool(
                    session,
                    if role == WorkflowRole::Implement {
                        Some(handle)
                    } else {
                        get("implement")
                    },
                    if role == WorkflowRole::Review {
                        Some(handle)
                    } else {
                        get("review")
                    },
                )
                .await?;
            assignment = Some((handle.clone(), member.access));
        }
        let launch = matches!(action, PlanControl::Resume | PlanControl::Fix);
        if launch && self.plans.active.lock().await.contains_key(session) {
            return Err(validation("Wait for the current step to finish."));
        }
        let plan = self.update_plan_and_broadcast(session, id, |run| {
            let workflow = run
                .workflow
                .as_mut()
                .ok_or_else(|| StoreError::Conflict("Choose a workflow.".into()))?;
            match action {
                PlanControl::Cancel => {
                    run.status = PlanRunStatus::Cancelled;
                    for step in &mut run.tasks {
                        if step.status == PlanTaskStatus::Running {
                            step.status = PlanTaskStatus::Interrupted;
                        }
                    }
                }
                PlanControl::Resume => {
                    if run.status != PlanRunStatus::Paused || workflow.requested_fixes.is_some() {
                        return Err(StoreError::Conflict(
                            "Resolve the requested fixes or choose a paused workflow.".into(),
                        ));
                    }
                    run.status = PlanRunStatus::Running;
                }
                PlanControl::Fix => {
                    if run.status != PlanRunStatus::Paused || workflow.requested_fixes.is_none() {
                        return Err(StoreError::Conflict(
                            "There are no requested fixes to apply.".into(),
                        ));
                    }
                    workflow.reviewed_head = None;
                    workflow.checked_head = None;
                    for task in &mut run.tasks {
                        reset_step(task);
                    }
                    run.status = PlanRunStatus::Running;
                }
                PlanControl::Retry { ref card_id, .. } | PlanControl::Skip { ref card_id } => {
                    if run.status != PlanRunStatus::Paused || workflow.requested_fixes.is_some() {
                        return Err(StoreError::Conflict(
                            "Pause the workflow or apply the requested fixes first.".into(),
                        ));
                    }
                    let skipping = matches!(action, PlanControl::Skip { .. });
                    let item = run
                        .tasks
                        .iter_mut()
                        .find(|task| {
                            &task.spec.card_id == card_id
                                && !matches!(
                                    task.status,
                                    PlanTaskStatus::Done | PlanTaskStatus::Running
                                )
                        })
                        .ok_or_else(|| StoreError::Conflict("Choose an unfinished step.".into()))?;
                    if skipping
                        && !workflow
                            .steps
                            .iter()
                            .any(|step| step.role.id() == card_id && step.optional)
                    {
                        return Err(StoreError::Conflict("This step is required.".into()));
                    }
                    reset_step(item);
                    if skipping {
                        item.status = PlanTaskStatus::Skipped;
                    }
                    if let Some((handle, access)) = assignment {
                        workflow.access.insert(handle.clone(), access);
                        workflow.reviewers_shared_quota = shared_pool;
                        item.assignee = Some(handle);
                    }
                    run.update_dependencies();
                }
            }
            Ok(())
        })?;
        if plan.status == PlanRunStatus::Cancelled {
            self.cancel_plan_worker(session).await;
        } else if plan.status == PlanRunStatus::Running {
            if runtime
                .chains
                .lock()
                .await
                .get(id)
                .is_some_and(|chain| chain.hops_used >= chain.max_hops)
            {
                self.continue_chain(session, id, 6).await?;
            }
            self.launch_plan_worker(&plan, runtime).await;
        }
        Ok(plan)
    }

    pub(super) async fn run_workflow(
        self: &Arc<Self>,
        session_id: &str,
        id: &str,
        cancel: watch::Sender<u64>,
        signal: &mut watch::Receiver<u64>,
    ) -> Result<(), SwitchError> {
        loop {
            if signal.has_changed().unwrap_or(true) {
                return Err(SwitchError::Cancelled);
            }
            let run = self
                .store
                .latest_plan(session_id)?
                .filter(|run| run.id == id)
                .ok_or(SwitchError::Cancelled)?;
            if run.status != PlanRunStatus::Running {
                return Ok(());
            }
            let workflow = run
                .workflow
                .as_ref()
                .ok_or_else(|| validation("Missing workflow snapshot."))?;
            let session = self.store.get_session(session_id)?;
            let revision = if workflow.template == WorkflowTemplate::ImplementReviewTest {
                Some(self.workflow_head(&session).await?)
            } else {
                None
            };
            if workflow.reviewed_head.is_some() && workflow.reviewed_head != revision {
                self.update_plan_and_broadcast(session_id, id, |run| {
                    let workflow = run.workflow.as_mut().expect("workflow");
                    workflow.reviewed_head = None;
                    workflow.checked_head = None;
                    run.status = PlanRunStatus::Paused;
                    for item in run
                        .tasks
                        .iter_mut()
                        .filter(|item| item.spec.card_id != "implement")
                    {
                        reset_step(item);
                        item.outcome = Some(
                            "Integration changed. Review the new revision before completion."
                                .into(),
                        );
                    }
                    Ok(())
                })?;
                return Ok(());
            }
            if run.tasks.iter().all(|task| task.status.completed()) {
                let runtime = self.runtime(session_id).await?;
                let _checkout = runtime.integration_checkout.read().await;
                let _merge = runtime.git_merge_lock.lock().await;
                let current = if revision.is_some() {
                    Some(self.workflow_head(&session).await?)
                } else {
                    None
                };
                if workflow.template == WorkflowTemplate::ImplementReviewTest
                    && (workflow.reviewed_head != current || workflow.checked_head != current)
                {
                    return Err(validation(
                        "Required review and check receipts must match the integration revision.",
                    ));
                }
                let completed = self.update_plan_and_broadcast(session_id, id, |run| {
                    run.status = PlanRunStatus::Completed;
                    Ok(())
                })?;
                self.publish_plan_completion(&completed)?;
                return Ok(());
            }
            let Some(task) = run.ready().next() else {
                self.pause_workflow_step(
                    session_id,
                    id,
                    None,
                    "Resolve the unfinished required step before continuing.",
                )?;
                return Ok(());
            };
            let step = workflow
                .steps
                .iter()
                .find(|step| step.role.id() == task.spec.card_id)
                .expect("validated snapshot");
            if step.role != WorkflowRole::Test {
                let member = task
                    .assignee
                    .as_deref()
                    .and_then(|handle| self.store.get_member(session_id, handle).ok());
                let ready = member.as_ref().is_some_and(|member| {
                    step.role != WorkflowRole::Implement || !member.access.read_only
                });
                let available = if let Some(member) = member.as_ref().filter(|_| ready) {
                    let config = self.config.read().await.clone();
                    self.available_members(std::slice::from_ref(member))
                        .await
                        .contains(&member.handle)
                        && !self
                            .quota
                            .cached_snapshots(&config)
                            .await
                            .iter()
                            .any(|quota| {
                                quota.adapter_id == member.adapter_id
                                    && quota.rate_limited_until.is_some_and(|until| {
                                        until > chrono::Utc::now().timestamp_millis()
                                    })
                            })
                } else {
                    false
                };
                if !available {
                    self.pause_workflow_step(
                        session_id,
                        id,
                        Some(&task.spec.card_id),
                        "The assignee is unavailable. Wait or choose an eligible replacement.",
                    )?;
                    return Ok(());
                }
            }
            let turn = format!("turn_{}", uuid::Uuid::new_v4().simple());
            let commit = || {
                self.update_plan_and_broadcast(session_id, id, |run| {
                    if run.status != PlanRunStatus::Running {
                        return Err(mh_store::StoreError::Conflict(
                            "The workflow stopped before this step.".into(),
                        ));
                    }
                    let item = run
                        .tasks
                        .iter_mut()
                        .find(|item| {
                            item.spec.card_id == task.spec.card_id
                                && item.status == PlanTaskStatus::Pending
                        })
                        .ok_or_else(|| {
                            mh_store::StoreError::Conflict("The workflow step changed.".into())
                        })?;
                    item.status = PlanTaskStatus::Running;
                    item.turn_id = (step.role != WorkflowRole::Test).then(|| turn.clone());
                    Ok(())
                })
                .map(|_| ())
            };
            if let Err(error) = self
                .try_consume_hop_after(session_id, id, Vec::new(), &[], None, commit)
                .await
            {
                if matches!(error, SwitchError::HopLimitReached { .. }) {
                    self.pause_workflow_step(
                        session_id,
                        id,
                        None,
                        "The workflow reached the hop limit.",
                    )?;
                    return Ok(());
                }
                return Err(error);
            }

            let result = if step.role == WorkflowRole::Test {
                self.workflow_check(
                    &session,
                    id,
                    workflow,
                    revision.as_deref().expect("check revision"),
                    signal,
                )
                .await
            } else {
                let handle = task.assignee.as_ref().expect("checked assignee");
                if step.role == WorkflowRole::Review {
                    let builder = run
                        .tasks
                        .iter()
                        .find(|task| task.spec.card_id == "implement")
                        .and_then(|task| task.assignee.as_ref());
                    self.workflow_reviewer_pool(session_id, builder, Some(handle))
                        .await?;
                }
                let mut brief = format!(
                    "Owner task:\n{}\n\n{} step:\n{}",
                    workflow.task,
                    step.role.title(),
                    step.instruction
                );
                if let Some(head) = &revision {
                    brief.push_str(&format!("\nIntegration revision at step start: {head}"));
                }
                if step.role == WorkflowRole::Implement
                    && let Some(fixes) = &workflow.requested_fixes
                {
                    brief.push_str(&format!("\n\nApply the requested review fixes:\n{fixes}"));
                }
                if step.role == WorkflowRole::Review {
                    brief.push_str("\nReview the exact integration revision. Report evidence and finish with exactly one verdict line: Verdict: APPROVE or Verdict: REQUEST_CHANGES");
                }
                let task_context = WorkflowTurn {
                    cancel: cancel.clone(),
                    turn_id: turn,
                    settings: TaskSettings {
                        task_mode: step.role.mode(),
                        task_guidance: workflow.guidance.clone(),
                    },
                    expected_head: (step.role == WorkflowRole::Review)
                        .then(|| revision.clone())
                        .flatten(),
                    inherited_access: workflow.access.get(handle).cloned().into_iter().collect(),
                };
                let response = self
                    .execute_member_turn_with_context(
                        session_id,
                        id,
                        DispatchTaskSpec {
                            target: handle.clone(),
                            access: Default::default(),
                            model: None,
                            effort: None,
                            task_brief: brief,
                            mode: "sequential".into(),
                        },
                        TurnPurpose::SketchboardPlan,
                        TurnContext::WorkflowTask(task_context),
                    )
                    .await;
                match response {
                    Ok((turn_id, text)) => {
                        if step.role == WorkflowRole::Implement {
                            self.ensure_plan_merge(session_id, handle)
                                .await
                                .map(|_| (Some(turn_id), text))
                        } else {
                            Ok((Some(turn_id), text))
                        }
                    }
                    Err(error) => Err(error),
                }
            };
            if signal.has_changed().unwrap_or(true) {
                return Err(SwitchError::Cancelled);
            }
            let (turn_id, note) = match result {
                Ok(value) => value,
                Err(error) => {
                    self.pause_workflow_step(
                        session_id,
                        id,
                        Some(&task.spec.card_id),
                        &error.to_string(),
                    )?;
                    return Ok(());
                }
            };
            if step.role == WorkflowRole::Review {
                let head = revision.as_deref().expect("review revision");
                if self.workflow_head(&session).await?.as_str() != head {
                    self.pause_workflow_step(
                        session_id,
                        id,
                        Some(&task.spec.card_id),
                        "Integration changed during review. Retry against the current revision.",
                    )?;
                    return Ok(());
                }
                let Some(verdict) = review_verdict(&note) else {
                    self.pause_workflow_step(
                        session_id, id, Some(&task.spec.card_id),
                        "The reviewer did not return an unambiguous verdict. Read the reply and retry the review.",
                    )?;
                    return Ok(());
                };
                self.record_workflow_verdict(
                    session_id,
                    turn_id.as_deref().expect("review turn"),
                    head,
                    verdict,
                )?;
                if verdict == "request_changes" {
                    self.update_plan_and_broadcast(session_id, id, |run| {
                        let workflow = run.workflow.as_mut().expect("workflow");
                        workflow.requested_fixes = Some(truncate_str(&note, 4_000));
                        workflow.reviewed_head = None;
                        workflow.checked_head = None;
                        let review = run
                            .tasks
                            .iter_mut()
                            .find(|task| task.spec.card_id == "review")
                            .expect("review step");
                        review.status = PlanTaskStatus::Failed;
                        review.outcome =
                            Some("Changes requested. Apply fixes and review again.".into());
                        run.status = PlanRunStatus::Paused;
                        run.update_dependencies();
                        Ok(())
                    })?;
                    return Ok(());
                }
            }
            self.update_plan_and_broadcast(session_id, id, |run| {
                let workflow = run.workflow.as_mut().expect("workflow");
                match step.role {
                    WorkflowRole::Implement => workflow.requested_fixes = None,
                    WorkflowRole::Review => workflow.reviewed_head.clone_from(&revision),
                    WorkflowRole::Test => workflow.checked_head.clone_from(&revision),
                    _ => {}
                }
                let item = run
                    .tasks
                    .iter_mut()
                    .find(|item| item.spec.card_id == task.spec.card_id)
                    .expect("workflow step");
                item.status = PlanTaskStatus::Done;
                item.turn_id = turn_id;
                item.outcome = Some(truncate_str(&note, 400));
                run.update_dependencies();
                Ok(())
            })?;
        }
    }

    fn pause_workflow_step(
        &self,
        session: &str,
        id: &str,
        card: Option<&str>,
        note: &str,
    ) -> Result<(), SwitchError> {
        self.update_plan_and_broadcast(session, id, |run| {
            run.status = PlanRunStatus::Paused;
            if let Some(item) = run
                .tasks
                .iter_mut()
                .find(|item| Some(item.spec.card_id.as_str()) == card)
            {
                item.status = PlanTaskStatus::Failed;
                item.outcome = Some(truncate_str(note, 1_000));
            }
            run.update_dependencies();
            Ok(())
        })?;
        Ok(())
    }

    pub async fn workflow_promotion_state(
        &self,
        session: &Session,
    ) -> Result<Option<Value>, SwitchError> {
        let Some(run) = self.store.latest_workflow(&session.id)? else {
            return Ok(None);
        };
        let workflow = run.workflow.as_ref().expect("workflow data");
        if workflow.template != WorkflowTemplate::ImplementReviewTest {
            return Ok(None);
        }
        let clean = self.workflow_head(session).await.ok();
        let head = match (&clean, session.integration_wt_path.as_deref()) {
            (Some(head), _) => Some(head.clone()),
            (_, Some(path)) => get_head_sha(Path::new(path)).await,
            _ => None,
        };
        let mut issues = run
            .tasks
            .iter()
            .filter(|task| !task.status.completed())
            .map(|task| format!("{} is unfinished.", task.spec.title))
            .collect::<Vec<_>>();
        if clean.is_none() || workflow.reviewed_head != clean {
            issues.push("The current integration revision needs an approved review.".into());
        }
        if clean.is_none() || workflow.checked_head != clean {
            issues.push("The current integration revision needs a passing workflow check.".into());
        }
        Ok(Some(
            json!({ "id": run.id, "head": head, "issues": issues }),
        ))
    }

    async fn workflow_head(&self, session: &Session) -> Result<String, SwitchError> {
        let path = Path::new(
            session
                .integration_wt_path
                .as_deref()
                .ok_or_else(|| validation("No integration checkout is available."))?,
        );
        let project = self.resolve_session_repo_root(session)?;
        verify_turn_checkout(&project, path).await?;
        Ok(mh_acp::worktree::clean_worktree_head(path).await?)
    }

    async fn workflow_check(
        &self,
        session: &Session,
        id: &str,
        workflow: &WorkflowSnapshot,
        expected: &str,
        signal: &mut watch::Receiver<u64>,
    ) -> Result<(Option<String>, String), SwitchError> {
        if workflow.reviewed_head.as_deref() != Some(expected) {
            return Err(validation("Approve the current revision before testing."));
        }
        let command = workflow
            .check_command
            .as_deref()
            .ok_or_else(|| validation("A check command is required."))?;
        let hash = check_sha(command);
        let runtime = self.runtime(&session.id).await?;
        // The ordinary post-merge check releases its reservation while running.
        // Wait before taking the write reservation it needs to publish the result.
        while runtime.git_check.lock().await.pending_chain().is_some() {
            tokio::select! {
                _ = signal.changed() => return Err(SwitchError::Cancelled),
                () = tokio::time::sleep(Duration::from_millis(200)) => {},
            }
        }
        let _checkout = tokio::select! {
            _ = signal.changed() => return Err(SwitchError::Cancelled),
            guard = runtime.integration_checkout.write() => guard,
        };
        if self.workflow_head(session).await? != expected {
            return Err(validation("Integration changed before the check."));
        }
        let observed = self.store.get_session(&session.id)?.last_check_status;
        if observed.is_some_and(|check| {
            check.commit_sha == expected
                && check.command_sha256.as_deref() == Some(&hash)
                && check.status == mh_core::GitCheckOutcome::Passed
        }) || self
            .store
            .has_workflow_check(&session.id, expected, command)?
        {
            return Ok((None, format!("Reused a passing check on {expected}.")));
        }
        let checkout = Path::new(
            session
                .integration_wt_path
                .as_deref()
                .expect("verified checkout"),
        );
        let policy = self.post_merge_fs_policy(session, checkout).await?;
        let (code, output) = tokio::select! {
            _ = signal.changed() => return Err(SwitchError::Cancelled),
            result = mh_acp::run_post_merge_check(checkout, command, policy.as_ref().map(|policy| (self.self_exe.as_path(), policy))) => result?,
        };
        if self.workflow_head(session).await? != expected {
            return Err(validation(
                "The checkout changed during the test. Review the new revision.",
            ));
        }
        let passed = code == 0;
        let summary = if passed {
            "Workflow check passed.".into()
        } else {
            format!("Workflow check exited with status {code}.")
        };
        let notice = self.store.append_message(NewMessageParams {
            id: None, session_id: session.id.clone(), chain_id: id.into(), parent_msg_id: None,
            sender_kind: SenderKind::System, sender_id: "git-broker".into(), recipients: Vec::new(),
            kind: MessageKind::MergeNotice, content: summary.clone(), turn_id: None,
            metadata: json!({"kind":if passed {"workflow_check_passed"} else {"workflow_check_failed"},
                "error":!passed, "commit_sha":expected, "command_sha256":hash, "error_detail":truncate_str(&output, 2_000)}),
        })?;
        let _ = self
            .events_tx
            .send(WsEvent::ChatMessageCreated { message: notice });
        if passed {
            Ok((None, summary))
        } else {
            Err(validation(summary))
        }
    }

    fn record_workflow_verdict(
        &self,
        session: &str,
        turn_id: &str,
        revision: &str,
        verdict: &str,
    ) -> Result<(), SwitchError> {
        let (id, _) = self
            .store
            .turn_reply_pointer(session, turn_id)?
            .ok_or_else(|| validation("Review reply missing."))?;
        let mut message = self.store.get_message(&id)?;
        message.metadata["review_verdict"] = json!({"revision":revision,"verdict":verdict});
        let message = self
            .store
            .update_message(&id, &message.content, Some(message.metadata))?;
        let _ = self
            .events_tx
            .send(WsEvent::ChatMessageCompleted { message });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::review_verdict;

    #[test]
    fn accepts_formatted_verdicts_near_the_end() {
        for reply in [
            "Verdict: APPROVE",
            "Review looks sound.\n**Verdict: APPROVE**\nThanks.",
            "Verdict: Approve.\n\nBest,\nReviewer",
            "`Verdict`: _APPROVE!_",
        ] {
            assert_eq!(review_verdict(reply), Some("approve"), "{reply}");
        }
        assert_eq!(
            review_verdict("**Verdict: REQUEST_CHANGES**"),
            Some("request_changes")
        );
        assert_eq!(
            review_verdict("Verdict: Request changes."),
            Some("request_changes")
        );
    }

    #[test]
    fn pauses_on_conflicting_or_unstructured_verdicts() {
        for reply in [
            "Verdict: APPROVE\n**Verdict: Request changes.**\nThanks.",
            "Verdict: APPROVE or REQUEST_CHANGES",
            "Verdict: APPROVE\nVerdict: APPROVE or REQUEST_CHANGES",
            "I could say Verdict: APPROVE if the check passes.",
            "Verdict: APPROVE\nExplanation\nThanks\nReviewer",
        ] {
            assert_eq!(review_verdict(reply), None, "{reply}");
        }
    }
}
