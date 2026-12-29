use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{MutexGuard, PoisonError},
};

use mh_core::{
    DiffStat, TrajectoryDetailLevel, TrajectoryEvent, TrajectoryEventKind, TurnStatus,
    TurnTrajectory,
    trajectory_activity::{MAX_TRAJECTORY_EVENT_BYTES, TrajectoryActivityTracker},
};

use crate::{Store, StoreError, now_millis};

pub(crate) fn fail_running_trajectories(
    tx: &rusqlite::Transaction<'_>,
) -> Result<usize, StoreError> {
    tx.execute(
        "UPDATE handoffs SET result='Interrupted by server restart.'
         WHERE result IS NULL AND helper_turn_id IN (SELECT turn_id FROM turn_trajectories WHERE status='running')",
        [],
    )?;
    Ok(tx.execute(
        "UPDATE turn_trajectories
         SET status = 'failed', finished_at = ?1,
             summary = CASE WHEN summary = '' THEN 'Interrupted by server restart.' ELSE summary END
         WHERE status = 'running'",
        [now_millis()],
    )?)
}

#[derive(Debug, Clone)]
pub struct StartTrajectoryParams {
    pub turn_id: Option<String>,
    pub session_id: String,
    pub request_id: String,
    pub source: crate::TurnSource,
    pub member_handle: String,
    pub adapter_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree_branch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PaginatedTrajectoryRead {
    pub trajectory: TurnTrajectory,
    pub detail: TrajectoryDetailLevel,
    pub page: u32,
    pub has_more: bool,
    pub events: Vec<TrajectoryEvent>,
}

#[derive(Debug, Clone, Copy)]
pub enum TrajectoryCursor {
    Latest,
    Before(i64),
    After(i64),
}

pub struct TrajectoryEventPage {
    pub events: Vec<TrajectoryEvent>,
    pub has_more: bool,
    pub oldest_id: Option<i64>,
    pub total_events: Option<i64>,
}

// Avoid transferring large payloads out of SQLite for interactive pages. The full
// archive and per-event reads keep the original payload, including image sources.
const WORKSPACE_EVENT_COLUMNS: &str = r#"
    SELECT id, turn_id, event_kind,
           CASE WHEN length(CAST(payload_json AS BLOB)) <= ?2 THEN payload_json
                WHEN json_valid(payload_json) THEN json_object(
                    'truncated', json('true'),
                    'toolCallId', CASE WHEN json_type(payload_json, '$.toolCallId') = 'text'
                                       THEN json_extract(payload_json, '$.toolCallId') END,
                    'tool_call_id', CASE WHEN json_type(payload_json, '$.tool_call_id') = 'text'
                                         THEN json_extract(payload_json, '$.tool_call_id') END,
                    'terminal_id', CASE WHEN json_type(payload_json, '$.terminal_id') = 'text'
                                        THEN json_extract(payload_json, '$.terminal_id') END,
                    'name', CASE WHEN json_extract(payload_json, '$.title') =
                                      'View Image ' || json_extract(payload_json, '$.rawInput.path')
                                 THEN 'view_image'
                                 ELSE substr(json_extract(payload_json, '$.name'), 1, 96) END,
                    'title', substr(json_extract(payload_json, '$.title'), 1, 192),
                    'command', substr(json_extract(payload_json, '$.command'), 1, 160),
                    'kind', substr(json_extract(payload_json, '$.kind'), 1, 32),
                    'status', substr(json_extract(payload_json, '$.status'), 1, 32),
                    'text', substr(json_extract(payload_json, '$.text'), 1, 280),
                    'path', substr(json_extract(payload_json, '$.path'), 1, 224),
                    'skill_name', substr(json_extract(payload_json, '$.skill_name'), 1, 96),
                    'output_tail', substr(coalesce(json_extract(payload_json, '$.output_delta'),
                        json_extract(payload_json, '$.output_tail')), -256),
                    'exit_code', CASE WHEN json_type(payload_json, '$.exit_code') = 'integer'
                                      THEN json_extract(payload_json, '$.exit_code') END,
                    'rawInput', CASE WHEN json_type(payload_json, '$.rawInput') = 'object' THEN json_object(
                        'path', substr(json_extract(payload_json, '$.rawInput.path'), 1, 512),
                        'question', substr(coalesce(json_extract(payload_json, '$.rawInput.question'),
                            json_extract(payload_json, '$.rawInput.arguments.question')), 1, 256)) END)
                ELSE '{}' END,
           created_at
    FROM trajectory_events WHERE turn_id = ?1"#;

const MAX_TRAJECTORY_PAGE_BYTES: usize = 512 * 1024;

pub(crate) struct LiveActivity {
    pub(crate) session_id: String,
    tracker: TrajectoryActivityTracker,
}

impl Store {
    pub(crate) fn trajectory_activity(&self) -> MutexGuard<'_, HashMap<String, LiveActivity>> {
        self.active_trajectory_activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start_trajectory(&self, p: StartTrajectoryParams) -> Result<TurnTrajectory, StoreError> {
        let turn_id = p
            .turn_id
            .unwrap_or_else(|| format!("turn_{}", uuid::Uuid::new_v4().simple()));
        let started_at = now_millis();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO turn_trajectories (
                turn_id, session_id, member_handle, adapter_id, model, effort,
                worktree_branch, status, summary, touched_files, diff_stat_json, started_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'running', '', '[]', '{}', ?8)",
            params![
                turn_id,
                p.session_id,
                p.member_handle,
                p.adapter_id,
                p.model,
                p.effort,
                p.worktree_branch,
                started_at,
            ],
        )?;
        crate::handoffs::record_turn(&tx, &p.session_id, &p.request_id, &turn_id, &p.source)?;
        tx.commit()?;
        self.trajectory_activity().insert(
            turn_id.clone(),
            LiveActivity {
                session_id: p.session_id.clone(),
                tracker: TrajectoryActivityTracker::default(),
            },
        );
        Ok(TurnTrajectory {
            turn_id,
            session_id: p.session_id,
            member_handle: p.member_handle,
            adapter_id: p.adapter_id,
            model: p.model,
            effort: p.effort,
            worktree_branch: p.worktree_branch,
            head_commit_sha: None,
            status: TurnStatus::Running,
            summary: String::new(),
            touched_files: Vec::new(),
            diff_stat: DiffStat::default(),
            started_at,
            finished_at: None,
            latest_activity: None,
        })
    }

