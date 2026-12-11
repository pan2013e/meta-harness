use rusqlite::{OptionalExtension, params};

use mh_core::{Project, ProjectCacheSettings, ProjectKind, WorkspaceBackendKind};

use crate::{Store, StoreError, from_json_column, now_millis};

#[derive(Debug, Default)]
pub struct PatchProjectParams {
    pub check_command: Option<Option<String>>,
    pub cow_seed_dirs: Option<Vec<String>>,
    pub workspace_backend: Option<WorkspaceBackendKind>,
    pub keep_idle_sessions_up_to_date: Option<bool>,
    pub cache_settings: Option<ProjectCacheSettings>,
    pub use_user_git_identity: Option<bool>,
}

const PROJECT_COLUMNS: &str = "id, name, root_path, is_git_repo, created_at, last_opened_at, in_recents, check_command, cow_seed_dirs_json, workspace_backend, kind, ssh_target, ssh_remote_path, keep_idle_sessions_up_to_date, cache_settings_json, use_user_git_identity";

impl Store {
    pub fn upsert_project(
        &self,
        name: &str,
        root_path: &str,
        is_git_repo: bool,
    ) -> Result<Project, StoreError> {
        let now = now_millis();
        let conn = self.conn()?;

        if let Some(existing) = conn
            .query_row(
                &format!(
                    "SELECT {PROJECT_COLUMNS} FROM projects WHERE root_path = ?1 AND kind = 'local'"
                ),
                params![root_path],
                map_project_row,
            )
            .optional()?
        {
            conn.execute(
                "UPDATE projects SET name = ?1, is_git_repo = ?2, last_opened_at = ?3, in_recents = 1 WHERE id = ?4",
                params![name, i32::from(is_git_repo), now, existing.id],
            )?;
            return Ok(Project {
                in_recents: true,
                name: name.to_string(),
                is_git_repo,
                last_opened_at: now,
                ..existing
            });
        }

        let id = format!("proj_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO projects (id, name, root_path, is_git_repo, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, root_path, i32::from(is_git_repo), now, now],
        )?;

        Ok(Project {
            in_recents: true,
            id,
            name: name.to_string(),
            root_path: root_path.to_string(),
            is_git_repo,
            created_at: now,
            last_opened_at: now,
            check_command: None,
            cow_seed_dirs: Vec::new(),
            workspace_backend: WorkspaceBackendKind::Native,
            kind: ProjectKind::Local,
            ssh_target: None,
            ssh_remote_path: None,
            keep_idle_sessions_up_to_date: false,
            cache_settings: Default::default(),
            use_user_git_identity: false,
        })
    }

    pub fn upsert_ssh_project(
        &self,
        name: &str,
        root_path: &str,
        target: &str,
        remote_path: &str,
    ) -> Result<Project, StoreError> {
        let now = now_millis();
        let id = format!("proj_{}", uuid::Uuid::new_v4().simple());
        self.conn()?.query_row(
            &format!("INSERT INTO projects
                (id, name, root_path, is_git_repo, created_at, last_opened_at, workspace_backend, kind, ssh_target, ssh_remote_path)
             VALUES (?1, ?2, ?3, 1, ?4, ?4, 'vfs', 'ssh', ?5, ?6)
             ON CONFLICT (ssh_target, ssh_remote_path) WHERE kind = 'ssh' DO UPDATE SET
                name = excluded.name, last_opened_at = excluded.last_opened_at, in_recents = 1
             RETURNING {PROJECT_COLUMNS}"),
            params![id, name, root_path, now, target, remote_path],
            map_project_row,
        ).map_err(Into::into)
    }

    pub fn list_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.projects(false)
    }

