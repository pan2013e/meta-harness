pub mod error;
pub mod memory;
pub mod messages;
pub mod migrations;
mod passkeys;
pub mod projects;
pub mod sessions;
pub mod settings;
pub mod skills;
pub mod trajectories;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;

pub use error::StoreError;
pub use memory::{AdapterQuotaPref, RecordEpisodicJobParams};
pub use messages::NewMessageParams;
pub use sessions::{CreateSessionParams, PatchSessionParams, UpsertMemberParams};
pub use skills::SkillStateRow;
pub use trajectories::{PaginatedTrajectoryRead, StartTrajectoryParams};

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        migrations::apply_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        migrations::apply_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub(crate) fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn
            .lock()
            .map_err(|e| StoreError::Conflict(format!("database mutex poisoned: {e}")))
    }
}

pub(crate) fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_core::{
        IsolationMode, MemberRole, MessageKind, PermissionPolicy, SenderKind,
        TrajectoryDetailLevel, TrajectoryEventKind, TurnStatus,
    };
    use serde_json::json;

    #[test]
    fn late_question_answers_follow_the_read_cursor_in_source_and_fork() {
        let store = Store::open_in_memory().unwrap();
        let session = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Source".into(),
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
        let add = |kind, content: &str, metadata| {
            store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: session.id.clone(),
                    chain_id: "test".into(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::Member,
                    sender_id: "codex".into(),
                    recipients: vec![],
                    kind,
                    content: content.into(),
                    turn_id: None,
                    metadata,
                })
                .unwrap()
        };
        let question = add(
            MessageKind::UserQuestion,
            "Which file?",
            json!({"question_state":"pending"}),
        );
        let seen = add(MessageKind::Text, "I will check.", json!({}));
        store
            .resolve_question(
                &question.id,
                &json!({"question_state":"accept","answer":{"file":"main.rs"}}),
            )
            .unwrap();
        let later = add(MessageKind::Text, "Continuing.", json!({}));
        store
            .save_session_fork(&session.id, "fork", "branch", "checkout", &[], &[])
            .unwrap();
        for (session_id, prefix) in [(session.id.as_str(), ""), ("fork", "fork_")] {
            let seen_seq = store
                .get_message(&format!("{prefix}{}", seen.id))
                .unwrap()
                .seq;
            let deltas = store.list_unseen_deltas(session_id, seen_seq, 1).unwrap();
            assert_eq!(deltas.len(), 2);
            assert_eq!(deltas[0].metadata["answer"]["file"], "main.rs");
            assert_eq!(deltas[1].id, format!("{prefix}{}", later.id));
            assert!(
                store
                    .list_unseen_deltas(session_id, deltas[1].seq, 1)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn project_memory_replaces_facts_with_revision_checks() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("demo", "/tmp/evolving-memory", false)
            .unwrap();
        let first = store
            .record_fact(&project.id, "architecture", "The cache is blue", "codex")
            .unwrap();
        let repeated = store
            .record_fact(&project.id, "architecture", " The cache is blue ", "claude")
            .unwrap();
        assert_eq!(first.id, repeated.id);
        let changed = store
            .revise_fact(
                &project.id,
                &first.id,
                None,
                "The cache is green",
                Some("codex"),
                first.updated_at,
            )
            .unwrap();
        assert_eq!(changed.id, first.id);
        assert!(changed.updated_at > first.updated_at);
        assert!(
            store
                .recall_facts(&project.id, Some("blue"), 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.recall_facts(&project.id, Some("green"), 10).unwrap()[0].id,
            first.id
        );
        assert!(
            store
                .revise_fact(
                    &project.id,
                    &first.id,
                    None,
                    "Stale revision",
                    Some("claude"),
                    first.updated_at
                )
                .is_err()
        );
        let pinned = store
            .record_fact(&project.id, "convention", "Keep the cache local", "user")
            .unwrap();
        assert!(
            store
                .revise_fact(
                    &project.id,
                    &pinned.id,
                    None,
                    "Use a remote cache",
                    Some("user"),
                    pinned.updated_at
                )
                .is_err()
        );
        assert!(store.delete_fact("unrelated-project", &pinned.id).is_err());
    }

    #[test]
    fn store_crud_deltas_trajectories_and_fts5_memory() {
        let store = Store::open_in_memory().unwrap();
        let proj = store.upsert_project("demo", "/tmp/demo", true).unwrap();

        let sess = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: Some(proj.id.clone()),
                title: "Auth work".into(),
                base_branch: Some("main".into()),
                base_commit_sha: Some("abc123".into()),
                integration_branch: Some("mh/s-1".into()),
                integration_wt_path: Some(
                    "/tmp/demo/.meta-harness/worktrees/s-1/_integration".into(),
                ),
                isolation_mode: IsolationMode::WorktreePerMember,
                orchestrator_member: Some("claude".into()),
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();

        store
            .upsert_member(UpsertMemberParams {
                session_id: sess.id.clone(),
                handle: "codex".into(),
                adapter_id: "codex".into(),
                display_name: "Codex".into(),
                role: MemberRole::Executor,
                persona_prompt: String::new(),
                worktree_branch: Some("mh/s-1/codex".into()),
                worktree_path: Some("/tmp/demo/.meta-harness/worktrees/s-1/_exec_codex".into()),
            })
            .unwrap();

        for thread in ["thread-a", "thread-b", "thread-b"] {
            store
                .update_member_runtime(&sess.id, "codex", Some(thread), None, None)
                .unwrap();
        }
        store.clear_session_acp_ids(&sess.id).unwrap();
        assert_eq!(
            store.get_member(&sess.id, "codex").unwrap().acp_session_id,
            None
        );
        assert_eq!(
            store.list_harness_conversations(&sess.id).unwrap(),
            vec![
                ("codex".into(), "thread-a".into()),
                ("codex".into(), "thread-b".into()),
            ]
        );

        let m1 = store
            .append_message(NewMessageParams {
                id: None,
                session_id: sess.id.clone(),
                chain_id: "c1".into(),
                parent_msg_id: None,
                sender_kind: SenderKind::User,
                sender_id: "user".into(),
                recipients: vec!["codex".into()],
                kind: MessageKind::Text,
                content: "Implement JWT".into(),
                turn_id: None,
                metadata: json!({}),
            })
            .unwrap();

        let m2 = store
            .append_message(NewMessageParams {
                id: None,
                session_id: sess.id.clone(),
                chain_id: "c1".into(),
                parent_msg_id: None,
                sender_kind: SenderKind::Member,
                sender_id: "codex".into(),
                recipients: vec![],
                kind: MessageKind::Text,
                content: "Done".into(),
                turn_id: Some("t1".into()),
                metadata: json!({"streaming": true}),
            })
            .unwrap();

        assert_eq!(
            store.append_message_delta(&m2.id, " now", false).unwrap(),
            1
        );
        assert_eq!(
            store
                .append_message_delta(&m2.id, "Final answer", true)
                .unwrap(),
            2
        );
        let partial = store.get_message(&m2.id).unwrap();
        assert_eq!(partial.content, "Final answer");
        assert_eq!(partial.metadata["stream_revision"], 2);
        store
            .update_message(&m2.id, "Final answer", Some(json!({"streaming": false})))
            .unwrap();
        assert!(store.append_message_delta(&m2.id, "late", false).is_err());

        let deltas = store.list_unseen_deltas(&sess.id, m1.seq, 50).unwrap();
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].id, m2.id);

        let traj = store
            .start_trajectory(StartTrajectoryParams {
                turn_id: Some("t1".into()),
                session_id: sess.id.clone(),
                member_handle: "codex".into(),
                adapter_id: "codex".into(),
                model: Some("gpt-5.4".into()),
                effort: Some("high".into()),
                worktree_branch: Some("mh/s-1/codex".into()),
            })
            .unwrap();
        store
            .append_trajectory_events(
                &traj.turn_id,
                &[(
                    TrajectoryEventKind::Diff,
                    json!({ "path": "src/auth/jwt.rs", "diff": "+fn verify() {}" }),
                )],
            )
            .unwrap();
        store
            .finish_trajectory(
                &traj.turn_id,
                TurnStatus::Completed,
                "Implemented JWT verifier",
                &["src/auth/jwt.rs".into()],
                &mh_core::DiffStat {
                    files_changed: 1,
                    insertions: 10,
                    deletions: 0,
                },
                Some("def456"),
            )
            .unwrap();

        let read_diffs = store
            .read_trajectory_paginated(&traj.turn_id, TrajectoryDetailLevel::Diffs, 0, 16384)
            .unwrap();
        assert_eq!(read_diffs.events.len(), 1);
        let first_diff = read_diffs.events[0].id;
        store
            .append_trajectory_events(
                &traj.turn_id,
                &[
                    (
                        TrajectoryEventKind::Thought,
                        json!({"text": "z".repeat(2048)}),
                    ),
                    (TrajectoryEventKind::Diff, json!({"diff": "x".repeat(2048)})),
                ],
            )
            .unwrap();
        let first = store
            .read_trajectory_paginated(&traj.turn_id, TrajectoryDetailLevel::Diffs, 0, 1024)
            .unwrap();
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.events[0].id, first_diff);
        assert!(first.has_more);
        let second = store
            .read_trajectory_paginated(&traj.turn_id, TrajectoryDetailLevel::Diffs, 1, 1024)
            .unwrap();
        assert_eq!(second.events.len(), 1);
        assert_eq!(second.events[0].payload["diff"], "x".repeat(2048));
        assert!(!second.has_more);

        store
            .record_curated_job(RecordEpisodicJobParams {
                project_id: proj.id.clone(),
                session_id: Some(sess.id.clone()),
                turn_id: Some(traj.turn_id),
                member_handle: "codex".into(),
                adapter_id: "codex".into(),
                model: Some("gpt-5.4".into()),
                effort: Some("high".into()),
                task_brief: "Implement JWT middleware".into(),
                curated_summary: "Codex added JWT token verifier in src/auth/jwt.rs".into(),
                touched_modules: vec!["src/auth/jwt.rs".into()],
                outcome: "completed".into(),
                curated_by: "claude".into(),
                pinned: false,
            })
            .unwrap();

        // Symbols like '@' and '/' must not crash FTS5
        let found = store
            .recall_jobs(&proj.id, Some("@codex src/auth/jwt.rs"), 5)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].member_handle, "codex");

        // Standalone quick sessions + archive/unarchive lifecycle
        let standalone = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Quick Chat".into(),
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
        assert!(standalone.project_id.is_none());
        assert_eq!(store.list_sessions(None, false).unwrap().len(), 1);

        store
            .patch_session(
                &standalone.id,
                PatchSessionParams {
                    archived_at: Some(Some(12345)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(store.list_sessions(None, false).unwrap().len(), 0);
        assert_eq!(store.list_sessions(None, true).unwrap().len(), 1);
        assert_eq!(store.delete_archived_sessions().unwrap().len(), 1);
        assert_eq!(store.list_sessions(None, true).unwrap().len(), 0);

        // Skill state persistence
        store
            .upsert_skill_state(&SkillStateRow {
                state_key: "meta-harness-docs".into(),
                source: mh_core::SkillSource::Builtin,
                origin: Some("embedded".into()),
                enabled: true,
                builtin_hash: Some("abc123".into()),
                updated_at: 1000,
            })
            .unwrap();
        let st = store.get_skill_state("meta-harness-docs").unwrap().unwrap();
        assert!(st.enabled);
        assert_eq!(st.builtin_hash.as_deref(), Some("abc123"));
        store
            .set_skill_enabled(
                "meta-harness-docs",
                mh_core::SkillSource::Builtin,
                None,
                false,
            )
            .unwrap();
        let st2 = store.get_skill_state("meta-harness-docs").unwrap().unwrap();
        assert!(!st2.enabled);
        assert_eq!(st2.builtin_hash.as_deref(), Some("abc123"));
    }
}