    pub fn append_trajectory_events(
        &self,
        turn_id: &str,
        events: &[(TrajectoryEventKind, Value)],
    ) -> Result<Vec<TrajectoryEvent>, StoreError> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let now = now_millis();
        let mut inserted = Vec::with_capacity(events.len());
        {
            let mut stmt = tx.prepare(
                "INSERT INTO trajectory_events (turn_id, event_kind, payload_json, created_at)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE ?2 <> 'skill' OR NOT EXISTS (
                     SELECT 1 FROM trajectory_events WHERE turn_id = ?1 AND event_kind = 'skill'
                     AND json_extract(payload_json, '$.skill_id') = json_extract(?3, '$.skill_id')
                 )",
            )?;
            for (kind, payload) in events {
                let payload_json = serde_json::to_string(payload)?;
                if stmt.execute(params![turn_id, kind.as_str(), payload_json, now])? == 0 {
                    continue;
                }
                let id = tx.last_insert_rowid();
                inserted.push(TrajectoryEvent {
                    id,
                    turn_id: turn_id.to_string(),
                    event_kind: *kind,
                    payload: payload.clone(),
                    created_at: now,
                });
            }
        }
        tx.commit()?;
        if let Some(activity) = self.trajectory_activity().get_mut(turn_id) {
            for event in &inserted {
                activity.tracker.observe(event.event_kind, &event.payload);
            }
        }
        Ok(inserted)
    }

    pub fn set_trajectory_settings(
        &self,
        turn_id: &str,
        model: Option<&str>,
        effort: Option<&str>,
        access: &[mh_core::AccessScopeSpec],
        orchestrator: bool,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE turn_trajectories SET model = ?2, effort = ?3 WHERE turn_id = ?1",
            params![turn_id, model, effort],
        )?;
        tx.execute(
            "UPDATE request_turns SET report_access=?2, report_orchestrator=?3 WHERE turn_id=?1",
            params![turn_id, serde_json::to_string(access)?, orchestrator],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_trajectory(
        &self,
        turn_id: &str,
        status: TurnStatus,
        result: &str,
        touched_files: &[String],
        diff_stat: &DiffStat,
        head_commit_sha: Option<&str>,
    ) -> Result<TurnTrajectory, StoreError> {
        let finished_at = now_millis();
        let touched_json = serde_json::to_string(touched_files)?;
        let stat_json = serde_json::to_string(diff_stat)?;
        let summary = if status == TurnStatus::Completed {
            mh_core::truncate_str(result, 400)
        } else {
            result.to_owned()
        };
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE turn_trajectories
             SET status = ?1, summary = ?2, touched_files = ?3,
                 diff_stat_json = ?4, head_commit_sha = COALESCE(?5, head_commit_sha),
                 finished_at = ?6
             WHERE turn_id = ?7",
            params![
                status.as_str(),
                summary,
                touched_json,
                stat_json,
                head_commit_sha,
                finished_at,
                turn_id,
            ],
        )?;
        tx.execute(
            "UPDATE handoffs SET result=?2 WHERE helper_turn_id=?1 AND result IS NULL",
            params![turn_id, result],
        )?;
        crate::reports::finish_report(&tx, turn_id, result)?;
        let session: String = tx.query_row(
            "SELECT session_id FROM turn_trajectories WHERE turn_id=?1",
            [turn_id],
            |row| row.get(0),
        )?;
        crate::reports::settle(&tx, Some(&session))?;
        tx.commit()?;
        self.trajectory_activity().remove(turn_id);
        drop(conn);
        self.get_trajectory(turn_id)
    }

    pub fn get_trajectory(&self, turn_id: &str) -> Result<TurnTrajectory, StoreError> {
        let conn = self.conn()?;
        let mut trajectory = conn
            .query_row(
                "SELECT turn_id, session_id, member_handle, adapter_id, model, effort,
                    worktree_branch, head_commit_sha, status, summary, touched_files,
                    diff_stat_json, started_at, finished_at
             FROM turn_trajectories WHERE turn_id = ?1",
                params![turn_id],
                map_trajectory_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("trajectory {turn_id}")))?;
        attach_live_activity(self, &conn, &mut trajectory)?;
        Ok(trajectory)
    }

    pub fn list_trajectories(
        &self,
        session_id: &str,
        member_handle: Option<&str>,
        limit: u32,
    ) -> Result<Vec<TurnTrajectory>, StoreError> {
        let conn = self.conn()?;
        let limit_i = i64::from(limit.clamp(1, 200));
        let mut list = if let Some(handle) = member_handle {
            let mut stmt = conn.prepare(
                "SELECT turn_id, session_id, member_handle, adapter_id, model, effort,
                        worktree_branch, head_commit_sha, status, summary, touched_files,
                        diff_stat_json, started_at, finished_at
                 FROM turn_trajectories
                 WHERE session_id = ?1 AND member_handle = ?2
                 ORDER BY started_at DESC, rowid DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![session_id, handle, limit_i], map_trajectory_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT turn_id, session_id, member_handle, adapter_id, model, effort,
                        worktree_branch, head_commit_sha, status, summary, touched_files,
                        diff_stat_json, started_at, finished_at
                 FROM turn_trajectories
                 WHERE session_id = ?1
                 ORDER BY started_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![session_id, limit_i], map_trajectory_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for trajectory in &mut list {
            attach_live_activity(self, &conn, trajectory)?;
        }
        Ok(list)
    }

    pub fn list_trajectory_page(
        &self,
        turn_id: &str,
        cursor: TrajectoryCursor,
        limit: u32,
        omit_total: bool,
    ) -> Result<TrajectoryEventPage, StoreError> {
        let conn = self.conn()?;
        let limit = limit.clamp(1, 500) as usize;
        let (events, has_more) = read_workspace_events(&conn, turn_id, cursor, limit)?;
        let total_events = (!omit_total)
            .then(|| {
                conn.query_row(
                    "SELECT COUNT(*) FROM trajectory_events WHERE turn_id = ?1",
                    [turn_id],
                    |row| row.get(0),
                )
            })
            .transpose()?;
        Ok(TrajectoryEventPage {
            oldest_id: events.first().map(|event| event.id),
            events,
            has_more,
            total_events,
        })
    }

    pub fn list_trajectory_events(
        &self,
        turn_id: &str,
    ) -> Result<Vec<TrajectoryEvent>, StoreError> {
        self.list_trajectory_events_bounded(turn_id, None)
    }

    pub fn get_trajectory_event(
        &self,
        turn_id: &str,
        event_id: i64,
    ) -> Result<TrajectoryEvent, StoreError> {
        self.conn()?
            .query_row(
                "SELECT id, turn_id, event_kind, payload_json, created_at
                 FROM trajectory_events WHERE id = ?1 AND turn_id = ?2",
                params![event_id, turn_id],
                map_event_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("trajectory event {turn_id}/{event_id}")))
    }

    pub fn list_trajectory_events_bounded(
        &self,
        turn_id: &str,
        limit: Option<u32>,
    ) -> Result<Vec<TrajectoryEvent>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, turn_id, event_kind, payload_json, created_at
             FROM trajectory_events
             WHERE turn_id = ?1
             ORDER BY id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![turn_id, limit.map_or(-1, i64::from)], map_event_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn all_session_trajectories(
        &self,
        session_id: &str,
    ) -> Result<Vec<TurnTrajectory>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT turn_id, session_id, member_handle, adapter_id, model, effort,
                    worktree_branch, head_commit_sha, status, summary, touched_files,
                    diff_stat_json, started_at, finished_at
             FROM turn_trajectories WHERE session_id = ?1 ORDER BY started_at, turn_id",
        )?;
        stmt.query_map([session_id], map_trajectory_row)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Reads trajectory events filtered by detail level and bounded to `max_bytes` (default 16 KB)
    /// per page so peer agents can inspect trajectories safely without context overflow.
    pub fn read_trajectory_paginated(
        &self,
        turn_id: &str,
        detail: TrajectoryDetailLevel,
        page: u32,
        max_bytes: usize,
    ) -> Result<PaginatedTrajectoryRead, StoreError> {
        let trajectory = self.get_trajectory(turn_id)?;
        if detail == TrajectoryDetailLevel::Summary {
            return Ok(PaginatedTrajectoryRead {
                trajectory,
                detail,
                page: 0,
                has_more: false,
                events: Vec::new(),
            });
        }

        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, turn_id, event_kind, payload_json, created_at
             FROM trajectory_events WHERE turn_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([turn_id], map_event_row)?;
        let budget = max_bytes.max(1024);
        let mut events = Vec::new();
        let mut current_page = 0;
        let mut current_bytes = 0;
        let mut has_more = false;
        for row in rows {
            let mut ev = row?;
            let include = match detail {
                TrajectoryDetailLevel::Summary => false,
                TrajectoryDetailLevel::ToolCalls => matches!(
                    ev.event_kind,
                    TrajectoryEventKind::ToolCall
                        | TrajectoryEventKind::Terminal
                        | TrajectoryEventKind::Error
                        | TrajectoryEventKind::Plan
                        | TrajectoryEventKind::Skill
                ),
                TrajectoryDetailLevel::Diffs => {
                    matches!(ev.event_kind, TrajectoryEventKind::Diff)
                }
                TrajectoryDetailLevel::Full => true,
            };
            if !include {
                continue;
            }
            let sz = serde_json::to_string(&ev)?.len();
            if current_bytes != 0 && sz > budget - current_bytes {
                if current_page == page {
                    has_more = true;
                    break;
                }
                current_page += 1;
                current_bytes = 0;
            }
            current_bytes += sz.min(budget);
            if current_page == page {
                if sz > budget {
                    ev.payload = serde_json::json!({
                        "omitted": "Event exceeds the trajectory page byte limit.",
                        "original_event_bytes": sz,
                    });
                }
                events.push(ev);
            }
        }

        Ok(PaginatedTrajectoryRead {
            trajectory,
            detail,
            page,
            has_more,
            events,
        })
    }
}