    pub fn recent_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.projects(true)
    }

    fn projects(&self, recent_only: bool) -> Result<Vec<Project>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS}
             FROM projects WHERE NOT ?1 OR in_recents = 1
             ORDER BY last_opened_at DESC"
        ))?;
        let rows = stmt.query_map([recent_only], map_project_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn forget_recent_project(&self, id: &str) -> Result<(), StoreError> {
        if self
            .conn()?
            .execute("UPDATE projects SET in_recents = 0 WHERE id = ?1", [id])?
            == 0
        {
            return Err(StoreError::NotFound(format!("project {id}")));
        }
        Ok(())
    }

    pub fn get_project(&self, id: &str) -> Result<Project, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
            params![id],
            map_project_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("project {id}")))
    }

    pub fn patch_project(
        &self,
        id: &str,
        patch: PatchProjectParams,
    ) -> Result<Project, StoreError> {
        let cow_seeds = patch
            .cow_seed_dirs
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        self.conn()?
            .query_row(
                &format!(
                    "UPDATE projects SET
                check_command = CASE WHEN ?2 THEN ?3 ELSE check_command END,
                cow_seed_dirs_json = COALESCE(?4, cow_seed_dirs_json),
                workspace_backend = COALESCE(?5, workspace_backend),
                keep_idle_sessions_up_to_date = COALESCE(?6, keep_idle_sessions_up_to_date),
                cache_settings_json = COALESCE(?7, cache_settings_json),
                use_user_git_identity = COALESCE(?8, use_user_git_identity)
             WHERE id = ?1 RETURNING {PROJECT_COLUMNS}"
                ),
                params![
                    id,
                    patch.check_command.is_some(),
                    patch.check_command.flatten(),
                    cow_seeds,
                    patch.workspace_backend.map(WorkspaceBackendKind::as_str),
                    patch.keep_idle_sessions_up_to_date,
                    patch
                        .cache_settings
                        .map(|settings| serde_json::to_string(&settings))
                        .transpose()?,
                    patch.use_user_git_identity,
                ],
                map_project_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("project {id}")))
    }

    pub fn set_project_git_repo(&self, id: &str, is_git_repo: bool) -> Result<Project, StoreError> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE projects SET is_git_repo = ?1 WHERE id = ?2",
            params![i32::from(is_git_repo), id],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("project {id}")));
        }
        drop(conn);
        self.get_project(id)
    }

    pub fn delete_project(&self, id: &str) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let changed = tx.execute("DELETE FROM projects WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("project {id}")));
        }
        tx.execute(
            "DELETE FROM episodic_jobs_fts WHERE project_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn map_project_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        in_recents: row.get(6)?,
        id: row.get(0)?,
        name: row.get(1)?,
        root_path: row.get(2)?,
        is_git_repo: row.get::<_, i32>(3)? != 0,
        created_at: row.get(4)?,
        last_opened_at: row.get(5)?,
        check_command: row.get(7)?,
        cow_seed_dirs: from_json_column(row.get_ref(8)?.as_str()?, 8)?,
        workspace_backend: WorkspaceBackendKind::parse(row.get_ref(9)?.as_str()?),
        kind: if row.get_ref(10)?.as_str()? == "ssh" {
            ProjectKind::Ssh
        } else {
            ProjectKind::Local
        },
        ssh_target: row.get(11)?,
        ssh_remote_path: row.get(12)?,
        keep_idle_sessions_up_to_date: row.get(13)?,
        cache_settings: from_json_column(row.get_ref(14)?.as_str()?, 14)?,
        use_user_git_identity: row.get(15)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CreateSessionParams, NewMessageParams};
    use mh_core::{IsolationMode, MessageKind, PermissionPolicy, SenderKind};

    #[test]
    fn deleting_a_project_removes_its_memory_search_index() {
        use crate::memory::RecordEpisodicJobParams;
        let store = Store::open_in_memory().unwrap();
        let deleted = store.upsert_project("First", "/first", false).unwrap();
        let kept = store.upsert_project("Second", "/second", false).unwrap();
        for (project, note) in [(&deleted, "first note"), (&kept, "second note")] {
            store
                .record_curated_job(RecordEpisodicJobParams {
                    project_id: project.id.clone(),
                    session_id: None,
                    turn_id: None,
                    member_handle: "codex".into(),
                    adapter_id: "codex".into(),
                    model: None,
                    effort: None,
                    task_brief: note.into(),
                    curated_summary: note.into(),
                    touched_modules: Vec::new(),
                    outcome: "completed".into(),
                    curated_by: "codex".into(),
                    pinned: false,
                })
                .unwrap();
        }
        store.delete_project(&deleted.id).unwrap();
        let conn = store.conn().unwrap();
        let indexed: Vec<String> = conn
            .prepare("SELECT task_brief FROM episodic_jobs_fts")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(indexed, ["second note"]);
    }

    #[test]
    fn forgetting_and_reopening_a_project_retains_its_transcript() {
        let store = Store::open_in_memory().unwrap();
        let p = store.upsert_project("Demo", "/demo", false).unwrap();
        let s = store
            .create_session(CreateSessionParams {
                id: None,
                project_id: Some(p.id.clone()),
                title: "Chat".into(),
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
        let message = store
            .append_message(NewMessageParams {
                id: None,
                session_id: s.id.clone(),
                chain_id: "one".into(),
                parent_msg_id: None,
                sender_kind: SenderKind::User,
                sender_id: "user".into(),
                recipients: vec![],
                kind: MessageKind::Text,
                content: "Keep this".into(),
                turn_id: None,
                metadata: serde_json::json!({}),
            })
            .unwrap();
        store.forget_recent_project(&p.id).unwrap();
        assert!(store.recent_projects().unwrap().is_empty());
        assert!(!store.get_project(&p.id).unwrap().in_recents);
        let reopened = store.upsert_project("Demo", "/demo", false).unwrap();
        assert_eq!(reopened.id, p.id);
        assert_eq!(store.recent_projects().unwrap().len(), 1);
        assert_eq!(
            store.get_session(&s.id).unwrap().project_id.as_ref(),
            Some(&p.id)
        );
        assert_eq!(store.get_message(&message.id).unwrap().content, "Keep this");
    }
}
