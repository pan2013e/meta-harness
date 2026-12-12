use std::collections::HashSet;

use mh_acp::QuotaTracker;
use mh_core::{AppConfig, DiscoveredConfigOption, SessionMember};
use mh_store::{Store, StoreError};

/// Builds a compact (<250-token) `<orchestrator_telemetry>` context header injected into
/// Orchestrator turns so it can pick executor, model, and reasoning effort intelligently.
pub async fn build_orchestrator_telemetry_block(
    store: &Store,
    config: &AppConfig,
    quota: &QuotaTracker,
    project_id: Option<&str>,
    members: &[SessionMember],
    discovered_options: &[(String, Vec<DiscoveredConfigOption>)],
    user_query: &str,
) -> Result<String, StoreError> {
    let direct = members
        .first()
        .map(|member| store.direct_settings(&member.session_id))
        .transpose()?
        .unwrap_or_default();
    let snapshots = quota.cached_snapshots(config).await;
    let jobs = project_id
        .and_then(|pid| store.recall_jobs(pid, Some(user_query), 5).ok())
        .unwrap_or_default();
    let facts = project_id
        .and_then(|pid| store.list_facts(pid, 5).ok())
        .unwrap_or_default();

    let mut out = String::from("<orchestrator_telemetry>\n");

    out.push_str("  <members>\n");
    for m in members {
        let selection = direct.get(&m.handle);
        let (model, effort, source) = match selection {
            Some(settings) => (
                settings.model.as_deref(),
                settings.effort.as_deref(),
                " user_selected=true",
            ),
            None => (m.active_model.as_deref(), m.active_effort.as_deref(), ""),
        };
        out.push_str(&format!(
            "    - handle=@{} adapter={} available=true role={:?} model={} effort={}{source}\n",
            m.handle,
            m.adapter_id,
            m.role,
            model.unwrap_or("default"),
            effort.unwrap_or("default"),
        ));
    }
    out.push_str("  </members>\n");

    out.push_str("  <quotas>\n");
    for q in &snapshots {
        let p5 = q
            .window_5h_remaining_pct
            .map(|p| format!("{p:.0}%"))
            .unwrap_or_else(|| "n/a".into());
        let pw = q
            .weekly_remaining_pct
            .map(|p| format!("{p:.0}%"))
            .unwrap_or_else(|| "n/a".into());
        let exhausted = q.rate_limited_until.is_some()
            || q.window_5h_remaining_pct.is_some_and(|p| p <= 0.5)
            || q.weekly_remaining_pct.is_some_and(|p| p <= 0.5);
        out.push_str(&format!(
            "    - adapter={} plan={} 5h_rem={} weekly_rem={} exhausted={}\n",
            q.adapter_id,
            q.plan_label.as_deref().unwrap_or("unknown"),
            p5,
            pw,
            exhausted
        ));
    }
    out.push_str("  </quotas>\n");

    out.push_str("  <adapter_profiles>\n");
    for (id, cfg) in &config.adapters {
        if !members.iter().any(|member| member.adapter_id == *id) {
            continue;
        }
        let live_models = discovered_options
            .iter()
            .find(|(h, _)| h == id)
            .map(|(_, opts)| format_opts_summary(opts))
            .unwrap_or_else(|| "pending-lazy-spawn".into());
        out.push_str(&format!(
            "    - adapter={} strengths=[{}] latency={} options=[{}]\n",
            id,
            cfg.characteristics.strengths.join(","),
            cfg.characteristics.latency_tier,
            live_models
        ));
    }
    out.push_str("  </adapter_profiles>\n");

    if !jobs.is_empty() || !facts.is_empty() {
        out.push_str("  <episodic_memory>\n");
        out.push_str("    Completed jobs are historical. Check current project state before relying on them.\n");
        for j in &jobs {
            out.push_str(&format!(
                "    - job({}@{}) [{}]: {} (modules: {})\n",
                j.member_handle,
                j.model.as_deref().unwrap_or("default"),
                j.outcome,
                truncate_str(&j.curated_summary, 140),
                j.touched_modules.join(", ")
            ));
        }
        for f in &facts {
            out.push_str(&format!(
                "    - fact[{}] id={} updated_at={}: {}\n",
                f.category,
                f.id,
                f.updated_at,
                truncate_str(&f.summary, 120)
            ));
        }
        out.push_str("  </episodic_memory>\n");
    }

    out.push_str(
        "  <instructions>\n\
         For trivial questions or repo lookups, answer directly. \
         For coding work, call `orchestrator_dispatch` choosing only members with available=true, retaining the listed model and effort for user_selected=true. For other members choose `model` and `effort` \
         (`low` for simple edits, `medium` for features/tests, `high` for complex architecture/debugging; \
         avoid adapters with exhausted=true or remaining quota < 15%). \
         Use your own harness brand's executor member if it is the strongest fit.\n\
         </instructions>\n",
    );
    out.push_str("</orchestrator_telemetry>\n");
    Ok(out)
}