fn map_trajectory_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TurnTrajectory> {
    let touched_str: String = row.get(10)?;
    let stat_str: String = row.get(11)?;
    Ok(TurnTrajectory {
        turn_id: row.get(0)?,
        session_id: row.get(1)?,
        member_handle: row.get(2)?,
        adapter_id: row.get(3)?,
        model: row.get(4)?,
        effort: row.get(5)?,
        worktree_branch: row.get(6)?,
        head_commit_sha: row.get(7)?,
        status: TurnStatus::parse(&row.get::<_, String>(8)?),
        summary: row.get(9)?,
        touched_files: serde_json::from_str(&touched_str).unwrap_or_default(),
        diff_stat: serde_json::from_str(&stat_str).unwrap_or_default(),
        started_at: row.get(12)?,
        finished_at: row.get(13)?,
        latest_activity: None,
    })
}

fn attach_live_activity(
    store: &Store,
    conn: &rusqlite::Connection,
    trajectory: &mut TurnTrajectory,
) -> Result<(), StoreError> {
    if trajectory.status != TurnStatus::Running {
        return Ok(());
    }
    if let Some(activity) = store.trajectory_activity().get(&trajectory.turn_id) {
        trajectory.latest_activity = activity.tracker.latest().cloned();
        return Ok(());
    }
    let (events, _) =
        read_workspace_events(conn, &trajectory.turn_id, TrajectoryCursor::Latest, 24)?;
    let mut preview = TrajectoryActivityTracker::default();
    for event in events {
        preview.observe(event.event_kind, &event.payload);
    }
    trajectory.latest_activity = preview.latest().cloned();
    Ok(())
}

