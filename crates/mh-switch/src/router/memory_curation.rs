use super::*;

fn changed_modules(files: &[String]) -> Vec<String> {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for file in files {
        let normalized = file.replace('\\', "/");
        let path = Path::new(&normalized);
        let parent = path
            .parent()
            .and_then(Path::to_str)
            .filter(|parent| !parent.is_empty())
            .unwrap_or(".");
        *counts.entry(parent.into()).or_default() += 1;
    }
    let mut modules = counts.into_iter().collect::<Vec<_>>();
    modules.sort_by(|(left, a), (right, b)| b.cmp(a).then(left.cmp(right)));
    modules
        .into_iter()
        .take(8)
        .map(|(module, _)| module)
        .collect()
}

/// Strip generated routing context from the description stored with the work.
pub(super) fn task_description(brief: &str) -> &str {
    let mut body = brief.trim_start();
    loop {
        let (line, rest) = body.split_once('\n').unwrap_or((body, ""));
        let line = line.trim();
        let handoff = line
            .strip_prefix("From @")
            .and_then(|line| line.split_once(" (chat message "))
            .and_then(|(_, seq)| seq.strip_suffix("):"))
            .is_some_and(|seq| seq.parse::<i64>().is_ok());
        if handoff
            || line == "Handle these queued peer handoffs in order. Address each distinct request."
            || (line.starts_with("<user_model_preference ") && line.ends_with("/>"))
        {
            body = rest.trim_start();
        } else {
            break;
        }
    }
    body.trim_end()
}

fn summary_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| {
        !line.is_empty()
            && !line.starts_with(['#', '>', '<', '`'])
            && !["done", "done.", "completed", "completed.", "turn updates"]
                .iter()
                .any(|generic| line.eq_ignore_ascii_case(generic))
    })
}

