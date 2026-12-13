use mh_core::sketchboard_plan::{PlanRun, PlanRunStatus, PlanTaskStatus};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{Store, StoreError};

fn active_plan(conn: &Connection, session: &str) -> Result<Option<PlanRun>, StoreError> {
    let text: Option<String> = conn
        .query_row(
            "SELECT state_json FROM sketchboard_plan_runs WHERE session_id = ?1 AND active = 1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    Ok(text.as_deref().map(serde_json::from_str).transpose()?)
}

pub(crate) fn plan_locked_cards(
    conn: &Connection,
    board_id: &str,
) -> Result<std::collections::HashSet<String>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT state_json FROM sketchboard_plan_runs WHERE board_id = ?1 AND active = 1",
    )?;
    let rows = statement.query_map([board_id], |row| row.get::<_, String>(0))?;
    let mut locked = std::collections::HashSet::new();
    for row in rows {
        let run: PlanRun = serde_json::from_str(&row?)?;
        if let Some(group) = run.group_id {
            locked.insert(group);
        }
        locked.extend(
            run.tasks
                .into_iter()
                .filter(|task| task.status.locks_card())
                .map(|task| task.spec.card_id),
        );
    }
    Ok(locked)
}

impl Store {
    pub fn latest_plan(&self, session_id: &str) -> Result<Option<PlanRun>, StoreError> {
        let conn = self.conn()?;
        let text: Option<String> = conn.query_row(
            "SELECT state_json FROM sketchboard_plan_runs WHERE session_id = ?1 ORDER BY rowid DESC LIMIT 1",
            [session_id],
            |row| row.get(0),
        ).optional()?;
        Ok(text.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn latest_workflow(&self, session: &str) -> Result<Option<PlanRun>, StoreError> {
        let raw: Option<String> = self.conn()?.query_row(
            "SELECT state_json FROM sketchboard_plan_runs WHERE session_id = ?1 AND board_id IS NULL
             AND CASE WHEN json_valid(state_json) THEN json_extract(state_json, '$.workflow.template') = 'implement_review_test' END
             ORDER BY rowid DESC LIMIT 1",
            [session], |row| row.get(0),
        ).optional()?;
        Ok(raw.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn has_workflow_check(
        &self,
        session: &str,
        head: &str,
        command: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM sketchboard_plan_runs WHERE session_id = ?1 AND board_id IS NULL
             AND CASE WHEN json_valid(state_json) THEN json_extract(state_json, '$.workflow.checked_head') = ?2
             AND json_extract(state_json, '$.workflow.check_command') = ?3 END)",
            params![session, head, command], |row| row.get(0),
        )?)
    }

    pub fn start_plan(
        &self,
        run: &PlanRun,
        expected_board_revision: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if active_plan(&tx, &run.session_id)?.is_some() {
            return Err(StoreError::Conflict(
                "This chat already has an active plan.".into(),
            ));
        }
        let revision: i64 = tx
            .query_row(
                "SELECT revision FROM whiteboards WHERE id = ?1 AND archived_at IS NULL",
                [&run.board_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("Sketchboard is unavailable.".into()))?;
        if revision != expected_board_revision {
            return Err(StoreError::Conflict(
                "The Sketchboard changed. Preview the plan again.".into(),
            ));
        }
        tx.execute(
            "INSERT INTO sketchboard_plan_runs(id, session_id, board_id, active, state_json) VALUES (?1, ?2, ?3, 1, ?4)",
            params![run.id, run.session_id, run.board_id, serde_json::to_string(run)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn start_workflow_plan(
        &self,
        run: &PlanRun,
        message: crate::NewMessageParams,
    ) -> Result<mh_core::ChatMessage, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if active_plan(&tx, &run.session_id)?.is_some() {
            return Err(StoreError::Conflict(
                "This chat already has an active plan or workflow.".into(),
            ));
        }
        tx.execute(
            "INSERT INTO sketchboard_plan_runs(id, session_id, board_id, active, state_json) VALUES (?1, ?2, NULL, 1, ?3)",
            params![run.id, run.session_id, serde_json::to_string(run)?],
        )?;
        let id = format!("msg_{}", uuid::Uuid::new_v4().simple());
        let created_at = crate::now_millis();
        let seq = crate::messages::insert_message_record(
            &tx,
            &id,
            &message,
            &serde_json::to_string(&message.recipients)?,
            &serde_json::to_string(&message.metadata)?,
            created_at,
        )?;
        tx.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![created_at, run.session_id],
        )?;
        tx.commit()?;
        Ok(mh_core::ChatMessage {
            seq,
            id,
            created_at,
            session_id: message.session_id,
            chain_id: message.chain_id,
            parent_msg_id: message.parent_msg_id,
            sender_kind: message.sender_kind,
            sender_id: message.sender_id,
            recipients: message.recipients,
            kind: message.kind,
            content: message.content,
            turn_id: message.turn_id,
            metadata: message.metadata,
        })
    }

    pub fn update_plan(
        &self,
        session: &str,
        id: &str,
        update: impl FnOnce(&mut PlanRun) -> Result<(), StoreError>,
    ) -> Result<PlanRun, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut run = active_plan(&tx, session)?
            .filter(|run| run.id == id)
            .ok_or_else(|| StoreError::Conflict("The plan is no longer active.".into()))?;
        update(&mut run)?;
        tx.execute(
            "UPDATE sketchboard_plan_runs SET active = ?2, state_json = ?3 WHERE id = ?1",
            params![run.id, run.status.is_open(), serde_json::to_string(&run)?],
        )?;
        tx.commit()?;
        Ok(run)
    }

    pub fn pause_interrupted_plans(&self) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rows = {
            let mut statement =
                tx.prepare("SELECT state_json FROM sketchboard_plan_runs WHERE active = 1")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for row in rows {
            let mut run: PlanRun = serde_json::from_str(&row)?;
            run.status = PlanRunStatus::Paused;
            for task in &mut run.tasks {
                if task.status == PlanTaskStatus::Running {
                    task.status = PlanTaskStatus::Interrupted;
                    task.outcome = Some(
                        "The backend restarted during this task. Review its work before retrying."
                            .into(),
                    );
                }
            }
            run.update_dependencies();
            tx.execute(
                "UPDATE sketchboard_plan_runs SET state_json = ?2 WHERE id = ?1",
                params![run.id, serde_json::to_string(&run)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_core::{
        WhiteboardAuthorKind,
        sketchboard_plan::{PlanPreview, PlanTaskSpec},
    };

    #[test]
    fn an_interrupted_plan_waits_for_confirmation_and_keeps_completed_tasks() {
        let store = Store::open_in_memory().unwrap();
        let session = store
            .create_session(crate::CreateSessionParams {
                id: None,
                project_id: None,
                title: "Plan".into(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: mh_core::IsolationMode::WorktreePerMember,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: mh_core::PermissionPolicy::ApproveForMe,
            })
            .unwrap();
        let board = store
            .ensure_default_whiteboard(None, Some(&session.id), WhiteboardAuthorKind::User, "test")
            .unwrap()
            .unwrap();
        let spec = |id: &str| PlanTaskSpec {
            card_id: id.into(),
            title: id.into(),
            dependencies: Vec::new(),
            estimated_input_tokens: 3,
        };
        let preview = PlanPreview {
            board_id: board.summary.id,
            group_id: None,
            revision: board.summary.revision,
            hop_budget: 8,
            tasks: vec![spec("first"), spec("second")],
        };
        let revision = preview.revision;
        let mut run = PlanRun::new(session.id.clone(), preview, &Default::default());
        run.tasks[0].status = PlanTaskStatus::Done;
        run.tasks[1].status = PlanTaskStatus::Running;
        store.start_plan(&run, revision).unwrap();
        assert!(matches!(
            store.start_plan(&run, revision),
            Err(StoreError::Conflict(_))
        ));
        store.pause_interrupted_plans().unwrap();
        let restored = store.latest_plan(&session.id).unwrap().unwrap();
        assert_eq!(restored.status, PlanRunStatus::Paused);
        assert_eq!(restored.tasks[0].status, PlanTaskStatus::Done);
        assert_eq!(restored.tasks[1].status, PlanTaskStatus::Interrupted);
    }
}
