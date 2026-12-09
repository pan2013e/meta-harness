use rusqlite::{OptionalExtension, params};

use mh_core::ProjectFact;

use crate::{Store, StoreError, now_millis};

impl Store {
    pub fn suggest_project_fact(
        &self,
        project: &str,
        category: &str,
        summary: &str,
        author: &str,
    ) -> Result<(), StoreError> {
        let category = category.trim();
        let summary = summary.trim();
        if category.is_empty()
            || category.len() > 64
            || summary.is_empty()
            || summary.chars().count() > 1200
        {
            return Err(StoreError::Validation(
                "Provide a project fact of up to 1,200 characters.".into(),
            ));
        }
        self.conn()?.execute(
            "INSERT OR IGNORE INTO suggested_project_facts(id, project_id, category, summary, author_id, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE NOT EXISTS (
                 SELECT 1 FROM project_facts WHERE project_id = ?2 AND superseded_at IS NULL
                 AND category = ?3 COLLATE NOCASE AND summary = ?4 COLLATE NOCASE)",
            params![format!("suggestion_{}", uuid::Uuid::new_v4().simple()), project, category, summary, author, now_millis()],
        )?;
        Ok(())
    }

    pub fn suggested_project_facts(&self, project: &str) -> Result<Vec<ProjectFact>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT id, project_id, category, summary, author_id, created_at
             FROM suggested_project_facts WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 100",
        )?;
        Ok(query
            .query_map([project], |row| {
                Ok(ProjectFact {
                    id: row.get(0)?,
                    project_id: row.get(1)?,
                    category: row.get(2)?,
                    summary: row.get(3)?,
                    author_id: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn decide_project_fact(
        &self,
        project: &str,
        id: &str,
        accept: bool,
        revised_summary: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let (category, original): (String, String) = tx.query_row(
            "SELECT category, summary FROM suggested_project_facts WHERE project_id = ?1 AND id = ?2",
            params![project, id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or_else(|| StoreError::NotFound("Suggested fact is no longer available.".into()))?;
        if accept {
            let summary = revised_summary.unwrap_or(&original).trim();
            if summary.is_empty() || summary.chars().count() > 1200 {
                return Err(StoreError::Validation(
                    "Provide a project fact of up to 1,200 characters.".into(),
                ));
            }
            let now = now_millis();
            tx.execute(
                "INSERT INTO project_facts(id, project_id, category, summary, author_id, created_at, updated_at)
                 SELECT ?1, ?2, ?3, ?4, 'user', ?5, ?5 WHERE NOT EXISTS (
                     SELECT 1 FROM project_facts WHERE project_id = ?2 AND superseded_at IS NULL
                     AND category = ?3 COLLATE NOCASE AND summary = ?4 COLLATE NOCASE)",
                params![format!("fact_{}", uuid::Uuid::new_v4().simple()), project, category, summary, now],
            )?;
        }
        tx.execute(
            "DELETE FROM suggested_project_facts WHERE project_id = ?1 AND id = ?2",
            params![project, id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepting_an_edited_suggestion_creates_one_owner_fact() {
        let store = Store::open_in_memory().unwrap();
        let project = store.upsert_project("Memory", "/memory", false).unwrap();
        store
            .suggest_project_fact(&project.id, "convention", "Draft convention", "codex")
            .unwrap();
        assert!(
            store
                .recall_facts(&project.id, None, 10)
                .unwrap()
                .is_empty()
        );
        let suggestions = store.suggested_project_facts(&project.id).unwrap();
        assert_eq!(suggestions.len(), 1);
        let suggestion = &suggestions[0];
        store
            .decide_project_fact(
                &project.id,
                &suggestion.id,
                true,
                Some("Reviewed convention"),
            )
            .unwrap();
        let facts = store.recall_facts(&project.id, None, 10).unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].author_id, "user");
        assert_eq!(facts[0].summary, "Reviewed convention");
        assert!(
            store
                .suggested_project_facts(&project.id)
                .unwrap()
                .is_empty()
        );
    }
}