fn read_workspace_events(
    conn: &rusqlite::Connection,
    turn_id: &str,
    cursor: TrajectoryCursor,
    limit: usize,
) -> Result<(Vec<TrajectoryEvent>, bool), StoreError> {
    let (suffix, boundary) = match cursor {
        TrajectoryCursor::Latest => (" ORDER BY id DESC LIMIT ?3", None),
        TrajectoryCursor::Before(id) => (" AND id < ?4 ORDER BY id DESC LIMIT ?3", Some(id)),
        TrajectoryCursor::After(id) => (" AND id > ?4 ORDER BY id ASC LIMIT ?3", Some(id)),
    };
    let mut stmt = conn.prepare_cached(&format!("{WORKSPACE_EVENT_COLUMNS}{suffix}"))?;
    let payload_limit = MAX_TRAJECTORY_EVENT_BYTES as i64;
    let query_limit = (limit + 1) as i64;
    let mut rows = match boundary {
        Some(id) => stmt.query(params![turn_id, payload_limit, query_limit, id])?,
        None => stmt.query(params![turn_id, payload_limit, query_limit])?,
    };
    let mut bytes = 0;
    let mut events = Vec::new();
    let mut has_more = false;
    while let Some(row) = rows.next()? {
        // Include the row envelope and comma as well as the projected payload.
        let event = map_event_row(row)?.bound_workspace_payload();
        let row_bytes = serde_json::to_vec(&event)?.len() + 1;
        if events.len() == limit || bytes + row_bytes > MAX_TRAJECTORY_PAGE_BYTES {
            has_more = true;
            break;
        }
        bytes += row_bytes;
        events.push(event);
    }
    if !matches!(cursor, TrajectoryCursor::After(_)) {
        events.reverse();
    }
    Ok((events, has_more))
}