fn fallback_summary(brief: &str, reply: &str, subject: Option<&str>) -> String {
    let subject = subject
        .map(|subject| {
            subject
                .strip_prefix("mh(")
                .and_then(|subject| subject.split_once("): "))
                .map_or(subject, |(_, description)| description)
        })
        .filter(|subject| *subject != "chore: initialize repository")
        .and_then(summary_line);
    let text = summary_line(brief)
        .or(subject)
        .or_else(|| summary_line(reply))
        .map(mh_core::first_sentence)
        .unwrap_or("Completed file changes.");
    let end = text.char_indices().nth(399).map(|(index, _)| index);
    if let Some(end) = end {
        format!("{}…", text[..end].trim_end())
    } else if text.ends_with(['.', '!', '?', '…']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

impl SwitchEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn trigger_post_job_memory_curation(
        self: &Arc<Self>,
        session: &Session,
        member: &SessionMember,
        chain_id: &str,
        turn_id: &str,
        task_brief: &str,
        reply_text: &str,
        touched_files: &[String],
        commit_subject: Option<String>,
        purpose: &TurnPurpose,
        turn: &ActiveMemberTurn,
    ) {
        let Some(ref project_id) = session.project_id else {
            return;
        };
        let background = self.background_task_settings().await.ok();
        let Some(runtime) = self.get_runtime(&session.id).await else {
            return;
        };
        if runtime.turn_cancelled(turn).await {
            return;
        }

        let modules = changed_modules(touched_files);
        let fallback = fallback_summary(task_brief, reply_text, commit_subject.as_deref());

        // If this was ConflictResolution, Orchestrator already had `memory_curate_job` in its prompt;
        // ensure a deterministic fallback record lands if `memory_curate_job` was skipped.
        if let TurnPurpose::ConflictResolution(conflict) = purpose {
            if modules.is_empty() {
                return;
            }
            if !self
                .store
                .has_job_for_turn(&conflict.source_turn_id)
                .unwrap_or(false)
                && !self.store.has_job_for_turn(turn_id).unwrap_or(false)
            {
                self.record_job_with_summary(
                    project_id,
                    &session.id,
                    turn_id,
                    member,
                    task_brief,
                    &fallback,
                    &modules,
                    "system",
                );
            }
            return;
        }

        if let Some(background) = background.filter(|settings| settings.automatic_memory)
            && let Some(orch) = session.orchestrator_member.clone()
        {
            let Ok(queued) = self
                .chain_task(&runtime, &session.id, chain_id, session.max_hops.max(1))
                .await
            else {
                return;
            };
            let prompt = build_memory_curation_prompt(MemoryCurationPromptInput {
                member_handle: &member.handle,
                adapter_id: &member.adapter_id,
                model: member.active_model.as_deref(),
                effort: member.active_effort.as_deref(),
                turn_id,
                task_brief,
                touched_modules: &modules,
                reply_summary: reply_text,
            });
            let engine = Arc::clone(self);
            let sid = session.id.clone();
            let pid = project_id.clone();
            let cid = chain_id.to_string();
            let m_clone = member.clone();
            let tid = turn_id.to_string();
            let brief = task_brief.to_string();
            let files = modules;
            let orch_handle = orch.clone();
            let turn = turn.clone();

            tokio::spawn(async move {
                let _task = queued;
                if runtime.turn_cancelled(&turn).await {
                    return;
                }
                let (model, effort) = match engine.store.get_member(&sid, &orch) {
                    Ok(member) => {
                        engine
                            .utility_model(&member, &background.utility_models.memory_curation)
                            .await
                    }
                    Err(_) => (None, None),
                };
                let mut spec = DispatchTaskSpec {
                    access: Default::default(),
                    target: orch,
                    model: model.clone().or_else(|| Some("harness_default".into())),
                    effort,
                    task_brief: prompt,
                    mode: "parallel".into(),
                };
                let mut res = engine
                    .execute_member_turn(&sid, &cid, spec.clone(), TurnPurpose::MemoryCuration)
                    .await;
                if model.is_some()
                    && matches!(
                        &res,
                        Err(SwitchError::Acp(
                            AcpError::RateLimited(_)
                                | AcpError::ModelUnavailable(_)
                                | AcpError::ModelCatalogUnavailable
                        ))
                    )
                    && !engine.store.has_job_for_turn(&tid).unwrap_or(false)
                {
                    spec.model = Some("harness_default".into());
                    res = engine
                        .execute_member_turn(&sid, &cid, spec, TurnPurpose::MemoryCuration)
                        .await;
                }

                if matches!(
                    res,
                    Err(SwitchError::Cancelled | SwitchError::Acp(AcpError::Cancelled))
                ) || runtime.turn_cancelled(&turn).await
                    || engine.store.has_job_for_turn(&tid).unwrap_or(false)
                {
                    return;
                }

                match res {
                    Ok((_, decision)) if decision.trim().eq_ignore_ascii_case("SKIP") => {}
                    outcome => {
                        let reason = match &outcome {
                            Ok(_) => {
                                "The curator returned without saving a record or choosing SKIP"
                                    .to_owned()
                            }
                            Err(error) => error.to_string(),
                        };
                        warn!(session_id = %sid, source_turn_id = %tid, orchestrator = %orch_handle,
                            %reason, "The project memory curator could not make a decision");
                        if !files.is_empty() {
                            engine.record_job_with_summary(
                                &pid, &sid, &tid, &m_clone, &brief, &fallback, &files, "system",
                            );
                        }
                    }
                }
            });
            return;
        }

        if touched_files.is_empty() {
            return;
        }
        self.record_job_with_summary(
            project_id,
            &session.id,
            turn_id,
            member,
            task_brief,
            &fallback,
            &modules,
            "system",
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_job_with_summary(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        member: &SessionMember,
        task_brief: &str,
        curated_summary: &str,
        touched_files: &[String],
        curated_by: &str,
    ) {
        if let Ok(job) = self.store.record_curated_job(RecordEpisodicJobParams {
            project_id: project_id.to_string(),
            session_id: Some(session_id.to_string()),
            turn_id: Some(turn_id.to_string()),
            member_handle: member.handle.clone(),
            adapter_id: member.adapter_id.clone(),
            model: member.active_model.clone(),
            effort: member.active_effort.clone(),
            task_brief: truncate_str(task_brief, 240),
            curated_summary: curated_summary.to_owned(),
            touched_modules: touched_files.to_vec(),
            outcome: "completed".into(),
            curated_by: curated_by.to_string(),
            pinned: false,
        }) {
            let _ = self.events_tx.send(WsEvent::MemoryJobCurated { job });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_uses_the_first_request_sentence_then_commit_or_outcome() {
        let brief = task_description(
            "Handle these queued peer handoffs in order. Address each distinct request.\n\nFrom @claude (chat message 937):\nFix src/main.rs. Verify the scheduler.",
        );
        assert_eq!(brief, "Fix src/main.rs. Verify the scheduler.");
        assert_eq!(task_description("From @claude (chat message 937):"), "");
        assert_eq!(
            fallback_summary(
                brief,
                "## Summary\n\nUpdated src/main.rs",
                Some("mh(codex): Fix src/main.rs.")
            ),
            "Fix src/main.rs."
        );
        assert_eq!(
            fallback_summary(brief, "Done.", Some("chore: initialize repository")),
            "Fix src/main.rs."
        );
        assert_eq!(
            fallback_summary("", "", Some("fix: handle missing sessions")),
            "fix: handle missing sessions."
        );
        assert_eq!(
            fallback_summary(
                "",
                "Updated src/main.rs",
                Some("chore: initialize repository")
            ),
            "Updated src/main.rs."
        );
        assert_eq!(
            fallback_summary(&"é".repeat(420), "", None).chars().count(),
            400
        );
    }

    #[test]
    fn groups_touched_files_by_module() {
        assert_eq!(
            changed_modules(&[
                "web/src/App.tsx".into(),
                "web\\src\\index.css".into(),
                "README.md".into()
            ]),
            ["web/src", "."]
        );
    }
}
