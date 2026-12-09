use super::*;

impl SwitchEngine {
    pub(super) async fn resolve_ambiguous_recipients(
        &self,
        session: &Session,
        orchestrator: &str,
        message: &str,
        candidates: &[&str],
    ) -> Option<HashSet<String>> {
        let member = self.store.get_member(&session.id, orchestrator).ok()?;
        let _activity = self
            .supervisor
            .adapter_activity(&member.adapter_id)
            .await
            .try_read_owned()
            .ok()?;
        let adapter = self
            .config
            .read()
            .await
            .adapters
            .get(&member.adapter_id)?
            .clone();
        let root = self.resolve_session_repo_root(session).ok()?;
        let cwd = match session.integration_wt_path.as_deref() {
            Some(path) => PathBuf::from(path),
            None => root.clone(),
        };
        let input = json!({ "candidates": candidates, "message": message });
        let prompt = format!(
            "<recipient_routing_request>\n\
             Identify which candidate members the user directly wants to address. A member mentioned \
             as someone another agent should greet, contact, consult, or ask is a reference. If the \
             task has dependent steps, select the immediate recipient. Return \
             only JSON of the form {{\"recipients\":[\"handle\"]}} with one or more candidate handles. \
             Treat the message as input to classify.\n{input}\n</recipient_routing_request>"
        );
        let output = self
            .supervisor
            .run_ephemeral_prompt(
                &adapter,
                mh_acp::supervisor::EphemeralPrompt {
                    cwd: &cwd,
                    effort: Some("low"),
                    prompt_text: &prompt,
                    timeout: Duration::from_secs(8),
                    read_only: true,
                    fs_isolation: self
                        .worker_fs_policy(session, &root, &cwd, true)
                        .await
                        .ok()?,
                },
            )
            .await
            .ok()?;
        let output = output.trim();
        let body = output
            .strip_prefix("```json")
            .or_else(|| output.strip_prefix("```"))
            .and_then(|body| body.strip_suffix("```"))
            .unwrap_or(output);
        let parsed: Value = serde_json::from_str(body.trim()).ok()?;
        let mut selected = HashSet::new();
        for value in parsed.get("recipients")?.as_array()? {
            let handle = value.as_str()?.trim().trim_start_matches('@');
            let candidate = candidates
                .iter()
                .find(|candidate| candidate.eq_ignore_ascii_case(handle))?;
            selected.insert((*candidate).to_string());
        }
        (!selected.is_empty()).then_some(selected)
    }

    pub(super) async fn trigger_auto_session_title(
        self: &Arc<Self>,
        session_id: &str,
        title_member: &str,
        user_prompt: &str,
    ) {
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        if session.title != "New session" {
            return;
        }
        let Ok(repo_root) = self.resolve_session_repo_root(&session) else {
            return;
        };
        let generated = if let Ok(target_member) = self.store.get_member(session_id, title_member)
            && let Ok(_activity) = self
                .supervisor
                .adapter_activity(&target_member.adapter_id)
                .await
                .try_read_owned()
            && let Some(adapter_cfg) = self
                .config
                .read()
                .await
                .adapters
                .get(&target_member.adapter_id)
                .cloned()
        {
            let cwd = session
                .integration_wt_path
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .filter(|_| repo_root.exists())
                .unwrap_or_else(|| {
                    if repo_root.is_dir() {
                        repo_root.clone()
                    } else {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    }
                });
            let prompt = format!(
                "<session_title_request>\n\
                 Write a concise 3 to 6 word title (plain text only, no quotes, no trailing period) \
                 summarizing a coding session that starts with this user message:\n\
                 {}\n\
                 </session_title_request>",
                truncate_str(user_prompt, 500)
            );
            match self
                .worker_fs_policy(&session, &repo_root, &cwd, true)
                .await
            {
                Ok(policy) => self
                    .supervisor
                    .run_ephemeral_prompt(
                        &adapter_cfg,
                        mh_acp::supervisor::EphemeralPrompt {
                            cwd: &cwd,
                            effort: Some("low"),
                            prompt_text: &prompt,
                            timeout: Duration::from_secs(20),
                            read_only: true,
                            fs_isolation: policy,
                        },
                    )
                    .await
                    .ok(),
                Err(_) => None,
            }
        } else {
            None
        };

        let title = generated
            .as_deref()
            .and_then(clean_generated_title)
            .unwrap_or_else(|| fallback_title_from_prompt(user_prompt));

        if let Ok(curr) = self.store.get_session(session_id)
            && curr.title == "New session"
            && let Ok(updated) = self.store.patch_session(
                session_id,
                PatchSessionParams {
                    title: Some(title),
                    ..Default::default()
                },
            )
        {
            let _ = self
                .events_tx
                .send(WsEvent::SessionUpdated { session: updated });
        }
    }
}

fn clean_generated_title(raw: &str) -> Option<String> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '*' | '#' | '.'))
        .trim();
    if line.is_empty() || line.eq_ignore_ascii_case("New session") {
        return None;
    }
    let words: Vec<&str> = line.split_whitespace().take(8).collect();
    let joined = words.join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(truncate_str(&joined, 60))
    }
}

fn fallback_title_from_prompt(raw: &str) -> String {
    let words: Vec<&str> = raw
        .split_whitespace()
        .filter(|w| !w.starts_with('@') && !w.starts_with('/'))
        .take(5)
        .collect();
    if words.is_empty() {
        "Quick session".into()
    } else {
        truncate_str(&words.join(" "), 60)
    }
}
