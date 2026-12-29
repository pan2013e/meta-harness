mod chat_push;
mod chat_turns;
mod job_push;
mod turn_recovery;
pub use chat_push::ChatPushNotice;
pub use job_push::JobPushDevice;
mod backups;
pub mod conversation_cleanup;
mod inbox;
pub use inbox::InboxMark;
mod devices;
pub mod error;
mod handoffs;
mod hub_login;
pub use hub_login::HubLoginPolicy;
pub mod memory;
pub mod messages;
pub mod migrations;
pub mod native_import;
mod passkeys;
pub mod projects;
mod prompt_state;
mod reports;
pub use reports::ReportTarget;
mod requests;
pub use handoffs::{Handoff, PendingHandoff, TurnAudience, TurnSource};
pub use prompt_state::MemberPromptState;
pub use requests::{Request, RequestBudget, StoppedRequests};
mod scheduled_jobs;
pub mod session_versions;
pub mod sessions;
pub mod settings;
mod sketchboard_plans;
pub mod skills;
mod suggested_facts;
pub mod trajectories;
pub mod whiteboards;

use std::sync::{Arc, Mutex, MutexGuard};
use std::{collections::HashMap, path::Path};

use rusqlite::Connection;

pub use backups::BackupInventory;
pub use devices::DeviceLogin;
pub use error::StoreError;
pub use memory::{AdapterQuotaPref, RecordEpisodicJobParams};
pub use messages::{NewMessageParams, PendingDispatchPayload};
pub use sessions::{CreateSessionParams, PatchSessionParams, UpsertMemberParams};
pub use skills::SkillStateRow;
pub use trajectories::{
    PaginatedTrajectoryRead, StartTrajectoryParams, TrajectoryCursor, TrajectoryEventPage,
};
pub use whiteboards::{
    CreateWhiteboardParams, UpdateWhiteboardMetaParams, export_whiteboard_markdown,
};

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    database_path: Option<Arc<Path>>,
    // Always access with the connection lock held, in SQLite event order.
    active_trajectory_activity: Arc<Mutex<HashMap<String, trajectories::LiveActivity>>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StartupReconciliation {
    pub failed_turns: usize,
    pub interrupted_messages: usize,
    pub failed_dispatches: usize,
}

impl Store {
    pub fn database_path(&self) -> Option<&Path> {
        self.database_path.as_deref()
    }

    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let mut dirs = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut dirs, 0o700);
            dirs.recursive(true).create(parent)?;
        }
        // A configured directory may itself be a symlink (e.g. /var on macOS).
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let path = mh_core::normalize_path(parent)?.join(
            path.file_name()
                .ok_or_else(|| std::io::Error::other("Missing database name"))?,
        );
        let _startup_lock = backups::lock_startup(&path)?;
        #[cfg(unix)]
        private_database_files(&path)?;
        let conn = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let current = migrations::schema_version(&conn)?;
        let latest = migrations::LATEST_SCHEMA_VERSION;
        let migrating = current > 0 && current < latest;
        let backups = backups::Backups::for_database(&path)?;
        let current_backup = if migrating {
            let published = backups.save(&conn, current, latest).map_err(|error| {
                StoreError::Conflict(format!("Could not save the SQLite backup before migration from schema {current} to {latest}. {error}"))
            })?;
            if migrations::schema_version(&conn)? != current {
                return Err(StoreError::Conflict(
                    "SQLite schema changed during backup. Retry opening the database.".into(),
                ));
            }
            Some(published)
        } else {
            None
        };
        migrations::apply_migrations(&conn)?;
        if let Some(published) = &current_backup {
            backups.rotate(published)?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            database_path: Some(path.into()),
            active_trajectory_activity: Arc::default(),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        migrations::apply_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            database_path: None,
            active_trajectory_activity: Arc::default(),
        })
    }

    pub fn schema_version(&self) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        migrations::schema_version(&conn)
    }

    pub fn backup_inventory(&self) -> Result<BackupInventory, StoreError> {
        match self.database_path.as_deref() {
            Some(path) => backups::Backups::for_database(path)?.inventory(),
            None => Ok(BackupInventory::default()),
        }
    }

    pub(crate) fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn
            .lock()
            .map_err(|e| StoreError::Conflict(format!("database mutex poisoned: {e}")))
    }

    pub fn reconcile_startup_state(&self) -> Result<StartupReconciliation, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let failed_turns = trajectories::fail_running_trajectories(&tx)?;
        let (interrupted_messages, failed_dispatches) =
            messages::reconcile_interrupted_messages(&tx)?;
        tx.execute("UPDATE request_reports SET state='direct' WHERE state='running' AND report_turn_id IS NULL", [])?;
        reports::settle(&tx, None)?;
        tx.commit()?;
        self.trajectory_activity().clear();
        Ok(StartupReconciliation {
            failed_turns,
            interrupted_messages,
            failed_dispatches,
        })
    }
}

