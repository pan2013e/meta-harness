use rusqlite::Connection;

use crate::StoreError;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS projects (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    root_path       TEXT NOT NULL UNIQUE,
    is_git_repo     INTEGER NOT NULL DEFAULT 1,
    created_at      INTEGER NOT NULL,
    last_opened_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id                      TEXT PRIMARY KEY,
    project_id              TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title                   TEXT NOT NULL,
    base_branch             TEXT,
    base_commit_sha         TEXT,
    integration_branch      TEXT,
    integration_wt_path     TEXT,
    isolation_mode          TEXT NOT NULL DEFAULT 'worktree_per_member',
    orchestrator_member     TEXT,
    confirm_before_dispatch INTEGER NOT NULL DEFAULT 0,
    max_hops                INTEGER NOT NULL DEFAULT 6,
    permission_policy       TEXT NOT NULL DEFAULT 'worktree_smart',
    working_summary         TEXT NOT NULL DEFAULT '',
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS session_members (
    session_id          TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    handle              TEXT NOT NULL,
    adapter_id          TEXT NOT NULL,
    display_name        TEXT NOT NULL,
    role                TEXT NOT NULL DEFAULT 'executor',
    persona_prompt      TEXT NOT NULL DEFAULT '',
    worktree_branch     TEXT,
    worktree_path       TEXT,
    acp_session_id      TEXT,
    active_model        TEXT,
    active_effort       TEXT,
    last_seen_msg_seq   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, handle)
);