pub fn build_conflict_escalation_prompt(
    member_handle: &str,
    member_branch: &str,
    member_commit: &str,
    conflicting_files: &[String],
    diff_preview: &str,
    turn_id: &str,
) -> String {
    format!(
        "<merge_conflict_escalation>\n\
         Executor @{member_handle} (branch `{member_branch}`, turn `{turn_id}`) produced a Git merge conflict \
         in the session integration worktree.\n\
         Conflicting files: {}\n\
         The broker aborted the conflicting merge. Merge commit `{member_commit}` from `{member_branch}` into your current worktree, \
         inspect peer trajectories if helpful (`trajectory_read`), resolve the conflicts, \
         stage and `git commit --no-edit` to complete the merge. Call `memory_curate_job` if the resolution contains durable project knowledge.\n\
         <conflict_diff>\n{}\n</conflict_diff>\n\
         </merge_conflict_escalation>",
        conflicting_files.join(", "),
        truncate_str(diff_preview, 8000)
    )
}

pub struct MemoryCurationPromptInput<'a> {
    pub member_handle: &'a str,
    pub adapter_id: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub turn_id: &'a str,
    pub task_brief: &'a str,
    pub touched_modules: &'a [String],
    pub reply_summary: &'a str,
}

pub fn build_executor_conflict_prompt(branch: &str, paths: &[String]) -> String {
    format!(
        "<executor_conflict_resolution>Merge `{branch}` into your current executor branch, resolve conflicts, and commit the merge. The integration checkout is managed by Meta-Harness. Conflicting paths from the first attempt: {}.</executor_conflict_resolution>\n",
        paths.join(", "),
    )
}

pub fn build_memory_curation_prompt(input: MemoryCurationPromptInput<'_>) -> String {
    format!(
        "<memory_curation_request>\n\
         A job by @{} (adapter={}, model={}, effort={}, turn_id={}) completed.\n\
         Task brief: {}\n\
         Touched modules: {}\n\
         Summary excerpt: {}\n\
         Decide whether the exchange is worth recalling in a future project task. Greetings, \
         routine acknowledgments, troubleshooting chatter, environment mishaps, and restated task text should be skipped. File changes are \
         optional when an exchange contains a durable decision, finding, or useful completed work. \
         If there is nothing worth saving, reply exactly SKIP without calling a memory write tool.\n\
         Otherwise call `memory_curate_job` with turn_id=\"{}\", member_handle=\"{}\", touched_modules, \
         and a crisp 1-2 sentence `curated_summary` capturing who did what job, \
         which modules changed, and any durable decision, convention, gotcha, ownership, or rationale. Use module directories instead of full file lists. Add an optional `project_fact` for the owner to review.\n\
         Use `memory_recall` before saving durable project facts. When verified work replaces an older agent-authored fact, call `memory_record_fact` with its `fact_id` and `expected_updated_at` to revise it.\n\
         </memory_curation_request>",
        input.member_handle,
        input.adapter_id,
        input.model.unwrap_or("default"),
        input.effort.unwrap_or("default"),
        input.turn_id,
        truncate_str(input.task_brief, 240),
        if input.touched_modules.is_empty() {
            "none".into()
        } else {
            input.touched_modules.join(", ")
        },
        truncate_str(input.reply_summary, 400),
        input.turn_id,
        input.member_handle,
    )
}

pub fn pick_fallback_executor(
    members: &[SessionMember],
    quotas: &[mh_core::QuotaSnapshot],
    ready_adapters: &HashSet<String>,
    exclude_adapter: Option<&str>,
) -> Option<SessionMember> {
    let mut best: Option<(f32, SessionMember)> = None;
    for m in members {
        if exclude_adapter.is_some_and(|ex| ex == m.adapter_id) {
            continue;
        }
        if !ready_adapters.contains(&m.adapter_id) {
            continue;
        }
        let q = quotas.iter().find(|q| q.adapter_id == m.adapter_id);
        if q.is_some_and(|snap| {
            snap.rate_limited_until.is_some()
                || snap.window_5h_remaining_pct.is_some_and(|p| p <= 0.5)
                || snap.weekly_remaining_pct.is_some_and(|p| p <= 0.5)
        }) {
            continue;
        }
        let score = q
            .and_then(
                |snap| match (snap.window_5h_remaining_pct, snap.weekly_remaining_pct) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                },
            )
            .unwrap_or(50.0);
        if best.as_ref().is_none_or(|(b_score, _)| score > *b_score) {
            best = Some((score, m.clone()));
        }
    }
    best.map(|(_, m)| m)
}

fn format_opts_summary(opts: &[DiscoveredConfigOption]) -> String {
    opts.iter()
        .map(|o| {
            let vals: Vec<&str> = o.choices.iter().take(6).map(|c| c.value.as_str()).collect();
            format!("{}:{}", o.id, vals.join("|"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn truncate_str(s: &str, max_chars: usize) -> String {
    s.char_indices()
        .nth(max_chars)
        .map_or_else(|| s.to_owned(), |(end, _)| format!("{}...", &s[..end]))
}