fn map_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrajectoryEvent> {
    let payload_str: String = row.get(3)?;
    let payload =
        serde_json::from_str(&payload_str).unwrap_or_else(|_| Value::Object(Default::default()));
    Ok(TrajectoryEvent {
        id: row.get(0)?,
        turn_id: row.get(1)?,
        event_kind: TrajectoryEventKind::parse(&row.get::<_, String>(2)?),
        payload,
        created_at: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateSessionParams;
    use mh_core::{IsolationMode, PermissionPolicy};
    use serde_json::json;

    fn fixture() -> (Store, TurnTrajectory) {
        let store = Store::open_in_memory().unwrap();
        let session = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Trajectory fixture".to_owned(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: IsolationMode::SharedCwd,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let turn = store
            .start_trajectory(StartTrajectoryParams {
                request_id: store
                    .open_request(&session.id, "fixture", crate::RequestBudget::new(6))
                    .unwrap()
                    .id,
                source: Default::default(),
                turn_id: None,
                session_id: session.id,
                member_handle: "fixture".to_owned(),
                adapter_id: "codex".to_owned(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap();
        (store, turn)
    }

    #[test]
    fn helper_updates_only_reach_the_asking_member_in_fresh_and_reused_prompts() {
        let (store, caller) = fixture();
        let session = &caller.session_id;
        let child = store
            .start_trajectory(StartTrajectoryParams {
                session_id: session.clone(),
                request_id: "fixture".into(),
                source: crate::TurnSource::Consult(caller.turn_id),
                turn_id: None,
                member_handle: "helper".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap();
        for (kind, body, metadata) in [
            (mh_core::MessageKind::Text, "Progress", json!({})),
            (
                mh_core::MessageKind::ConsultThread,
                "Result",
                json!({"consult_role":"answer"}),
            ),
            (
                mh_core::MessageKind::Text,
                "Directed handoff",
                json!({"via":"mcp_chat_send_message"}),
            ),
            (
                mh_core::MessageKind::UserQuestion,
                "Owner decision",
                json!({}),
            ),
        ] {
            store
                .append_message(crate::NewMessageParams {
                    id: None,
                    session_id: session.clone(),
                    chain_id: "fixture".into(),
                    parent_msg_id: None,
                    sender_kind: mh_core::SenderKind::Member,
                    sender_id: "helper".into(),
                    recipients: vec!["other".into()],
                    kind,
                    content: body.into(),
                    turn_id: Some(child.turn_id.clone()),
                    metadata,
                })
                .unwrap();
        }
        for since in [None, Some(0)] {
            let texts = |name, limit| {
                store
                    .list_member_prompt_messages(session, since, limit, Some(name))
                    .unwrap()
                    .0
                    .into_iter()
                    .map(|m| m.content)
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                texts("fixture", 10),
                ["Progress", "Result", "Directed handoff", "Owner decision"]
            );
            assert_eq!(texts("other", 2), ["Directed handoff", "Owner decision"]);
            assert_eq!(texts("other", 10), ["Directed handoff", "Owner decision"]);
        }
        assert_eq!(store.list_messages(session, None, 10).unwrap().len(), 4);
    }

    #[test]
    fn pending_handoffs_survive_confirmation_but_never_replay_interrupted_work() {
        let (store, caller) = fixture();
        let sid = &caller.session_id;
        let post = |status: &str| {
            store
                .append_message(crate::NewMessageParams {
                    id: None,
                    session_id: sid.clone(),
                    chain_id: "fixture".into(),
                    sender_kind: mh_core::SenderKind::Orchestrator,
                    sender_id: caller.member_handle.clone(),
                    recipients: vec!["reader".into(), "writer".into()],
                    kind: mh_core::MessageKind::DispatchCard,
                    content: "Review".into(),
                    turn_id: Some(caller.turn_id.clone()),
                    parent_msg_id: None,
                    metadata: json!({"status":status,"dispatch_id":status,"dispatches":[]}),
                })
                .unwrap()
        };
        let accepted = post("dispatched");
        let waiting = post("awaiting_confirmation");
        let pending = || store.pending_handoffs(sid, &caller.turn_id).unwrap();
        assert_eq!(pending().len(), 4);
        let refused = post("pending");
        store
            .fail_pending_handoffs(sid, &refused.id, None, "Target unavailable")
            .unwrap();
        assert!(
            pending()[4..]
                .iter()
                .all(|task| task.failure.as_deref() == Some("Target unavailable"))
        );
        let start = |handle: &str| {
            store.start_trajectory(StartTrajectoryParams {
                turn_id: None,
                session_id: sid.clone(),
                request_id: "fixture".into(),
                source: crate::TurnSource::Handoffs(vec![accepted.id.clone()]),
                member_handle: handle.into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
        };
        assert!(start("unrelated").is_err());
        assert_eq!(pending().len(), 6);
        start("reader").unwrap();
        assert_eq!(pending().len(), 5);
        assert!(start("reader").is_err());
        assert_eq!(pending().len(), 5);
        store.reconcile_startup_state().unwrap();
        let rows = pending();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].target, "writer");
        assert_eq!(
            rows[0].failure.as_deref(),
            Some("Interrupted by server restart.")
        );
        assert!(
            rows[1..3]
                .iter()
                .all(|row| row.message_id == waiting.id && row.failure.is_none())
        );
        assert!(start("writer").is_err());
        assert!(
            rows[3..]
                .iter()
                .all(|task| task.failure.as_deref() == Some("Target unavailable"))
        );
        store.stop_requests(sid, &["fixture"]).unwrap();
        assert!(pending().iter().all(|row| row.failure.is_some()));
        assert_eq!(pending()[0].failure, rows[0].failure);
    }

    #[test]
    fn peer_batch_records_every_source_and_rolls_back_an_invalid_batch() {
        use crate::{NewMessageParams, TurnSource};
        use mh_core::{MessageKind, SenderKind};
        let (store, caller) = fixture();
        let session = &caller.session_id;
        let post = |target: &str| {
            store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: session.clone(),
                    chain_id: "fixture".into(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::Member,
                    sender_id: "fixture".into(),
                    recipients: vec![target.into()],
                    kind: MessageKind::Text,
                    content: "Review".into(),
                    turn_id: Some(caller.turn_id.clone()),
                    metadata: json!({"via":"mcp_chat_send_message"}),
                })
                .unwrap()
                .id
        };
        let first = post("reader");
        let second = post("reader");
        let unrelated = post("other");
        let pending = || store.pending_handoffs(session, &caller.turn_id).unwrap();
        assert_eq!(pending().len(), 3);
        let start = |messages| {
            store.start_trajectory(StartTrajectoryParams {
                session_id: session.clone(),
                request_id: "fixture".into(),
                source: TurnSource::Handoffs(messages),
                turn_id: Some("batch".into()),
                member_handle: "reader".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
        };
        assert!(start(vec![first.clone(), unrelated]).is_err());
        assert_eq!(pending().len(), 3);
        assert!(store.get_trajectory("batch").is_err());
        assert!(
            store
                .request_handoffs(session, "fixture")
                .unwrap()
                .is_empty()
        );
        start(vec![first.clone(), second.clone()]).unwrap();
        assert_eq!(pending().len(), 1);
        assert_eq!(pending()[0].target, "other");
        store
            .finish_trajectory(
                "batch",
                TurnStatus::Failed,
                "Reader unavailable",
                &[],
                &DiffStat::default(),
                None,
            )
            .unwrap();
        let links = store.request_handoffs(session, "fixture").unwrap();
        assert_eq!(links.len(), 2);
        for (link, id) in links.iter().zip([first, second]) {
            assert_eq!(link.source_message_id.as_deref(), Some(id.as_str()));
            assert_eq!(link.caller_turn_id, caller.turn_id);
            assert_eq!(link.helper_turn_id, "batch");
            assert!(!link.waits);
            assert_eq!(link.status, TurnStatus::Failed);
            assert_eq!(link.result.as_deref(), Some("Reader unavailable"));
        }
    }

    #[test]
    fn a_consult_keeps_the_full_answer_and_a_short_trajectory_summary() {
        let (store, caller) = fixture();
        let helper = store
            .start_trajectory(StartTrajectoryParams {
                session_id: caller.session_id.clone(),
                request_id: "fixture".into(),
                source: crate::TurnSource::Consult(caller.turn_id),
                turn_id: None,
                member_handle: "reader".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap();
        let prefix = "📚".repeat(400);
        let result = format!("{prefix} keep the final line");
        let finished = store
            .finish_trajectory(
                &helper.turn_id,
                TurnStatus::Completed,
                &result,
                &[],
                &DiffStat::default(),
                None,
            )
            .unwrap();
        assert_eq!(finished.summary, format!("{prefix}..."));
        let links = store
            .request_handoffs(&caller.session_id, "fixture")
            .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].result.as_deref(), Some(result.as_str()));
    }

    #[test]
    fn consult_links_are_scoped_and_survive_interrupted_turns() {
        let (store, caller) = fixture();
        let sid = &caller.session_id;
        let params = |request: &str, id: &str| StartTrajectoryParams {
            turn_id: Some(id.into()),
            session_id: sid.clone(),
            request_id: request.into(),
            source: crate::TurnSource::Consult(caller.turn_id.clone()),
            member_handle: "reader".into(),
            adapter_id: "codex".into(),
            model: None,
            effort: None,
            worktree_branch: None,
        };
        store
            .open_request(sid, "other", crate::RequestBudget::new(6))
            .unwrap();
        assert!(store.start_trajectory(params("other", "wrong")).is_err());
        assert!(store.get_trajectory("wrong").is_err());
        store.start_trajectory(params("fixture", "reader")).unwrap();
        let links = || store.request_handoffs(sid, "fixture").unwrap();
        let running = links();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].caller_turn_id, caller.turn_id);
        assert_eq!(running[0].helper_turn_id, "reader");
        assert_eq!(running[0].status, TurnStatus::Running);
        assert!(running[0].result.is_none());
        assert!(running[0].waits);
        assert!(store.request_handoffs(sid, "other").unwrap().is_empty());
        assert_eq!(store.reconcile_startup_state().unwrap().failed_turns, 2);
        let failed = links();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].status, TurnStatus::Failed);
        assert_eq!(
            failed[0].result.as_deref(),
            Some("Interrupted by server restart.")
        );
        assert_eq!(store.reconcile_startup_state().unwrap().failed_turns, 0);
        assert_eq!(links(), failed);
    }

    #[test]
    fn pages_a_large_turn_without_expanding_the_trajectory_list() {
        let (store, turn) = fixture();
        let events = (0..500)
            .map(|index| {
                (
                    TrajectoryEventKind::Thought,
                    json!({"text": format!("Worker step {index}: {}", "🦀".repeat(240))}),
                )
            })
            .collect::<Vec<_>>();
        let stored = store
            .append_trajectory_events(&turn.turn_id, &events)
            .unwrap();
        let list = store.list_trajectories(&turn.session_id, None, 40).unwrap();
        let latest = list[0].latest_activity.as_ref().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(latest.text.chars().count(), 160);

        let tail = store
            .list_trajectory_page(&turn.turn_id, TrajectoryCursor::Latest, 150, false)
            .unwrap();
        assert_eq!(tail.total_events, Some(500));
        assert!(tail.has_more);
        assert_eq!(tail.events.len(), 150);
        assert_eq!(tail.oldest_id, Some(stored[350].id));
        assert_eq!(tail.events.last().unwrap().id, stored[499].id);

        let earlier = store
            .list_trajectory_page(
                &turn.turn_id,
                TrajectoryCursor::Before(stored[350].id),
                150,
                false,
            )
            .unwrap();
        assert_eq!(earlier.oldest_id, Some(stored[200].id));
        assert_eq!(earlier.events.last().unwrap().id, stored[349].id);
        assert!(earlier.has_more);

        let reconnect = store
            .list_trajectory_page(
                &turn.turn_id,
                TrajectoryCursor::After(stored[497].id),
                1,
                true,
            )
            .unwrap();
        assert_eq!(reconnect.oldest_id, Some(stored[498].id));
        assert!(reconnect.has_more);
        assert_eq!(reconnect.total_events, None);
        let final_page = store
            .list_trajectory_page(
                &turn.turn_id,
                TrajectoryCursor::After(stored[498].id),
                150,
                true,
            )
            .unwrap();
        assert_eq!(final_page.oldest_id, Some(stored[499].id));
        assert!(!final_page.has_more);
        assert_eq!(
            store.list_trajectory_events(&turn.turn_id).unwrap().len(),
            500
        );
    }

    #[test]
    fn reopening_a_running_turn_keeps_the_active_tool_beyond_the_recent_page() {
        let (store, turn) = fixture();
        let tool_id = format!("tool-{}", "x".repeat(800));
        let mut events = vec![(
            TrajectoryEventKind::ToolCall,
            json!({
                "toolCallId":tool_id,"title":"Long-running build","status":"in_progress",
                "rawInput":{"command":"build"}
            }),
        )];
        events.extend((0..40).map(|_| {
            (
                TrajectoryEventKind::Thought,
                json!({"text":"while building"}),
            )
        }));
        events.push((
            TrajectoryEventKind::ToolCall,
            json!({"toolCallId":tool_id,"output_delta":"x".repeat(30_000)}),
        ));
        store
            .append_trajectory_events(&turn.turn_id, &events)
            .unwrap();
        let active = store
            .get_trajectory(&turn.turn_id)
            .unwrap()
            .latest_activity
            .unwrap();
        assert_eq!(active.text, "Long-running build");
        assert_eq!(active.label, "Running");
        let page = store
            .list_trajectory_page(&turn.turn_id, TrajectoryCursor::Latest, 100, false)
            .unwrap();
        let original = &page.events[0].payload;
        let output_update = &page.events[41].payload;
        assert_eq!(original["toolCallId"], output_update["toolCallId"]);
        assert_eq!(original["rawInput"]["command"], "build");
        assert!(output_update.get("rawInput").is_none());
        assert_eq!(
            store.list_trajectory_events(&turn.turn_id).unwrap()[0].payload["toolCallId"],
            tool_id
        );
        store
            .append_trajectory_events(
                &turn.turn_id,
                &[(
                    TrajectoryEventKind::ToolCall,
                    json!({"toolCallId":tool_id,"status":"completed"}),
                )],
            )
            .unwrap();
        assert_eq!(
            store
                .get_trajectory(&turn.turn_id)
                .unwrap()
                .latest_activity
                .unwrap()
                .label,
            "Thinking"
        );
    }

    #[test]
    fn workspace_payload_is_bounded_while_image_and_full_archive_keep_the_source() {
        let (store, turn) = fixture();
        let full = json!({
            "status": "completed", "title": "View Image diagram.png", "toolCallId": "image",
            "rawInput": {"path": "diagram.png"}, "rawOutput": "payload".repeat(200_000)
        });
        let [event]: [TrajectoryEvent; 1] = store
            .append_trajectory_events(
                &turn.turn_id,
                &[(TrajectoryEventKind::ToolCall, full.clone())],
            )
            .unwrap()
            .try_into()
            .unwrap();
        let page = store
            .list_trajectory_page(&turn.turn_id, TrajectoryCursor::Latest, 150, false)
            .unwrap();
        assert_eq!(page.events[0].payload["truncated"], true);
        assert_eq!(page.events[0].payload["rawInput"]["path"], "diagram.png");
        assert_eq!(page.events[0].payload["name"], "view_image");
        assert!(
            serde_json::to_vec(&page.events[0].payload).unwrap().len()
                <= MAX_TRAJECTORY_EVENT_BYTES
        );
        assert_eq!(
            store
                .get_trajectory_event(&turn.turn_id, event.id)
                .unwrap()
                .payload,
            full
        );
        assert_eq!(
            store.list_trajectory_events(&turn.turn_id).unwrap()[0].payload,
            full
        );
    }
}