CREATE TABLE IF NOT EXISTS session_permission_rules (
    id              TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    tool_kind       TEXT NOT NULL,
    pattern         TEXT NOT NULL,
    decision        TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    id              TEXT NOT NULL UNIQUE,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    chain_id        TEXT NOT NULL,
    parent_msg_id   TEXT,
    sender_kind     TEXT NOT NULL,
    sender_id       TEXT NOT NULL,
    recipients_json TEXT NOT NULL DEFAULT '[]',
    kind            TEXT NOT NULL,
    content         TEXT NOT NULL,
    turn_id         TEXT,
    metadata_json   TEXT NOT NULL DEFAULT '{}',
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_session_seq ON messages(session_id, seq);

CREATE TABLE IF NOT EXISTS turn_trajectories (
    turn_id         TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    member_handle   TEXT NOT NULL,
    adapter_id      TEXT NOT NULL,
    model           TEXT,
    effort          TEXT,
    worktree_branch TEXT,
    head_commit_sha TEXT,
    status          TEXT NOT NULL,
    summary         TEXT NOT NULL DEFAULT '',
    touched_files   TEXT NOT NULL DEFAULT '[]',
    diff_stat_json  TEXT NOT NULL DEFAULT '{}',
    started_at      INTEGER NOT NULL,
    finished_at     INTEGER
);
CREATE INDEX IF NOT EXISTS idx_traj_session_started ON turn_trajectories(session_id, started_at DESC);

CREATE TABLE IF NOT EXISTS trajectory_events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    turn_id         TEXT NOT NULL REFERENCES turn_trajectories(turn_id) ON DELETE CASCADE,
    event_kind      TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_traj_events_turn ON trajectory_events(turn_id, id);

CREATE TABLE IF NOT EXISTS episodic_jobs (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    session_id      TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    turn_id         TEXT,
    member_handle   TEXT NOT NULL,
    adapter_id      TEXT NOT NULL,
    model           TEXT,
    effort          TEXT,
    task_brief      TEXT NOT NULL,
    curated_summary TEXT NOT NULL,
    touched_modules TEXT NOT NULL DEFAULT '[]',
    outcome         TEXT NOT NULL,
    curated_by      TEXT NOT NULL DEFAULT 'orchestrator',
    pinned          INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_episodic_jobs_project ON episodic_jobs(project_id, pinned DESC, created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS episodic_jobs_fts USING fts5(
    job_id UNINDEXED,
    project_id UNINDEXED,
    member_handle,
    adapter_id,
    task_brief,
    curated_summary,
    touched_modules
);

CREATE TABLE IF NOT EXISTS project_facts (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    category        TEXT NOT NULL,
    summary         TEXT NOT NULL,
    author_id       TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_project_facts_proj ON project_facts(project_id, created_at DESC);

CREATE TABLE IF NOT EXISTS adapter_quota_prefs (
    adapter_id         TEXT PRIMARY KEY,
    plan_label         TEXT,
    exact_probe_opt_in INTEGER NOT NULL DEFAULT 0,
    manual_5h_pct      REAL,
    manual_weekly_pct  REAL,
    updated_at         INTEGER NOT NULL
);
"#;

const MIGRATION_V2: &str = r#"
CREATE TABLE IF NOT EXISTS adapter_model_prefs (
    adapter_id     TEXT PRIMARY KEY,
    default_model  TEXT,
    default_effort TEXT,
    updated_at     INTEGER NOT NULL
);
"#;

pub fn configure_connection(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

pub const LATEST_SCHEMA_VERSION: i64 = 64;

pub(crate) fn schema_version(conn: &Connection) -> Result<i64, StoreError> {
    let has_migrations: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_master
         WHERE type = 'table' AND name = 'schema_migrations' COLLATE NOCASE)",
        [],
        |row| row.get(0),
    )?;
    if !has_migrations {
        return Ok(0);
    }
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM main.schema_migrations",
        [],
        |row| row.get(0),
    )?)
}

pub fn apply_migrations(conn: &Connection) -> Result<(), StoreError> {
    apply_migrations_through(conn, LATEST_SCHEMA_VERSION)
}

pub(crate) fn apply_migrations_through(
    conn: &Connection,
    latest_version: i64,
) -> Result<(), StoreError> {
    configure_connection(conn)?;
    conn.execute_batch(MIGRATION_V1)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version) VALUES (1)",
        [],
    )?;
    conn.execute_batch(MIGRATION_V2)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version) VALUES (2)",
        [],
    )?;
    let current_ver = schema_version(conn)?;
    if current_ver < 3 {
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             BEGIN;
             CREATE TABLE sessions_v3 (
                 id                      TEXT PRIMARY KEY,
                 project_id              TEXT REFERENCES projects(id) ON DELETE CASCADE,
                 title                   TEXT NOT NULL,
                 base_branch             TEXT,
                 base_commit_sha         TEXT,
                 integration_branch      TEXT,
                 integration_wt_path     TEXT,
                 isolation_mode          TEXT NOT NULL DEFAULT 'worktree_per_member',
                 orchestrator_member     TEXT,
                 confirm_before_dispatch INTEGER NOT NULL DEFAULT 0,
                 max_hops                INTEGER NOT NULL DEFAULT 6,
                 permission_policy       TEXT NOT NULL DEFAULT 'worktree_smart',
                 working_summary         TEXT NOT NULL DEFAULT '',
                 archived_at             INTEGER,
                 created_at              INTEGER NOT NULL,
                 updated_at              INTEGER NOT NULL
             );
             INSERT INTO sessions_v3 (
                 id, project_id, title, base_branch, base_commit_sha,
                 integration_branch, integration_wt_path, isolation_mode,
                 orchestrator_member, confirm_before_dispatch, max_hops,
                 permission_policy, working_summary, archived_at, created_at, updated_at
             )
             SELECT
                 id, project_id, title, base_branch, base_commit_sha,
                 integration_branch, integration_wt_path, isolation_mode,
                 orchestrator_member, confirm_before_dispatch, max_hops,
                 permission_policy, working_summary, NULL, created_at, updated_at
             FROM sessions;
             DROP TABLE sessions;
             ALTER TABLE sessions_v3 RENAME TO sessions;
             CREATE INDEX IF NOT EXISTS idx_sessions_project ON sessions(project_id, updated_at DESC);
             INSERT OR IGNORE INTO schema_migrations (version) VALUES (3);
             COMMIT;
             PRAGMA foreign_keys = ON;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS global_personas (
             handle         TEXT PRIMARY KEY COLLATE NOCASE,
             adapter_id     TEXT NOT NULL,
             display_name   TEXT NOT NULL,
             persona_prompt TEXT NOT NULL,
             active_model   TEXT,
             active_effort  TEXT
         );
         INSERT OR IGNORE INTO schema_migrations (version) VALUES (4);",
    )?;
    if current_ver < 5 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE session_harness_conversations (
                 session_id     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 adapter_id     TEXT NOT NULL,
                 acp_session_id TEXT NOT NULL,
                 PRIMARY KEY (session_id, adapter_id, acp_session_id)
             );
             INSERT OR IGNORE INTO session_harness_conversations
                 SELECT session_id, adapter_id, acp_session_id FROM session_members
                 WHERE acp_session_id IS NOT NULL;
             CREATE TRIGGER track_harness_conversation
             AFTER UPDATE OF acp_session_id ON session_members
             WHEN NEW.acp_session_id IS NOT NULL AND NEW.acp_session_id IS NOT OLD.acp_session_id
             BEGIN
                 INSERT OR IGNORE INTO session_harness_conversations
                     VALUES (NEW.session_id, NEW.adapter_id, NEW.acp_session_id);
             END;
             INSERT INTO schema_migrations (version) VALUES (5);
             COMMIT;",
        )?;
    }
    if current_ver < 6 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS skill_states (
                 state_key      TEXT PRIMARY KEY COLLATE NOCASE,
                 source         TEXT NOT NULL DEFAULT 'local',
                 origin         TEXT,
                 enabled        INTEGER NOT NULL DEFAULT 1,
                 builtin_hash   TEXT,
                 updated_at     INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO schema_migrations (version) VALUES (6);
             COMMIT;",
        )?;
    }
    if current_ver < 7 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE message_images (
                 message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                 image_index INTEGER NOT NULL,
                 mime_type TEXT NOT NULL,
                 bytes BLOB NOT NULL,
                 PRIMARY KEY (message_id, image_index)
             );
             CREATE INDEX idx_messages_session_chain ON messages(session_id, chain_id);
             INSERT INTO schema_migrations (version) VALUES (7);
             COMMIT;",
        )?;
    }
    if current_ver < 8 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE project_facts ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE project_facts ADD COLUMN superseded_at INTEGER;
             UPDATE project_facts SET updated_at = created_at;
             CREATE INDEX idx_project_facts_updated ON project_facts(project_id, updated_at DESC);
             CREATE TABLE notification_preferences (
                 singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                 approval_requests INTEGER NOT NULL,
                 turn_completions INTEGER NOT NULL
             );
             INSERT INTO schema_migrations (version) VALUES (8);
             COMMIT;",
        )?;
    }
    if current_ver < 9 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE sessions ADD COLUMN guidance_mode TEXT NOT NULL DEFAULT 'queue';
             ALTER TABLE sessions ADD COLUMN forked_from TEXT;
             DROP INDEX idx_sessions_project;
             CREATE INDEX idx_sessions_project ON sessions(project_id, pinned DESC, updated_at DESC);
             INSERT INTO schema_migrations (version) VALUES (9);
             COMMIT;",
        )?;
    }
    if current_ver < 10 {
        conn.execute_batch(
            "BEGIN;
             CREATE INDEX idx_messages_question_resolution ON messages(
                session_id, json_extract(metadata_json, '$.resolved_after_seq')
             ) WHERE kind = 'user_question';
             INSERT INTO schema_migrations (version) VALUES (10);
             COMMIT;",
        )?;
    }
    if current_ver < 11 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE removed_session_members (
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 handle TEXT NOT NULL,
                 PRIMARY KEY (session_id, handle)
             );
             CREATE TRIGGER clear_removed_member AFTER INSERT ON session_members
             BEGIN
                 DELETE FROM removed_session_members WHERE session_id = NEW.session_id AND handle = NEW.handle;
             END;
             INSERT INTO schema_migrations (version) VALUES (11);
             COMMIT;",
        )?;
    }
    if current_ver < 12 {
        conn.execute_batch(
            "BEGIN;
            CREATE TABLE passkeys (
                origin TEXT NOT NULL,
                credential_id BLOB NOT NULL,
                credential TEXT NOT NULL,
                PRIMARY KEY (origin, credential_id)
            );
            INSERT INTO schema_migrations (version) VALUES (12);
            COMMIT;",
        )?;
    }
    if current_ver < 13 {
        conn.execute_batch(
            "BEGIN;
            CREATE TABLE passkey_metadata (
                origin TEXT NOT NULL,
                credential_id BLOB NOT NULL,
                label TEXT,
                created_at INTEGER,
                last_used_at INTEGER,
                PRIMARY KEY (origin, credential_id),
                FOREIGN KEY (origin, credential_id) REFERENCES passkeys(origin, credential_id) ON DELETE CASCADE
            );
            INSERT INTO schema_migrations (version) VALUES (13);
            COMMIT;",
        )?;
    }
    if current_ver < 14 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE projects ADD COLUMN in_recents INTEGER NOT NULL DEFAULT 1;
             CREATE TABLE remembered_devices (
                 token_hash TEXT PRIMARY KEY,
                 pairing_scope TEXT NOT NULL,
                 device_id TEXT UNIQUE NOT NULL,
                 authority TEXT NOT NULL,
                 browser TEXT NOT NULL,
                 os TEXT NOT NULL,
                 location TEXT,
                 created_at INTEGER NOT NULL,
                 last_seen_at INTEGER NOT NULL,
                 expires_at INTEGER NOT NULL
             );
             INSERT INTO schema_migrations (version) VALUES (14);
             COMMIT;",
        )?;
    }
    if current_ver < 15 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE edited_harness_configs (
                adapter_id TEXT NOT NULL,
                path TEXT NOT NULL,
                PRIMARY KEY (adapter_id, path)
             );
             INSERT INTO schema_migrations (version) VALUES (15);
             COMMIT;",
        )?;
    }
    if current_ver < 16 {
        conn.execute_batch(
            "BEGIN;
             DELETE FROM episodic_jobs_fts
             WHERE NOT EXISTS (SELECT 1 FROM episodic_jobs WHERE id = episodic_jobs_fts.job_id);
             CREATE INDEX idx_messages_client_id ON messages(
                 session_id, CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.client_message_id') END
             ) WHERE (CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.client_message_id') END) IS NOT NULL;
             INSERT INTO schema_migrations (version) VALUES (16);
             COMMIT;",
        )?;
    }
    if current_ver < 17 && latest_version >= 17 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE projects ADD COLUMN check_command TEXT DEFAULT NULL;
             ALTER TABLE projects ADD COLUMN cow_seed_dirs_json TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE sessions ADD COLUMN check_command_override TEXT DEFAULT NULL;
             ALTER TABLE sessions ADD COLUMN last_check_status_json TEXT DEFAULT NULL;
             INSERT INTO schema_migrations (version) VALUES (17);
             COMMIT;",
        )?;
    }
    if current_ver < 18 && latest_version >= 18 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE global_personas ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE global_personas ADD COLUMN writable_paths_json TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE global_personas ADD COLUMN read_only_paths_json TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE session_members ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE session_members ADD COLUMN writable_paths_json TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE session_members ADD COLUMN read_only_paths_json TEXT NOT NULL DEFAULT '[]';
             INSERT INTO schema_migrations (version) VALUES (18);
             COMMIT;",
        )?;
    }
    if current_ver < 19 && latest_version >= 19 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE projects ADD COLUMN workspace_backend TEXT NOT NULL DEFAULT 'native';
             ALTER TABLE sessions ADD COLUMN workspace_backend_override TEXT DEFAULT NULL;
             INSERT INTO schema_migrations (version) VALUES (19);
             COMMIT;",
        )?;
    }
    if current_ver < 20 && latest_version >= 20 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE projects ADD COLUMN kind TEXT NOT NULL DEFAULT 'local' CHECK (kind IN ('local', 'ssh'));
             ALTER TABLE projects ADD COLUMN ssh_target TEXT;
             ALTER TABLE projects ADD COLUMN ssh_remote_path TEXT;
             CREATE UNIQUE INDEX projects_ssh_repository ON projects (ssh_target, ssh_remote_path) WHERE kind = 'ssh';
             INSERT INTO schema_migrations (version) VALUES (20);
             COMMIT;",
        )?;
    }
    if current_ver < 21 && latest_version >= 21 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN active_whiteboard_id TEXT DEFAULT NULL;
             CREATE TABLE whiteboards (
                 id              TEXT PRIMARY KEY,
                 project_id      TEXT REFERENCES projects(id) ON DELETE CASCADE,
                 session_id      TEXT REFERENCES sessions(id) ON DELETE CASCADE,
                 title           TEXT NOT NULL,
                 description     TEXT NOT NULL DEFAULT '',
                 is_default      INTEGER NOT NULL DEFAULT 0,
                 revision        INTEGER NOT NULL DEFAULT 1,
                 document_json   TEXT NOT NULL DEFAULT '{\"nodes\":[],\"edges\":[]}',
                 archived_at     INTEGER DEFAULT NULL,
                 created_by      TEXT NOT NULL DEFAULT 'user',
                 updated_by      TEXT NOT NULL DEFAULT 'user',
                 created_at      INTEGER NOT NULL,
                 updated_at      INTEGER NOT NULL,
                 CHECK ((project_id IS NOT NULL AND session_id IS NULL) OR (project_id IS NULL AND session_id IS NOT NULL))
             );
             CREATE INDEX idx_whiteboards_project ON whiteboards (project_id, archived_at, updated_at DESC);
             CREATE INDEX idx_whiteboards_session ON whiteboards (session_id, archived_at, updated_at DESC);
             CREATE TABLE whiteboard_revisions (
                 id                    INTEGER PRIMARY KEY AUTOINCREMENT,
                 board_id              TEXT NOT NULL REFERENCES whiteboards(id) ON DELETE CASCADE,
                 revision              INTEGER NOT NULL,
                 actor_kind            TEXT NOT NULL,
                 actor_id              TEXT NOT NULL,
                 summary               TEXT NOT NULL DEFAULT '',
                 changed_node_ids_json TEXT NOT NULL DEFAULT '[]',
                 snapshot_json         TEXT NOT NULL,
                 created_at            INTEGER NOT NULL,
                 UNIQUE(board_id, revision)
             );
             CREATE INDEX idx_whiteboard_revisions_board ON whiteboard_revisions (board_id, revision DESC);
             CREATE TABLE member_whiteboard_cursors (
                 session_id         TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 member_handle      TEXT NOT NULL,
                 board_id           TEXT NOT NULL REFERENCES whiteboards(id) ON DELETE CASCADE,
                 last_seen_revision INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (session_id, member_handle, board_id)
             );
             INSERT INTO schema_migrations (version) VALUES (21);
             COMMIT;",
        )?;
    }
    if current_ver < 22 && latest_version >= 22 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE messages ADD COLUMN context_seq INTEGER;
             CREATE INDEX idx_messages_context_seq ON messages(session_id, context_seq)
                 WHERE context_seq IS NOT NULL;
             INSERT INTO schema_migrations (version) VALUES (22);
             COMMIT;",
        )?;
    }
    if current_ver < 23 && latest_version >= 23 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN side_chat_parent_id TEXT REFERENCES sessions(id) ON DELETE CASCADE;
             ALTER TABLE sessions ADD COLUMN side_chat_anchor_seq INTEGER;
             CREATE INDEX idx_sessions_side_chat_parent ON sessions(side_chat_parent_id);
             INSERT INTO schema_migrations (version) VALUES (23);
             COMMIT;",
        )?;
    }
    if current_ver < 24 && latest_version >= 24 {
        conn.execute_batch(
            "BEGIN;
             CREATE VIRTUAL TABLE messages_fts USING fts5(
                 content, content='messages', content_rowid='rowid', tokenize='unicode61'
             );
             INSERT INTO messages_fts(rowid, content)
                 SELECT rowid, content FROM messages WHERE kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question');
             CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages
             WHEN new.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
             BEGIN
                 INSERT INTO messages_fts(rowid, content) VALUES (new.rowid, new.content);
             END;
             CREATE TRIGGER messages_fts_update AFTER UPDATE OF content, kind ON messages
             BEGIN
                 INSERT INTO messages_fts(messages_fts, rowid, content)
                     SELECT 'delete', old.rowid, old.content WHERE old.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question');
                 INSERT INTO messages_fts(rowid, content)
                     SELECT new.rowid, new.content WHERE new.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question');
             END;
             CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages
             WHEN old.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
             BEGIN
                 INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
             END;
             INSERT INTO schema_migrations (version) VALUES (24);
             COMMIT;",
        )?;
    }
    if current_ver < 25 && latest_version >= 25 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE message_attachments (
                id TEXT PRIMARY KEY,
                message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                filename TEXT NOT NULL, mime_type TEXT NOT NULL, size_bytes INTEGER NOT NULL,
                sha256 TEXT NOT NULL, is_text INTEGER NOT NULL, text_excerpt TEXT,
                content BLOB NOT NULL, created_at INTEGER NOT NULL
             );
             CREATE INDEX idx_message_attachments_message ON message_attachments(message_id);
             CREATE INDEX idx_message_attachments_session ON message_attachments(session_id);
             INSERT INTO schema_migrations (version) VALUES (25);
             COMMIT;",
        )?;
    }
    if current_ver < 26 && latest_version >= 26 {
        conn.execute_batch(
            "BEGIN;
             DROP TRIGGER messages_fts_insert;
             DROP TRIGGER messages_fts_update;
             DROP TRIGGER messages_fts_delete;
             INSERT INTO messages_fts(messages_fts) VALUES ('delete-all');
             INSERT INTO messages_fts(rowid, content)
                 SELECT rowid, content FROM messages
                 WHERE kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
                 AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.streaming') IS NOT 1 ELSE 1 END;
             CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages
             WHEN new.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
                 AND CASE WHEN json_valid(new.metadata_json) THEN json_extract(new.metadata_json, '$.streaming') IS NOT 1 ELSE 1 END
             BEGIN
                 INSERT INTO messages_fts(rowid, content) VALUES (new.rowid, new.content);
             END;
             CREATE TRIGGER messages_fts_update AFTER UPDATE OF content, kind, metadata_json ON messages
             WHEN old.content IS NOT new.content OR old.kind IS NOT new.kind
                 OR (CASE WHEN json_valid(old.metadata_json) THEN json_extract(old.metadata_json, '$.streaming') IS 1 ELSE 0 END)
                    IS NOT (CASE WHEN json_valid(new.metadata_json) THEN json_extract(new.metadata_json, '$.streaming') IS 1 ELSE 0 END)
             BEGIN
                 INSERT INTO messages_fts(messages_fts, rowid, content)
                     SELECT 'delete', old.rowid, old.content WHERE old.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
                         AND CASE WHEN json_valid(old.metadata_json) THEN json_extract(old.metadata_json, '$.streaming') IS NOT 1 ELSE 1 END;
                 INSERT INTO messages_fts(rowid, content)
                     SELECT new.rowid, new.content WHERE new.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
                         AND CASE WHEN json_valid(new.metadata_json) THEN json_extract(new.metadata_json, '$.streaming') IS NOT 1 ELSE 1 END;
             END;
             CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages
             WHEN old.kind IN ('text', 'consult_thread', 'dispatch_card', 'user_question')
                 AND CASE WHEN json_valid(old.metadata_json) THEN json_extract(old.metadata_json, '$.streaming') IS NOT 1 ELSE 1 END
             BEGIN
                 INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
             END;
             INSERT INTO schema_migrations (version) VALUES (26);
             COMMIT;",
        )?;
    }
    if current_ver < 27 && latest_version >= 27 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE native_session_imports (
                 session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                 adapter_id TEXT NOT NULL,
                 source_reference TEXT NOT NULL
             );
             CREATE INDEX idx_native_import_source
                 ON native_session_imports(adapter_id, source_reference);
             INSERT INTO schema_migrations (version) VALUES (27);
             COMMIT;",
        )?;
    }
    if current_ver < 28 && latest_version >= 28 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE session_monitors (
                 session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                 enabled INTEGER NOT NULL,
                 config TEXT NOT NULL
             );
             CREATE TABLE status_page_revisions (
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 revision INTEGER NOT NULL CHECK (revision > 0),
                 bytes INTEGER NOT NULL,
                 manifest TEXT NOT NULL,
                 PRIMARY KEY(session_id, revision)
             );
             CREATE TABLE status_page_alert_keys (
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 dedupe_key TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 PRIMARY KEY(session_id, dedupe_key)
             );
             INSERT INTO schema_migrations (version) VALUES (28);
             COMMIT;",
        )?;
    }
    if current_ver < 29 && latest_version >= 29 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE sketchboard_plan_runs (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                board_id TEXT NOT NULL REFERENCES whiteboards(id) ON DELETE CASCADE,
                active INTEGER NOT NULL,
                state_json TEXT NOT NULL
             );
             CREATE UNIQUE INDEX idx_active_sketchboard_plan_session ON sketchboard_plan_runs(session_id) WHERE active = 1;
             CREATE INDEX idx_sketchboard_plan_board ON sketchboard_plan_runs(board_id);
             INSERT INTO schema_migrations (version) VALUES (29);
             COMMIT;",
        )?;
    }
    if current_ver < 30 && latest_version >= 30 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE scheduled_jobs (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                 enabled INTEGER NOT NULL,
                 next_at INTEGER NOT NULL,
                 settings_json TEXT NOT NULL
             );
             CREATE INDEX idx_jobs_due ON scheduled_jobs(enabled, next_at);
             CREATE INDEX idx_jobs_project ON scheduled_jobs(project_id);
             CREATE TABLE scheduled_job_runs (
                 id TEXT PRIMARY KEY,
                 job_id TEXT NOT NULL REFERENCES scheduled_jobs(id) ON DELETE CASCADE,
                 session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                 scheduled_at INTEGER NOT NULL,
                 started_at INTEGER,
                 status TEXT NOT NULL,
                 detail TEXT,
                 UNIQUE(job_id, scheduled_at)
             );
             CREATE INDEX idx_job_runs_status ON scheduled_job_runs(status);
             INSERT INTO schema_migrations (version) VALUES (30);
             COMMIT;",
        )?;
    }
    if current_ver < 31 && latest_version >= 31 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE job_push_key (
                 singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                 value TEXT NOT NULL
             );
             CREATE TABLE job_push_devices (
                 login_id TEXT PRIMARY KEY,
                 authority TEXT NOT NULL,
                 expires INTEGER NOT NULL,
                 settings_json TEXT NOT NULL
             );
             CREATE INDEX idx_job_push_expiry ON job_push_devices(expires);
             CREATE TABLE job_push_snoozes (
                 login_id TEXT NOT NULL REFERENCES job_push_devices(login_id) ON DELETE CASCADE,
                 due_at INTEGER NOT NULL,
                 message_json TEXT NOT NULL,
                 PRIMARY KEY(login_id, message_json)
             );
             CREATE INDEX idx_job_push_snooze_due ON job_push_snoozes(due_at);
             INSERT INTO schema_migrations (version) VALUES (31);
             COMMIT;",
        )?;
    }
    if current_ver < 32 && latest_version >= 32 {
        conn.execute_batch(
            "BEGIN;
             DROP TABLE status_page_revisions;
             DROP TABLE status_page_alert_keys;
             DROP TABLE session_monitors;
             INSERT INTO schema_migrations (version) VALUES (32);
             COMMIT;",
        )?;
    }
    if current_ver < 33 && latest_version >= 33 {
        conn.execute_batch(
            "BEGIN;
             DROP INDEX idx_job_runs_status;
             ALTER TABLE scheduled_job_runs RENAME TO scheduled_job_runs_v32;
             CREATE TABLE scheduled_job_runs (
                 id TEXT PRIMARY KEY,
                 job_id TEXT NOT NULL REFERENCES scheduled_jobs(id) ON DELETE CASCADE,
                 session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                 scheduled_at INTEGER NOT NULL,
                 started_at INTEGER,
                 status TEXT NOT NULL,
                 detail TEXT,
                 manual INTEGER NOT NULL DEFAULT 0,
                 UNIQUE(job_id, scheduled_at, manual)
             );
             INSERT INTO scheduled_job_runs (id, job_id, session_id, scheduled_at, started_at, status, detail)
             SELECT id, job_id, session_id, scheduled_at, started_at, status, detail FROM scheduled_job_runs_v32;
             DROP TABLE scheduled_job_runs_v32;
             CREATE INDEX idx_job_runs_status ON scheduled_job_runs(status);
             INSERT INTO schema_migrations (version) VALUES (33);
             COMMIT;",
        )?;
    }
    if current_ver < 34 && latest_version >= 34 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE scheduled_jobs ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE scheduled_job_runs ADD COLUMN manual_settings_json TEXT;
             ALTER TABLE scheduled_job_runs ADD COLUMN finished_at INTEGER;
             INSERT INTO schema_migrations (version) VALUES (34);
             COMMIT;",
        )?;
    }
    if current_ver < 35 && latest_version >= 35 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE projects ADD COLUMN keep_idle_sessions_up_to_date INTEGER NOT NULL DEFAULT 0;
             INSERT INTO schema_migrations (version) VALUES (35);
             COMMIT;",
        )?;
    }
    if current_ver < 36 && latest_version >= 36 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE harness_conversation_cleanup (
                 adapter_id TEXT NOT NULL,
                 reference TEXT NOT NULL,
                 kind TEXT NOT NULL CHECK(kind IN ('ephemeral','orphan','chat')),
                 action TEXT NOT NULL CHECK(action IN ('archive','delete','restore')),
                 attempts INTEGER NOT NULL DEFAULT 0,
                 last_error TEXT,
                 next_attempt_at INTEGER NOT NULL,
                 PRIMARY KEY (adapter_id, reference)
             );
             CREATE INDEX harness_conversation_cleanup_due ON harness_conversation_cleanup(next_attempt_at);
             CREATE TABLE harness_conversation_retention (
                 adapter_id TEXT PRIMARY KEY, one_off INTEGER NOT NULL DEFAULT 1
             );
             INSERT INTO schema_migrations(version) VALUES (36);
             COMMIT;",
        )?;
    }
    if current_ver < 37 && latest_version >= 37 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE suggested_project_facts (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                 category TEXT COLLATE NOCASE NOT NULL, summary TEXT COLLATE NOCASE NOT NULL, author_id TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 UNIQUE(project_id, category, summary)
             );
             CREATE INDEX suggested_project_facts_project ON suggested_project_facts(project_id, created_at DESC);
             INSERT INTO schema_migrations (version) VALUES (37);
             COMMIT;",
        )?;
    }
    if current_ver < 38 && latest_version >= 38 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE notification_preferences ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
             INSERT INTO schema_migrations(version) VALUES (38);
             COMMIT;",
        )?;
    }
    if current_ver < 39 && latest_version >= 39 {
        conn.execute_batch("BEGIN;
            CREATE TABLE background_task_settings (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), settings_json TEXT NOT NULL);
            INSERT INTO schema_migrations(version) VALUES (39);
            COMMIT;")?;
    }
    if current_ver < 40 && latest_version >= 40 {
        conn.execute_batch("BEGIN;
            ALTER TABLE harness_conversation_retention ADD COLUMN orphaned INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE harness_conversation_cleanup ADD COLUMN recorded_at INTEGER;
            INSERT INTO schema_migrations(version) VALUES (40);
            COMMIT;")?;
    }
    if current_ver < 41 && latest_version >= 41 {
        conn.execute_batch(
            "BEGIN;
            ALTER TABLE projects ADD COLUMN cache_settings_json TEXT NOT NULL DEFAULT '{}';
            INSERT INTO schema_migrations(version) VALUES (41);
            COMMIT;",
        )?;
    }
    if current_ver < 42 && latest_version >= 42 {
        conn.execute_batch(
            "BEGIN;
            ALTER TABLE session_members ADD COLUMN prompt_state_json TEXT;
            INSERT INTO schema_migrations(version) VALUES (42);
            COMMIT;",
        )?;
    }
    if current_ver < 43 && latest_version >= 43 {
        conn.execute_batch(
            "BEGIN;
            ALTER TABLE projects ADD COLUMN use_user_git_identity INTEGER NOT NULL DEFAULT 0;
            INSERT INTO schema_migrations(version) VALUES (43);
            COMMIT;",
        )?;
    }
    if current_ver < 44 && latest_version >= 44 {
        conn.execute_batch(
            "BEGIN;
            ALTER TABLE session_members ADD COLUMN direct_model TEXT;
            ALTER TABLE session_members ADD COLUMN direct_effort TEXT;
            INSERT INTO schema_migrations(version) VALUES (44);
            COMMIT;",
        )?;
    }
    if current_ver < 45 && latest_version >= 45 {
        conn.execute_batch(
            "BEGIN;
            ALTER TABLE session_members ADD COLUMN model_settings_revision INTEGER NOT NULL DEFAULT 0;
            INSERT INTO schema_migrations(version) VALUES (45);
            COMMIT;",
        )?;
    }
    if current_ver < 46 && latest_version >= 46 {
        conn.execute_batch(
            "BEGIN;
            CREATE TABLE inbox_marks (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                request_id TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                snoozed_until INTEGER,
                PRIMARY KEY (session_id, request_id)
            );
            CREATE INDEX idx_messages_inbox ON messages(session_id, kind)
            WHERE kind IN ('permission_card', 'user_question', 'dispatch_card');
            INSERT INTO schema_migrations(version) VALUES (46);
            COMMIT;",
        )?;
    }
    if current_ver < 47 && latest_version >= 47 {
        use crate::inbox::{AWAITING_DISPATCH, RECOVERY_CANDIDATE};
        conn.execute_batch(&format!(
            "BEGIN;
            CREATE INDEX idx_messages_inbox_recovery ON messages(session_id, seq DESC)
            WHERE {RECOVERY_CANDIDATE};
            CREATE INDEX idx_messages_inbox_awaiting_dispatch ON messages(session_id)
            WHERE {AWAITING_DISPATCH};
            CREATE INDEX idx_trajectories_inbox_results ON turn_trajectories(finished_at, session_id)
            WHERE status = 'completed';
            INSERT INTO schema_migrations(version) VALUES (47);
            COMMIT;",
        ))?;
    }
    if current_ver < 48 && latest_version >= 48 {
        conn.execute_batch(
            "BEGIN;
            CREATE TABLE inbox_progress (
                session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                seen_seq INTEGER NOT NULL DEFAULT 0,
                reviewed_base TEXT,
                reviewed_head TEXT,
                applied_as_patch INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO inbox_progress(session_id, seen_seq)
                SELECT id, COALESCE((SELECT MAX(seq) FROM messages WHERE session_id = sessions.id), 0) FROM sessions;
            CREATE TABLE inbox_dismissed_follow_ups (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                follow_up TEXT NOT NULL,
                PRIMARY KEY(session_id, follow_up)
            );
            INSERT INTO schema_migrations(version) VALUES (48);
            COMMIT;",
        )?;
    }
    if current_ver < 49 && latest_version >= 49 {
        conn.execute_batch(
            "BEGIN;
            CREATE TABLE chat_push_notices (
                id TEXT PRIMARY KEY,
                login_id TEXT NOT NULL REFERENCES job_push_devices(login_id) ON DELETE CASCADE,
                event_key TEXT NOT NULL,
                target_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                due_at INTEGER,
                UNIQUE(login_id, event_key)
            );
            CREATE INDEX idx_chat_push_due ON chat_push_notices(due_at) WHERE due_at IS NOT NULL;
            CREATE INDEX idx_chat_push_expiry ON chat_push_notices(created_at);
            CREATE INDEX idx_scheduled_job_runs_session ON scheduled_job_runs(session_id);
            INSERT INTO schema_migrations(version) VALUES (49);
            COMMIT;",
        )?;
    }
    if current_ver < 50 && latest_version >= 50 {
        use crate::turn_recovery::OPEN_RECOVERY;
        conn.execute_batch(&format!(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN auto_handoff_on_rate_limit INTEGER NOT NULL DEFAULT 0;
             CREATE INDEX idx_messages_pending_turn_recovery ON messages(session_id, seq DESC)
                 WHERE {OPEN_RECOVERY};
             INSERT INTO schema_migrations(version) VALUES (50);
             COMMIT;",
        ))?;
    }
    if current_ver < 51 && latest_version >= 51 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE task_guidance (
                id TEXT PRIMARY KEY,
                session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
                project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
                topic TEXT NOT NULL,
                required INTEGER NOT NULL,
                input_json TEXT NOT NULL,
                revision INTEGER NOT NULL DEFAULT 1,
                CHECK ((session_id IS NULL) != (project_id IS NULL))
             );
             CREATE UNIQUE INDEX idx_chat_guidance ON task_guidance(session_id, topic, required) WHERE session_id IS NOT NULL;
             CREATE UNIQUE INDEX idx_project_guidance ON task_guidance(project_id, topic, required) WHERE project_id IS NOT NULL;
             INSERT INTO schema_migrations(version) VALUES (51);
             COMMIT;",
        )?;
    }
    if current_ver < 52 && latest_version >= 52 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sketchboard_plan_runs RENAME TO old_plan_runs;
             CREATE TABLE sketchboard_plan_runs (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                board_id TEXT REFERENCES whiteboards(id) ON DELETE CASCADE,
                active INTEGER NOT NULL,
                state_json TEXT NOT NULL
             );
             INSERT INTO sketchboard_plan_runs SELECT * FROM old_plan_runs ORDER BY rowid;
             DROP TABLE old_plan_runs;
             CREATE UNIQUE INDEX idx_active_sketchboard_plan_session ON sketchboard_plan_runs(session_id) WHERE active = 1;
             CREATE INDEX idx_sketchboard_plan_board ON sketchboard_plan_runs(board_id);
             INSERT INTO schema_migrations(version) VALUES (52);
             COMMIT;",
        )?;
    }
    if current_ver < 53 && latest_version >= 53 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE session_versions (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                commit_sha TEXT NOT NULL,
                name TEXT,
                chain_id TEXT,
                PRIMARY KEY(session_id, commit_sha)
             );
             INSERT INTO schema_migrations(version) VALUES (53);
             COMMIT;",
        )?;
    }
    if current_ver < 54 && latest_version >= 54 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE session_versions ADD COLUMN previous_head TEXT;
             ALTER TABLE session_versions ADD COLUMN integrated_at INTEGER;
             UPDATE session_versions SET integrated_at = 0 WHERE chain_id IS NOT NULL;
             CREATE INDEX idx_session_versions_recent ON session_versions(session_id, integrated_at DESC)
                 WHERE integrated_at IS NOT NULL;
             CREATE INDEX idx_session_versions_named ON session_versions(session_id, commit_sha)
                 WHERE name IS NOT NULL;
             INSERT INTO schema_migrations(version) VALUES (54);
             COMMIT;",
        )?;
    }
    if current_ver < 55 && latest_version >= 55 {
        // Retire composer workflows while preserving their saved steps and guidance.
        conn.execute_batch(
            "BEGIN;
             UPDATE sketchboard_plan_runs SET active = 0 WHERE active = 1 AND board_id IS NULL;
             INSERT INTO schema_migrations(version) VALUES (55);
             COMMIT;",
        )?;
    }
    if current_ver < 56 && latest_version >= 56 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE default_session_hops (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                value INTEGER NOT NULL CHECK (value BETWEEN 2 AND 32)
             );
             INSERT INTO schema_migrations(version) VALUES (56);
             COMMIT;",
        )?;
    }
    if current_ver < 57 && latest_version >= 57 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE requests (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                id TEXT NOT NULL,
                max_hops INTEGER NOT NULL CHECK (max_hops BETWEEN 0 AND 4294967295),
                hops_used INTEGER NOT NULL CHECK (hops_used BETWEEN 0 AND 4294967295),
                recovery_handoff_used INTEGER NOT NULL CHECK (recovery_handoff_used IN (0,1)),
                stopped INTEGER NOT NULL DEFAULT 0 CHECK (stopped IN (0,1)),
                PRIMARY KEY(session_id, id)
             );
             INSERT INTO schema_migrations(version) VALUES (57);
             COMMIT;",
        )?;
    }
    if current_ver < 58 && latest_version >= 58 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE request_turns (
                turn_id TEXT PRIMARY KEY REFERENCES turn_trajectories(turn_id) ON DELETE CASCADE,
                session_id TEXT NOT NULL,
                request_id TEXT NOT NULL,
                UNIQUE(session_id, request_id, turn_id),
                FOREIGN KEY(session_id, request_id) REFERENCES requests(session_id, id) ON DELETE CASCADE
             );
             CREATE TABLE handoffs (
                id INTEGER PRIMARY KEY,
                session_id TEXT NOT NULL,
                request_id TEXT NOT NULL,
                caller_turn_id TEXT NOT NULL,
                helper_turn_id TEXT NOT NULL CHECK (helper_turn_id <> caller_turn_id),
                waits INTEGER NOT NULL CHECK (waits IN (0,1)),
                result TEXT,
                FOREIGN KEY(session_id, request_id, caller_turn_id)
                    REFERENCES request_turns(session_id, request_id, turn_id) ON DELETE CASCADE,
                FOREIGN KEY(session_id, request_id, helper_turn_id)
                    REFERENCES request_turns(session_id, request_id, turn_id) ON DELETE CASCADE
             );
             CREATE INDEX handoffs_by_caller ON handoffs(session_id, request_id, caller_turn_id);
             CREATE INDEX handoffs_by_helper ON handoffs(helper_turn_id);
             INSERT INTO schema_migrations(version) VALUES (58);
             COMMIT;",
        )?;
    }
    if current_ver < 59 && latest_version >= 59 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE handoffs ADD COLUMN source_message_id TEXT REFERENCES messages(id) ON DELETE SET NULL;
             INSERT INTO schema_migrations(version) VALUES (59);
             COMMIT;",
        )?;
    }
    if current_ver < 60 && latest_version >= 60 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE request_turns ADD COLUMN audience TEXT NOT NULL DEFAULT 'user'
                 CHECK (audience IN ('user', 'agents', 'plan'));
             ALTER TABLE request_turns ADD COLUMN unaddressed INTEGER NOT NULL DEFAULT 0
                 CHECK (unaddressed IN (0, 1));
             UPDATE request_turns SET audience='agents'
                 WHERE turn_id IN (SELECT helper_turn_id FROM handoffs);
             INSERT INTO schema_migrations(version) VALUES (60);
             COMMIT;",
        )?;
    }
    if current_ver < 61 && latest_version >= 61 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE pending_handoffs (
                id INTEGER PRIMARY KEY,
                caller_turn_id TEXT NOT NULL REFERENCES request_turns(turn_id) ON DELETE CASCADE,
                message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                target TEXT NOT NULL,
                failure TEXT
             );
             CREATE INDEX pending_by_caller ON pending_handoffs(caller_turn_id, id);
             CREATE INDEX pending_by_target ON pending_handoffs(message_id, target);
             INSERT INTO pending_handoffs(caller_turn_id,message_id,target)
             SELECT m.turn_id,m.id,recipient.value
             FROM messages m JOIN request_turns t ON t.turn_id=m.turn_id
                AND t.session_id=m.session_id AND t.request_id=m.chain_id
             JOIN json_each(CASE WHEN json_valid(m.recipients_json) THEN m.recipients_json ELSE '[]' END) recipient
             WHERE m.kind='dispatch_card' AND CASE WHEN json_valid(m.metadata_json) THEN
                json_extract(m.metadata_json,'$.status')='awaiting_confirmation'
                AND json_extract(m.metadata_json,'$.forked_history') IS NOT 1 END
             ORDER BY m.seq,recipient.key;
             INSERT INTO schema_migrations(version) VALUES (61);
             COMMIT;",
        )?;
    }
    if current_ver < 62 && latest_version >= 62 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE request_turns ADD COLUMN report_access TEXT;
             ALTER TABLE request_turns ADD COLUMN report_for TEXT REFERENCES turn_trajectories(turn_id) ON DELETE SET NULL;
             ALTER TABLE handoffs ADD COLUMN received INTEGER NOT NULL DEFAULT 0 CHECK(received IN (0,1));
             ALTER TABLE request_turns ADD COLUMN report_orchestrator INTEGER NOT NULL DEFAULT 0
                CHECK (report_orchestrator IN (0,1));
             CREATE INDEX handoffs_report_parent ON handoffs(caller_turn_id);
             CREATE TABLE request_reports(
                caller_turn_id TEXT PRIMARY KEY REFERENCES request_turns(turn_id) ON DELETE CASCADE,
                state TEXT NOT NULL CHECK(state IN ('waiting','ready','running','done','direct','stopped')),
                report_turn_id TEXT UNIQUE REFERENCES turn_trajectories(turn_id) ON DELETE SET NULL
             );
             CREATE INDEX reports_by_state ON request_reports(state,caller_turn_id);
             INSERT INTO schema_migrations(version) VALUES (62);
             COMMIT;",
        )?;
    }
    if current_ver < 63 && latest_version >= 63 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE hub_login_policy (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                generation INTEGER NOT NULL CHECK (generation >= 0),
                passkey_origin TEXT CHECK (passkey_origin IS NULL OR passkey_origin GLOB 'https://?*')
             );
             INSERT INTO hub_login_policy(singleton,generation) VALUES (1,0);
             INSERT INTO schema_migrations(version) VALUES (63);
             COMMIT;",
        )?;
    }
    if current_ver < 64 && latest_version >= 64 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE passkeys ADD COLUMN inactive INTEGER NOT NULL DEFAULT 0 CHECK(inactive IN (0,1));
             CREATE TABLE hub_recovery (
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                origin TEXT NOT NULL CHECK(origin GLOB 'https://?*'),
                digest TEXT NOT NULL CHECK(length(digest)=64),
                expires_at INTEGER NOT NULL
             );
             INSERT INTO schema_migrations(version) VALUES (64);
             COMMIT;",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PatchSessionParams, Store, projects::PatchProjectParams};
    use mh_core::{GitCheckOutcome, GitCheckStatus};

    #[test]
    fn request_migration_backs_up_a_v56_copy_and_preserves_old_chats() {
        check_request_upgrade(56);
    }

    #[test]
    fn handoff_migration_preserves_a_v57_request_and_its_trajectory() {
        check_request_upgrade(57);
    }

    #[test]
    fn peer_message_migration_retains_the_v58_consult_result() {
        check_request_upgrade(58);
    }

    #[test]
    fn audience_migration_keeps_a_v59_consult_linked_to_its_caller() {
        check_request_upgrade(59);
    }

    #[test]
    fn pending_migration_does_not_requeue_a_completed_v60_consult() {
        check_request_upgrade(60);
    }

    #[test]
    fn report_migration_does_not_wake_an_old_request() {
        check_request_upgrade(61);
    }

    #[test]
    fn recovery_upgrade_preserves_v63_chats_and_sign_in_policy() {
        check_request_upgrade(63);
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("original.sqlite");
        let copy = tmp.path().join("upgrade.sqlite");
        {
            let conn = Connection::open(&original).unwrap();
            apply_migrations_through(&conn, 63).unwrap();
            conn.execute_batch(
                "INSERT INTO passkeys(origin,credential_id,credential) VALUES ('https://hub.example', X'01', 'phone');
                 UPDATE hub_login_policy SET passkey_origin='https://hub.example',generation=2;",
            ).unwrap();
        }
        std::fs::copy(&original, &copy).unwrap();
        let store = Store::open(&copy).unwrap();
        assert_eq!(store.backup_inventory().unwrap().count, 1);
        assert_eq!(store.hub_login_policy().unwrap().generation, 2);
        assert_eq!(
            store.hub_login_policy().unwrap().passkey_origin.as_deref(),
            Some("https://hub.example")
        );
        assert_eq!(store.passkeys("https://hub.example").unwrap(), ["phone"]);
        assert_eq!(
            schema_version(&Connection::open(original).unwrap()).unwrap(),
            63
        );
    }

    #[test]
    fn hub_login_upgrade_preserves_v62_chats_keys_and_remembered_logins() {
        check_request_upgrade(62);
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("original.sqlite");
        let copy = tmp.path().join("upgrade.sqlite");
        {
            let conn = Connection::open(&original).unwrap();
            apply_migrations_through(&conn, 62).unwrap();
            conn.execute_batch(
                "INSERT INTO passkeys(origin,credential_id,credential) VALUES ('https://hub.example', X'01', 'device');
                 INSERT INTO remembered_devices(token_hash,pairing_scope,device_id,authority,browser,os,created_at,last_seen_at,expires_at)
                 VALUES ('hash','scope','phone','hub.example','Browser','OS',1,1,500);",
            ).unwrap();
        }
        std::fs::copy(&original, &copy).unwrap();
        let store = Store::open(&copy).unwrap();
        assert_eq!(store.backup_inventory().unwrap().count, 1);
        let policy = store.hub_login_policy().unwrap();
        assert_eq!(policy.passkey_origin, None);
        assert_eq!(policy.generation, 0);
        assert_eq!(store.passkeys("https://hub.example").unwrap(), ["device"]);
        assert_eq!(store.restore_device_logins("scope", 100).unwrap().len(), 1);
        assert_eq!(
            schema_version(&Connection::open(original).unwrap()).unwrap(),
            62
        );
    }

    #[test]
    fn pending_upgrade_retains_a_v60_card_only_until_its_owner_decides() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("before.sqlite");
        let path = temp.path().join("upgrade.sqlite");
        {
            let conn = Connection::open(&old).unwrap();
            apply_migrations_through(&conn, 60).unwrap();
            conn.execute_batch(r#"
                INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('s','Existing',1,2);
                INSERT INTO requests(session_id,id,max_hops,hops_used,recovery_handoff_used)
                    VALUES ('s','request',6,1,0);
                INSERT INTO turn_trajectories(turn_id,session_id,member_handle,adapter_id,status,started_at)
                    VALUES ('caller','s','lead','claude','completed',1);
                INSERT INTO request_turns(turn_id,session_id,request_id) VALUES ('caller','s','request');
                INSERT INTO messages(id,session_id,chain_id,sender_kind,sender_id,kind,content,
                                     turn_id,recipients_json,metadata_json,created_at)
                    VALUES ('card','s','request','orchestrator','lead','dispatch_card','Review',
                        'caller','["reader","writer"]',
                        '{"status":"awaiting_confirmation","dispatch_id":"d","dispatches":[]}',1);
            "#).unwrap();
        }
        std::fs::copy(old, &path).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        assert_eq!(store.backup_inventory().unwrap().count, 1);
        store.reconcile_startup_state().unwrap();
        let queued = store.pending_handoffs("s", "caller").unwrap();
        assert_eq!(
            queued.iter().map(|r| r.target.as_str()).collect::<Vec<_>>(),
            ["reader", "writer"]
        );
        assert!(queued.iter().all(|r| r.failure.is_none()));
        assert!(
            store
                .take_awaiting_dispatch("s", "d", "cancelled")
                .unwrap()
                .is_some()
        );
        drop(store);
        let store = Store::open(&path).unwrap();
        store.reconcile_startup_state().unwrap();
        let stopped = store.pending_handoffs("s", "caller").unwrap();
        assert_eq!(stopped.len(), 2);
        assert!(
            stopped
                .iter()
                .all(|r| r.failure.as_deref() == Some("Dispatch declined."))
        );
    }

    fn check_request_upgrade(version: i64) {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("original.sqlite");
        let path = temp.path().join("copy.sqlite");
        {
            let conn = Connection::open(&original).unwrap();
            apply_migrations_through(&conn, version).unwrap();
            conn.execute_batch(
                "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Existing',1,2);
                 INSERT INTO messages (id,session_id,chain_id,sender_kind,sender_id,kind,content,created_at)
                 VALUES ('m','s','old','user','user','text','Existing request',1);"
            ).unwrap();
            if version >= 57 {
                conn.execute_batch(
                    "INSERT INTO requests (session_id,id,max_hops,hops_used,recovery_handoff_used,stopped)
                     VALUES ('s','old',6,3,1,1);
                     INSERT INTO turn_trajectories (turn_id,session_id,member_handle,adapter_id,status,started_at,summary)
                     VALUES ('t','s','reader','codex','completed',2,'Saved reply');"
                ).unwrap();
            }
            if version >= 58 {
                conn.execute_batch(
                    "INSERT INTO turn_trajectories (turn_id,session_id,member_handle,adapter_id,status,started_at)
                     VALUES ('caller','s','writer','claude','completed',1);
                     INSERT INTO request_turns(turn_id,session_id,request_id)
                     VALUES ('caller','s','old'),('t','s','old');
                     INSERT INTO handoffs(session_id,request_id,caller_turn_id,helper_turn_id,waits,result)
                     VALUES ('s','old','caller','t',1,'Saved reply');"
                ).unwrap();
            }
            if version >= 60 {
                conn.execute(
                    "UPDATE request_turns SET audience='agents' WHERE turn_id='t'",
                    [],
                )
                .unwrap();
            }
        }
        std::fs::copy(&original, &path).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        assert_eq!(store.backup_inventory().unwrap().count, 1);
        let backup = std::fs::read_dir(temp.path().join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "sqlite"))
            .unwrap();
        for old in [original, backup] {
            let conn = Connection::open(old).unwrap();
            assert_eq!(schema_version(&conn).unwrap(), version);
            let content: String = conn
                .query_row("SELECT content FROM messages WHERE id='m'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(content, "Existing request");
        }
        let message = store.get_message("m").unwrap();
        assert_eq!(message.chain_id, "old");
        assert_eq!(message.content, "Existing request");
        let count: i64 = store
            .conn()
            .unwrap()
            .query_row("SELECT count(*) FROM requests", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, i64::from(version >= 57));
        if version >= 57 {
            let request = store
                .open_request("s", "old", crate::RequestBudget::new(12))
                .unwrap();
            assert!(request.stopped && request.budget.recovery_handoff_used);
            assert_eq!((request.budget.max_hops, request.budget.hops_used), (6, 3));
            assert_eq!(store.get_trajectory("t").unwrap().summary, "Saved reply");
            let links = store.request_handoffs("s", "old").unwrap();
            if version >= 58 {
                assert_eq!(links.len(), 1);
                assert!(store.pending_handoffs("s", "caller").unwrap().is_empty());
                assert_eq!(links[0].result.as_deref(), Some("Saved reply"));
                assert!(links[0].waits && links[0].source_message_id.is_none());
                assert_eq!(
                    store.turn_audience("s", "t").unwrap(),
                    crate::TurnAudience::Agents(vec!["writer".into()])
                );
                assert_eq!(
                    store.turn_audience("s", "caller").unwrap(),
                    crate::TurnAudience::User
                );
            } else {
                assert!(links.is_empty());
            }
        }
    }

    #[test]
    fn retired_composer_workflows_keep_saved_state_and_release_the_active_slot() {
        let conn = Connection::open_in_memory().unwrap();
        apply_migrations_through(&conn, 54).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Chat',1,2);
             INSERT INTO sketchboard_plan_runs (id,session_id,board_id,active,state_json)
             VALUES ('workflow','s',NULL,1,'{\"workflow\":{}}');",
        )
        .unwrap();
        apply_migrations(&conn).unwrap();
        let (active, saved): (bool, String) = conn
            .query_row(
                "SELECT active, state_json FROM sketchboard_plan_runs WHERE id = 'workflow'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(!active);
        assert_eq!(saved, r#"{"workflow":{}}"#);
    }

    #[test]
    fn v43_session_upgrade_keeps_persona_and_resume_state_separate_from_direct_choices() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sessions.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 43).unwrap();
            conn.execute_batch(
                "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Existing',1,2);
                 INSERT INTO session_members
                    (session_id,handle,adapter_id,display_name,active_model,active_effort,acp_session_id,last_seen_msg_seq)
                 VALUES ('s','review','codex','Reviewer','prior','low','resume-id',17);",
            ).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let (member, revision) = store
            .get_member_with_model_settings_revision("s", "review")
            .unwrap();
        assert_eq!(member.active_model.as_deref(), Some("prior"));
        assert_eq!(member.active_effort.as_deref(), Some("low"));
        assert_eq!(member.acp_session_id.as_deref(), Some("resume-id"));
        assert_eq!(member.last_seen_msg_seq, 17);
        assert_eq!(revision, 0);
        assert!(store.direct_settings("s").unwrap().is_empty());
        store
            .remember_direct_settings("s", "review", revision, Some("chosen"), Some("high"))
            .unwrap();
        drop(store);
        let reopened = Store::open(&path).unwrap();
        let selection = &reopened.direct_settings("s").unwrap()["review"];
        assert_eq!(selection.model.as_deref(), Some("chosen"));
        assert_eq!(selection.effort.as_deref(), Some("high"));
        assert_eq!(
            reopened
                .get_member("s", "review")
                .unwrap()
                .active_model
                .as_deref(),
            Some("prior")
        );
    }

    #[test]
    fn retired_status_page_tables_are_dropped_without_deleting_sessions() {
        let conn = Connection::open_in_memory().unwrap();
        apply_migrations_through(&conn, 31).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Chat',1,2);
             INSERT INTO session_monitors VALUES ('s',1,'{}');
             INSERT INTO status_page_revisions VALUES ('s',1,100,'{}');
             INSERT INTO status_page_alert_keys VALUES ('s','alert',1);",
        )
        .unwrap();
        apply_migrations(&conn).unwrap();
        for table in [
            "session_monitors",
            "status_page_revisions",
            "status_page_alert_keys",
        ] {
            let exists = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)",
                    [table],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap();
            assert!(!exists, "{table}");
        }
        assert_eq!(
            conn.query_row("SELECT title FROM sessions WHERE id = 's'", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            "Chat"
        );
    }

    #[test]
    fn scheduled_jobs_upgrade_preserves_existing_sketchboard_plans() {
        let conn = Connection::open_in_memory().unwrap();
        apply_migrations_through(&conn, 29).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Plan',1,2);
             INSERT INTO whiteboards (id,session_id,title,created_at,updated_at) VALUES ('b','s','Board',1,2);
             INSERT INTO sketchboard_plan_runs (id,session_id,board_id,active,state_json)
             VALUES ('run','s','b',1,'{}');",
        ).unwrap();
        apply_migrations(&conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM sketchboard_plan_runs", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            1
        );
        for table in [
            "scheduled_jobs",
            "scheduled_job_runs",
            "job_push_devices",
            "job_push_snoozes",
        ] {
            let exists = conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [table], |row| row.get::<_, bool>(0)).unwrap();
            assert!(exists, "{table}");
        }
    }

    #[test]
    fn v21_adds_whiteboards_and_active_whiteboard_column() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v20.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 20).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id,name,root_path,created_at,last_opened_at) VALUES ('p','Proj','/proj',1,2);
                 INSERT INTO sessions (id,project_id,title,created_at,updated_at) VALUES ('s','p','Sess',1,2);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let sess = store.get_session("s").unwrap();
        assert_eq!(sess.active_whiteboard_id, None);
        assert_eq!(
            store.list_whiteboards(Some("p"), None, true).unwrap().len(),
            0
        );
        assert_eq!(store.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    }

    #[test]
    fn v20_preserves_local_projects_and_records_ssh_coordinates() {
        use mh_core::ProjectKind;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v19.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 19).unwrap();
            conn.execute_batch("INSERT INTO projects (id,name,root_path,created_at,last_opened_at) VALUES ('p','Old','/old',1,2);").unwrap();
        }
        let store = Store::open(&path).unwrap();
        let local = store.get_project("p").unwrap();
        assert_eq!(local.kind, ProjectKind::Local);
        assert_eq!((local.ssh_target, local.ssh_remote_path), (None, None));
        let remote = store
            .upsert_ssh_project("Work", "/local/work", "work", "/remote/repo")
            .unwrap();
        assert_eq!(remote.kind, ProjectKind::Ssh);
        assert_eq!(remote.ssh_target.as_deref(), Some("work"));
        assert_eq!(remote.ssh_remote_path.as_deref(), Some("/remote/repo"));
        let reopened = store
            .upsert_ssh_project("Reopened", "/unused", "work", "/remote/repo")
            .unwrap();
        assert_eq!(reopened.id, remote.id);
        assert_eq!(reopened.root_path, remote.root_path);
    }

    #[test]
    fn v19_upgrades_legacy_projects_to_the_native_backend() {
        use mh_core::WorkspaceBackendKind;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v18.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 18).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id,name,root_path,created_at,last_opened_at) VALUES ('p','Old','/old',1,2);
                 INSERT INTO sessions (id,project_id,title,created_at,updated_at) VALUES ('s','p','Old',1,2);",
            ).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.get_project("p").unwrap().workspace_backend,
            WorkspaceBackendKind::Native
        );
        assert_eq!(
            store.get_session("s").unwrap().workspace_backend_override,
            None
        );
        store
            .patch_project(
                "p",
                PatchProjectParams {
                    workspace_backend: Some(WorkspaceBackendKind::Vfs),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .patch_session(
                "s",
                PatchSessionParams {
                    workspace_backend_override: Some(Some(WorkspaceBackendKind::Native)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            store.get_project("p").unwrap().workspace_backend,
            WorkspaceBackendKind::Vfs
        );
        assert_eq!(
            store.get_session("s").unwrap().workspace_backend_override,
            Some(WorkspaceBackendKind::Native)
        );
    }

    #[test]
    fn v17_preserves_existing_sessions_and_round_trips_workspace_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v16.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 16).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, name, root_path, created_at, last_opened_at)
                 VALUES ('p', 'Original', '/original', 10, 20);
                 INSERT INTO sessions (id, project_id, title, working_summary, created_at, updated_at)
                 VALUES ('s', 'p', 'Session', 'Keep this summary', 30, 40);",
            ).unwrap();
            assert_eq!(
                conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
                16
            );
        }
        let store = Store::open(&path).unwrap();
        let project = store.get_project("p").unwrap();
        assert!(project.check_command.is_none());
        assert!(project.cow_seed_dirs.is_empty());
        let session = store.get_session("s").unwrap();
        assert_eq!(session.working_summary, "Keep this summary");
        assert!(session.check_command_override.is_none());
        assert!(session.last_check_status.is_none());
        let project = store
            .patch_project(
                "p",
                PatchProjectParams {
                    check_command: Some(Some("cargo check".into())),
                    cow_seed_dirs: Some(vec!["node_modules".into(), ".venv".into()]),
                    workspace_backend: None,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(project.cow_seed_dirs, ["node_modules", ".venv"]);
        store
            .patch_session(
                "s",
                PatchSessionParams {
                    check_command_override: Some(Some("npm test".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .set_last_git_check(
                "s",
                &GitCheckStatus {
                    chain_id: None,
                    command_sha256: None,
                    commit_sha: "oid".into(),
                    status: GitCheckOutcome::Passed,
                    summary: "passed".into(),
                    output_excerpt: "ok".into(),
                    last_member: "codex".into(),
                },
            )
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.get_project("p").unwrap().check_command.as_deref(),
            Some("cargo check")
        );
        let session = store.get_session("s").unwrap();
        assert_eq!(session.check_command_override.as_deref(), Some("npm test"));
        assert_eq!(
            session.last_check_status.unwrap().status,
            GitCheckOutcome::Passed
        );
        let version = store
            .conn()
            .unwrap()
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert!(version >= 17);
    }

    #[test]
    fn upgrades_chat_search_and_cascades_attachments() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("v23.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 23).unwrap();
            conn.execute_batch(
                "INSERT INTO sessions (id, title, created_at, updated_at)
                 VALUES ('first', 'First chat', 1, 1), ('second', 'Second chat', 1, 1);
                 INSERT INTO messages (id, session_id, chain_id, sender_kind, sender_id, kind, content, created_at)
                 VALUES ('m1', 'first', 'chain', 'user', 'user', 'text', 'historical cactus', 1),
                        ('m2', 'second', 'chain', 'user', 'user', 'text', 'separate cactus', 1);"
            ).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
        assert_eq!(
            store
                .search_messages("cactus", None, Some("first"), 10, 0)
                .unwrap()[0]["message_id"],
            "m1"
        );
        let conn = store.conn().unwrap();
        conn.execute_batch(
            "UPDATE messages SET content = 'new orchid' WHERE id = 'm1';
             INSERT INTO message_attachments
                 (id, message_id, session_id, filename, mime_type, size_bytes, sha256, is_text, content, created_at)
             VALUES ('att', 'm1', 'first', 'notes.txt', 'text/plain', 3, 'digest', 1, X'616263', 1);"
        ).unwrap();
        drop(conn);
        assert_eq!(
            store
                .search_messages("cactus", None, None, 10, 0)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .search_messages("orchid", None, None, 10, 0)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .attachment_page("second", "att", 0, 1)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .attachment_page("first", "att", 1, 1)
                .unwrap()
                .unwrap()["next_offset_bytes"],
            2
        );
        assert!(
            store
                .download_attachment("first", "m2", "att")
                .unwrap()
                .is_none()
        );
        store.delete_session("first").unwrap();
        assert!(
            store
                .search_messages("orchid", None, None, 10, 0)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .attachment_page("first", "att", 0, 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn permission_rule_deletion_is_scoped_to_the_owner() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("rules.sqlite")).unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO sessions (id, title, created_at, updated_at)
             VALUES ('a', 'First', 1, 1), ('b', 'Second', 1, 1);
             INSERT INTO session_permission_rules (id, session_id, tool_kind, pattern, decision, created_at)
             VALUES ('rule', 'a', 'terminal', 'git', 'allow', 1);"
        ).unwrap();
        assert!(!store.delete_permission_rule("b", "rule").unwrap());
        assert_eq!(store.list_permission_rules("a").unwrap().len(), 1);
        assert!(store.delete_permission_rule("a", "rule").unwrap());
    }

    #[test]
    fn keeps_incomplete_replies_out_of_search_until_they_are_published() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stream-search.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 25).unwrap();
            conn.execute_batch(
                r#"INSERT INTO sessions (id, title, created_at, updated_at) VALUES ('chat', 'Chat', 1, 1);
                   INSERT INTO messages (id, session_id, chain_id, sender_kind, sender_id, kind, content, metadata_json, created_at)
                   VALUES ('m', 'chat', 'chain', 'agent', 'one', 'text', 'unpublished oak', '{"streaming":true}', 1);"#
            ).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let matches = |query| store.search_messages(query, None, None, 10, 0).unwrap();
        assert!(matches("oak").is_empty());
        store
            .conn()
            .unwrap()
            .execute(
                "UPDATE messages SET content = 'completed cedar' WHERE id = 'm'",
                [],
            )
            .unwrap();
        assert!(matches("cedar").is_empty());
        store
            .conn()
            .unwrap()
            .execute(
                "UPDATE messages SET metadata_json = '{}' WHERE id = 'm'",
                [],
            )
            .unwrap();
        assert_eq!(matches("cedar")[0]["message_id"], "m");
        store
            .conn()
            .unwrap()
            .execute("DELETE FROM messages WHERE id = 'm'", [])
            .unwrap();
        assert!(matches("cedar").is_empty());
    }

    #[test]
    fn switching_side_chat_preserves_the_transcript_and_read_only_roster() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("side.sqlite")).unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO sessions (id, title, created_at, updated_at) VALUES ('p', 'Parent', 1, 1);
             INSERT INTO session_members (session_id, handle, adapter_id, display_name, active_model)
             VALUES ('p', 'one', 'codex', 'One', 'model-one'), ('p', 'two', 'claude', 'Two', 'model-two');"
        ).unwrap();
        let parent = store.get_session("p").unwrap();
        let first = store.get_member("p", "one").unwrap();
        let second = store.get_member("p", "two").unwrap();
        let side = store
            .create_side_chat(&parent, &first, "Side chat with @one")
            .unwrap();
        store.conn().unwrap().execute(
            "INSERT INTO messages (id, session_id, chain_id, sender_kind, sender_id, kind, content, created_at)
             VALUES ('m', ?1, 'chain', 'user', 'user', 'text', 'same transcript', 1)", [&side.id]).unwrap();
        let changed = store.switch_side_chat_member(&side.id, &second).unwrap();
        assert_eq!(changed.orchestrator_member.as_deref(), Some("two"));
        assert_eq!(changed.title, "Side chat with @two");
        let copied = store.get_member(&side.id, "two").unwrap();
        assert_eq!(copied.active_model.as_deref(), Some("model-two"));
        assert!(copied.access.read_only);
        store.conn().unwrap().execute_batch(
            r#"UPDATE session_members SET adapter_id = 'antigravity', display_name = 'Updated agent',
                   persona_prompt = 'Updated instructions', active_model = 'new-model', active_effort = 'high',
                   read_only_paths_json = '["docs/**"]' WHERE session_id = 'p' AND handle = 'one';"#,
        ).unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "UPDATE session_members SET acp_session_id = 'stale-id', last_seen_msg_seq = 100
                WHERE session_id = ?1 AND handle = 'one'",
                [&side.id],
            )
            .unwrap();
        let updated = store.get_member("p", "one").unwrap();
        store.switch_side_chat_member(&side.id, &updated).unwrap();
        let copied = store.get_member(&side.id, "one").unwrap();
        assert_eq!(copied.display_name, "Updated agent");
        assert_eq!(copied.persona_prompt, "Updated instructions");
        assert_eq!(copied.adapter_id, "antigravity");
        assert_eq!(copied.active_model.as_deref(), Some("new-model"));
        assert_eq!(copied.active_effort.as_deref(), Some("high"));
        assert_eq!(copied.last_seen_msg_seq, 0);
        assert!(copied.acp_session_id.is_none());
        assert!(copied.access.read_only);
        assert_eq!(copied.access.read_only_paths, vec!["docs/**"]);
        assert_eq!(
            store.list_messages(&side.id, None, 10).unwrap()[0].content,
            "same transcript"
        );
    }

    #[test]
    fn v18_keeps_existing_personas_and_copies_scope_to_session_members() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v17.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            apply_migrations_through(&conn, 17).unwrap();
            conn.execute_batch(
                "INSERT INTO global_personas (handle, adapter_id, display_name, persona_prompt)
                 VALUES ('reviewer','codex','Reviewer','Review changes');
                 INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Session',1,2);
                 INSERT INTO session_members (session_id,handle,adapter_id,display_name)
                 VALUES ('s','existing','codex','Existing');",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let mut persona = store.list_global_personas().unwrap().remove(0);
        assert_eq!(persona.persona_prompt, "Review changes");
        assert_eq!(persona.access, mh_core::AccessScopeSpec::default());
        assert_eq!(
            store.get_member("s", "existing").unwrap().access,
            mh_core::AccessScopeSpec::default()
        );
        persona.access = mh_core::AccessScopeSpec {
            read_only: true,
            writable_paths: vec!["web/**".into()],
            read_only_paths: vec!["crates/**".into()],
        };
        store.save_global_persona(&persona).unwrap();
        let member = store
            .add_global_persona_to_session("s", "reviewer", "codex")
            .unwrap();
        assert_eq!(member.access, persona.access);
        assert_eq!(
            store
                .conn()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM schema_migrations WHERE version = 18",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }
}