#[cfg(unix)]
fn private_database_files(path: &Path) -> std::io::Result<()> {
    use std::{
        fs, io,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Ok(m) if !m.is_file() => {
                return Err(io::Error::other("Expected a regular SQLite file"));
            }
            Ok(m) if m.permissions().mode() & 0o077 == 0 => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !suffix.is_empty() => continue,
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(suffix.is_empty())
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(name)
        {
            Err(e) if !suffix.is_empty() && e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("Expected a regular SQLite file"));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

pub(crate) fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn from_json_column<T: serde::de::DeserializeOwned>(
    source: &str,
    index: usize,
) -> rusqlite::Result<T> {
    serde_json::from_str(source).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn read_access_scope(
    row: &rusqlite::Row<'_>,
    first: usize,
) -> rusqlite::Result<mh_core::AccessScopeSpec> {
    Ok(mh_core::AccessScopeSpec {
        read_only: row.get::<_, i32>(first)? != 0,
        writable_paths: from_json_column(row.get_ref(first + 1)?.as_str()?, first + 1)?,
        read_only_paths: from_json_column(row.get_ref(first + 2)?.as_str()?, first + 2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_reconciles_streams_and_preserves_unclaimed_dispatches() {
        use mh_core::{IsolationMode, MessageKind, PermissionPolicy, SenderKind, TurnStatus};
        use serde_json::json;

        let store = Store::open_in_memory().unwrap();
        let session = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Recovery".into(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: IsolationMode::SharedCwd,
                orchestrator_member: Some("codex".into()),
                confirm_before_dispatch: true,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let trajectory = store
            .start_trajectory(StartTrajectoryParams {
                request_id: store
                    .open_request(&session.id, "original", crate::RequestBudget::new(6))
                    .unwrap()
                    .id,
                source: Default::default(),
                turn_id: None,
                session_id: session.id.clone(),
                member_handle: "codex".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap();
        let append = |kind, metadata| {
            store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: session.id.clone(),
                    chain_id: "original".into(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::Orchestrator,
                    sender_id: "codex".into(),
                    recipients: vec![],
                    kind,
                    content: "Partial results".into(),
                    turn_id: Some(trajectory.turn_id.clone()),
                    metadata,
                })
                .unwrap()
        };
        let stream = append(
            MessageKind::Text,
            json!({"streaming":true, "resume_brief":"Recover me"}),
        );
        let broken = append(MessageKind::Text, json!({}));
        store
            .conn()
            .unwrap()
            .execute(
                "UPDATE messages SET metadata_json = 'invalid JSON' WHERE id = ?1",
                [&broken.id],
            )
            .unwrap();
        let pending = append(MessageKind::DispatchCard, json!({"status":"pending"}));
        let paused = append(MessageKind::DispatchCard, json!({"status":"paused"}));
        let forked = append(
            MessageKind::DispatchCard,
            json!({
                "dispatch_id":"forked", "status":"awaiting_confirmation", "forked_history":true,
                "dispatches":[{"target":"claude","task_brief":"Verify","mode":"parallel"}],
            }),
        );
        let awaiting = append(
            MessageKind::DispatchCard,
            json!({
                "dispatch_id":"awaiting", "status":"awaiting_confirmation",
                "dispatches":[{"target":"claude","task_brief":"Verify","mode":"parallel"}],
            }),
        );

        let queued_update = append(
            MessageKind::AgentAction,
            json!({"proposal": {"decision": "waiting", "session_id": session.id,
                "work": {"kind": "update_from_base", "expected_base_head": "sample-head"}}}),
        );
        assert!(store.has_waiting_base_update(&session.id).unwrap());

        assert_eq!(
            store.reconcile_startup_state().unwrap(),
            StartupReconciliation {
                failed_turns: 1,
                interrupted_messages: 1,
                failed_dispatches: 2,
            }
        );
        assert!(!store.has_waiting_base_update(&session.id).unwrap());
        let reopened = store.get_message(&queued_update.id).unwrap();
        assert_eq!(reopened.metadata["proposal"]["decision"], "pending");
        assert_eq!(
            reopened.metadata["proposal"]["decision_label"],
            "Meta-Harness restarted before the update ran. Approve again."
        );
        assert_eq!(
            store.reconcile_startup_state().unwrap(),
            StartupReconciliation::default()
        );
        let trajectory = store.get_trajectory(&trajectory.turn_id).unwrap();
        assert_eq!(trajectory.status, TurnStatus::Failed);
        assert_eq!(trajectory.summary, "Interrupted by server restart.");
        assert!(trajectory.finished_at.is_some());
        let recovered = store.get_message(&stream.id).unwrap();
        assert_eq!(recovered.content, "Partial results");
        assert_eq!(recovered.metadata["streaming"], false);
        assert_eq!(recovered.metadata["interrupted"], true);
        assert_eq!(recovered.metadata["error_stage"], "restart");
        assert_eq!(recovered.metadata["resume_brief"], "Recover me");
        assert_eq!(
            store.get_message(&pending.id).unwrap().metadata["status"],
            "failed"
        );
        assert_eq!(
            store.get_message(&paused.id).unwrap().metadata["status"],
            "failed"
        );
        assert!(
            store
                .take_awaiting_dispatch(&session.id, "forked", "pending")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store.get_message(&awaiting.id).unwrap().metadata["status"],
            "awaiting_confirmation"
        );
        let (claimed, payload) = store
            .take_awaiting_dispatch(&session.id, "awaiting", "pending")
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, awaiting.id);
        assert_eq!(claimed.metadata["status"], "pending");
        assert_eq!(payload.dispatches[0].target, "claude");
        assert!(
            store
                .take_awaiting_dispatch(&session.id, "awaiting", "cancelled")
                .unwrap()
                .is_none()
        );
        let stopped = store.stop_requests(&session.id, &[]).unwrap();
        assert!(stopped.cards.is_empty());
        assert!(stopped.request_ids.is_empty());
        assert_eq!(
            store.get_message(&forked.id).unwrap().metadata["status"],
            "awaiting_confirmation",
        );
    }
    use mh_core::{
        IsolationMode, MemberRole, MessageKind, PermissionPolicy, SenderKind,
        TrajectoryDetailLevel, TrajectoryEventKind, TurnStatus,
    };
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn unix_database_is_private_under_an_operator_selected_directory() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let physical = tmp.path().join("private");
        std::fs::create_dir(&physical).unwrap();
        let alias = tmp.path().join("configured");
        symlink(&physical, &alias).unwrap();
        let path = alias.join("state.sqlite");
        drop(Store::open(&path).unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _db = Store::open(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
    }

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
        let early_stream = add(MessageKind::Text, "Streaming.", json!({"streaming": true}));
        let seen = add(MessageKind::Text, "I will check.", json!({}));
        store
            .complete_stream_message(
                &early_stream.id,
                "Complete stream.",
                &json!({"streaming": false}),
            )
            .unwrap();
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
            let deltas = store.list_unseen_deltas(session_id, seen_seq, 2).unwrap();
            assert_eq!(deltas.len(), 3);
            assert_eq!(deltas[0].metadata["answer"]["file"], "main.rs");
            assert!(deltas[0].metadata["resolved_after_seq"].as_i64().unwrap() > seen_seq);
            assert_eq!(deltas[1].id, format!("{prefix}{}", early_stream.id));
            assert_eq!(deltas[2].id, format!("{prefix}{}", later.id));
            assert!(
                store
                    .list_unseen_deltas(session_id, deltas[2].seq, 1)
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
                access: Default::default(),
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
                request_id: store
                    .open_request(&sess.id, "c1", crate::RequestBudget::new(6))
                    .unwrap()
                    .id,
                source: Default::default(),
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
                    (
                        TrajectoryEventKind::Diff,
                        json!({"diff": "界".repeat(16_384)}),
                    ),
                    (
                        TrajectoryEventKind::Diff,
                        json!({"diff": "Small following event"}),
                    ),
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
        let oversized = &second.events[0];
        assert!(oversized.payload["omitted"].is_string());
        assert!(oversized.payload["original_event_bytes"].as_u64().unwrap() > 48 * 1024);
        assert!(serde_json::to_vec(oversized).unwrap().len() < 1024);
        assert!(second.has_more);
        let stored = store
            .get_trajectory_event(&traj.turn_id, oversized.id)
            .unwrap();
        assert_eq!(stored.payload["diff"], "界".repeat(16_384));
        let third = store
            .read_trajectory_paginated(&traj.turn_id, TrajectoryDetailLevel::Diffs, 2, 1024)
            .unwrap();
        assert_eq!(third.events.len(), 1);
        assert_eq!(third.events[0].payload["diff"], "Small following event");
        assert!(!third.has_more);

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
        let original = &found[0];
        store
            .edit_job_summary(
                &original.id,
                &original.curated_summary,
                "Custom signature verification",
            )
            .unwrap();
        let edited = store
            .recall_jobs(&proj.id, Some("signature verification"), 5)
            .unwrap();
        assert_eq!(edited[0].curated_summary, "Custom signature verification");
        assert_eq!(
            edited[0].recall_reason.as_deref(),
            Some("Matched search terms")
        );
        assert!(matches!(
            store.edit_job_summary(&original.id, &original.curated_summary, "Stale edit"),
            Err(StoreError::Conflict(_))
        ));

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

        // The unlimited hop sentinel survives SQLite storage.
        let unlimited = store
            .patch_session(
                &standalone.id,
                PatchSessionParams {
                    max_hops: Some(mh_core::UNLIMITED_HOPS),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(unlimited.max_hops, mh_core::UNLIMITED_HOPS);
        assert_eq!(
            store.get_session(&standalone.id).unwrap().max_hops,
            mh_core::UNLIMITED_HOPS
        );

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

    #[test]
    fn store_audit_hardening_invariants() {
        let store = Store::open_in_memory().unwrap();
        let archived = store
            .create_session_with_members(
                CreateSessionParams {
                    id: None,
                    project_id: None,
                    title: "Archived".into(),
                    base_branch: None,
                    base_commit_sha: None,
                    integration_branch: None,
                    integration_wt_path: None,
                    isolation_mode: IsolationMode::SharedCwd,
                    orchestrator_member: None,
                    confirm_before_dispatch: false,
                    max_hops: 6,
                    permission_policy: PermissionPolicy::RequireApproval,
                },
                vec![sessions::CreateSessionMember {
                    handle: "codex".into(),
                    adapter_id: "codex".into(),
                    display_name: "Codex".into(),
                    role: MemberRole::Executor,
                    persona_prompt: String::new(),
                    active_model: None,
                    active_effort: None,
                    access: Default::default(),
                }],
            )
            .unwrap()
            .0;

        // 1. Partial member model/effort updates & NotFound semantics
        let updated = store
            .update_member_model_effort(&archived.id, "codex", Some(Some(" gpt-5 ")), None)
            .unwrap();
        assert_eq!(updated.active_model.as_deref(), Some("gpt-5"));
        assert_eq!(updated.active_effort, None);
        let updated = store
            .update_member_model_effort(&archived.id, "codex", None, Some(Some("high")))
            .unwrap();
        assert_eq!(updated.active_model.as_deref(), Some("gpt-5"));
        assert_eq!(updated.active_effort.as_deref(), Some("high"));
        let cleared = store
            .update_member_model_effort(&archived.id, "codex", Some(Some("  ")), None)
            .unwrap();
        assert_eq!(cleared.active_model, None);
        assert_eq!(cleared.active_effort.as_deref(), Some("high"));
        assert!(matches!(
            store.update_member_model_effort(&archived.id, "missing", None, None),
            Err(StoreError::NotFound(_))
        ));

        // 2. Missing trajectory event returns StoreError::NotFound
        let traj = store
            .start_trajectory(StartTrajectoryParams {
                request_id: store
                    .open_request(&archived.id, "archived", crate::RequestBudget::new(6))
                    .unwrap()
                    .id,
                source: Default::default(),
                turn_id: None,
                session_id: archived.id.clone(),
                member_handle: "codex".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap();
        assert!(matches!(
            store.get_trajectory_event(&traj.turn_id, 999_999),
            Err(StoreError::NotFound(_))
        ));

        // 3. Legacy malformed metadata_json does not break json_extract queries
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO messages (id, session_id, chain_id, sender_kind, sender_id, recipients_json, kind, content, metadata_json, created_at)
                 VALUES ('msg_bad_json', ?1, 'c1', 'member', 'codex', '[]', 'text', 'hi', '{bad json', 1)",
                rusqlite::params![archived.id],
            )
            .unwrap();
        assert!(
            store
                .resume_notice(&archived.id, &traj.turn_id)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.append_message_delta("msg_bad_json", "delta", false),
            Err(StoreError::NotFound(_))
        ));
        assert!(
            store
                .list_unseen_deltas(&archived.id, 10, 10)
                .unwrap()
                .is_empty()
        );

        // 4. delete_archived_sessions deletes atomically and prunes trajectory_activity
        assert!(!store.trajectory_activity().is_empty());
        store
            .patch_session(
                &archived.id,
                PatchSessionParams {
                    archived_at: Some(Some(1000)),
                    ..Default::default()
                },
            )
            .unwrap();
        let deleted = store.delete_archived_sessions().unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, archived.id);
        assert!(store.trajectory_activity().is_empty());
    }
}
