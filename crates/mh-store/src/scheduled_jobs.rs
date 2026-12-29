use chrono::{DateTime, Utc};
use mh_core::job_schedule::{
    JobRunStatus, ScheduledJob, ScheduledJobRun, ScheduledJobSettings, ScheduledJobTarget,
};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};

use crate::{Store, StoreError};

impl Store {
    pub fn save_scheduled_job(
        &self,
        project_id: &str,
        id: Option<&str>,
        settings: ScheduledJobSettings,
        now: DateTime<Utc>,
    ) -> Result<ScheduledJob, StoreError> {
        self.save_scheduled_job_if_current(project_id, id, settings, now, None)
    }

    pub fn save_scheduled_job_if_current(
        &self,
        project_id: &str,
        id: Option<&str>,
        settings: ScheduledJobSettings,
        now: DateTime<Utc>,
        expected_updated_at: Option<i64>,
    ) -> Result<ScheduledJob, StoreError> {
        self.save_job(project_id, id, settings, now, expected_updated_at, None)
    }

    pub fn save_self_follow_up(
        &self,
        request: &mut crate::Request,
        project_id: &str,
        settings: ScheduledJobSettings,
        now: DateTime<Utc>,
    ) -> Result<ScheduledJob, StoreError> {
        self.save_job(project_id, None, settings, now, None, Some(request))
    }

    fn save_job(
        &self,
        project_id: &str,
        id: Option<&str>,
        mut settings: ScheduledJobSettings,
        now: DateTime<Utc>,
        expected_updated_at: Option<i64>,
        follow_up: Option<&mut crate::Request>,
    ) -> Result<ScheduledJob, StoreError> {
        settings
            .schedule
            .normalize()
            .map_err(|error| StoreError::Validation(error.to_string()))?;
        let mut next_at = match settings.schedule.run_at() {
            Some(run_at) if !settings.enabled => run_at,
            _ => settings
                .schedule
                .next_after(now)
                .map_err(|error| StoreError::Validation(error.to_string()))?,
        };
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut updated_at = now.timestamp_millis();
        let id = if let Some(id) = id {
            let existing = tx
                .query_row(
                    "SELECT id, project_id, next_at, settings_json, updated_at, enabled
                 FROM scheduled_jobs WHERE project_id = ?1 AND id = ?2",
                    params![project_id, id],
                    read_job_for_owner,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound("Scheduled job not found.".into()))?;
            if expected_updated_at.is_some_and(|expected| expected != existing.updated_at) {
                return Err(StoreError::Conflict(
                    "The job changed. Open it again before saving.".into(),
                ));
            }
            if existing.settings.schedule.run_at().is_none()
                && settings.schedule.run_at().is_none()
                && existing.settings.schedule.cron == settings.schedule.cron
                && existing.settings.schedule.time_zone == settings.schedule.time_zone
                && existing.settings.enabled == settings.enabled
            {
                next_at = existing.next_at;
            }
            updated_at = updated_at.max(existing.updated_at.saturating_add(1));
            tx.execute(
                "UPDATE scheduled_jobs SET enabled = ?3, next_at = ?4, settings_json = ?5, updated_at = ?6
                 WHERE project_id = ?1 AND id = ?2",
                params![project_id, id, settings.enabled, next_at.timestamp(), serde_json::to_string(&settings)?, updated_at],
            )?;
            if !settings.enabled
                && (existing.settings.enabled || settings.schedule.run_at().is_none())
            {
                tx.execute(
                    "UPDATE scheduled_job_runs SET status = 'cancelled', detail = 'The job was disabled.', finished_at = ?2
                     WHERE job_id = ?1 AND status IN ('queued', 'waiting_for_quota')",
                    params![id, now.timestamp()],
                )?;
            }
            id.to_owned()
        } else {
            if follow_up.is_some()
                && let ScheduledJobTarget::FollowUp {
                    session_id, handle, ..
                } = &settings.target
            {
                let pending: u32 = tx.query_row(
                    "SELECT COUNT(*) FROM scheduled_jobs j
                     WHERE j.project_id = ?1
                       AND (j.enabled = 1 OR EXISTS (
                           SELECT 1 FROM scheduled_job_runs r WHERE r.job_id = j.id
                           AND r.status IN ('queued', 'waiting_for_quota', 'running')
                       ))
                       AND CASE WHEN json_valid(j.settings_json) THEN
                           json_extract(j.settings_json, '$.target.kind') = 'follow_up'
                           AND json_extract(j.settings_json, '$.target.session_id') = ?2
                           AND json_extract(j.settings_json, '$.target.handle') = ?3
                       END",
                    params![project_id, session_id, handle],
                    |row| row.get(0),
                )?;
                if pending >= 3 {
                    return Err(StoreError::Conflict(
                        "You already have three pending follow-ups in this chat.".into(),
                    ));
                }
            }
            let id = format!("scheduled_{}", uuid::Uuid::new_v4().simple());
            tx.execute(
                "INSERT INTO scheduled_jobs(id, project_id, enabled, next_at, settings_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, project_id, settings.enabled, next_at.timestamp(), serde_json::to_string(&settings)?, updated_at],
            )?;
            id
        };
        let next = follow_up
            .as_deref()
            .map(|request| request.spend_hop(&tx))
            .transpose()?;
        tx.commit()?;
        if let (Some(request), Some(next)) = (follow_up, next) {
            *request = next;
        }
        Ok(ScheduledJob {
            id,
            project_id: project_id.into(),
            settings,
            next_at,
            updated_at,
            problem: None,
        })
    }

    pub fn get_scheduled_job(
        &self,
        project_id: &str,
        id: &str,
    ) -> Result<ScheduledJob, StoreError> {
        self.conn()?
            .query_row(
                "SELECT id, project_id, next_at, settings_json, updated_at, enabled FROM scheduled_jobs
             WHERE project_id = ?1 AND id = ?2",
                params![project_id, id],
                read_job_for_owner,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("Scheduled job not found.".into()))
    }

    pub fn scheduled_jobs(&self, project_id: &str) -> Result<Vec<ScheduledJob>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare("SELECT id, project_id, next_at, settings_json, updated_at, enabled FROM scheduled_jobs WHERE project_id = ?1 ORDER BY rowid")?;
        Ok(query
            .query_map([project_id], read_job_for_owner)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn scheduled_job_runs(
        &self,
        project_id: &str,
        job_id: &str,
    ) -> Result<Vec<ScheduledJobRun>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT r.id, r.job_id, r.session_id, r.scheduled_at, r.started_at, r.status, r.detail, r.finished_at
             FROM scheduled_job_runs r JOIN scheduled_jobs j ON j.id = r.job_id
             WHERE j.project_id = ?1 AND j.id = ?2 ORDER BY CASE WHEN r.status IN ('queued', 'waiting_for_quota', 'running', 'needs_review')
                           THEN 0 ELSE 1 END, r.scheduled_at DESC LIMIT 100",
        )?;
        Ok(query
            .query_map(params![project_id, job_id], read_run)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_scheduled_job(&self, project_id: &str, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM scheduled_jobs WHERE project_id = ?1 AND id = ?2 AND NOT EXISTS (
                SELECT 1 FROM scheduled_job_runs WHERE job_id = ?2 AND status IN ('running', 'needs_review')
            )", params![project_id, id])?;
        if deleted == 0 {
            return Err(StoreError::Conflict(
                "Wait for the active run or review it before deleting the job.".into(),
            ));
        }
        Ok(())
    }

    pub fn enqueue_manual_job_run(
        &self,
        project: &str,
        job: &str,
        now: DateTime<Utc>,
    ) -> Result<ScheduledJobRun, StoreError> {
        self.enqueue_manual_job_run_if_current(project, job, now, None)
    }

    pub fn enqueue_manual_job_run_if_current(
        &self,
        project: &str,
        job: &str,
        now: DateTime<Utc>,
        expected_updated_at: Option<i64>,
    ) -> Result<ScheduledJobRun, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (settings, updated_at): (String, i64) = tx.query_row(
            "SELECT settings_json, updated_at FROM scheduled_jobs WHERE project_id = ?1 AND id = ?2",
            params![project, job], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or_else(|| StoreError::NotFound("No such scheduled job.".into()))?;
        if expected_updated_at.is_some_and(|expected| expected != updated_at) {
            return Err(StoreError::Conflict(
                "The job changed after this run was requested.".into(),
            ));
        }
        let parsed: ScheduledJobSettings = serde_json::from_str(&settings).map_err(|_| {
            StoreError::Validation("Repair this job’s settings before running it.".into())
        })?;
        if parsed.schedule.run_at().is_some() {
            return Err(StoreError::Validation(
                "Edit the date and time to reschedule a one-off job.".into(),
            ));
        }
        parsed
            .schedule
            .next_after(now)
            .map_err(|error| StoreError::Validation(error.to_string()))?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_job_runs WHERE job_id = ?1
             AND status IN ('queued', 'waiting_for_quota', 'running', 'needs_review'))",
            [job],
            |row| row.get(0),
        )? {
            return Err(StoreError::Conflict(
                "This job has an active run or a run awaiting review.".into(),
            ));
        }
        let id = format!("run_{}", uuid::Uuid::new_v4().simple());
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO scheduled_job_runs (id, job_id, scheduled_at, status, manual, manual_settings_json)
             VALUES (?1, ?2, ?3, 'queued', 1, ?4)",
            params![id, job, now.timestamp(), settings],
        )?;
        if inserted == 0 {
            return Err(StoreError::Conflict(
                "This job already started a manual run in the current second. Retry shortly."
                    .into(),
            ));
        }
        let run = tx.query_row(
            "SELECT id, job_id, session_id, scheduled_at, started_at, status, detail, finished_at
             FROM scheduled_job_runs WHERE id = ?1",
            [&id],
            read_run,
        )?;
        tx.commit()?;
        Ok(run)
    }

    pub fn cancel_scheduled_run(
        &self,
        project: &str,
        job: &str,
        id: &str,
    ) -> Result<(ScheduledJobRun, bool), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (run, follow_up) = tx.query_row(
            "SELECT r.id, r.job_id, r.session_id, r.scheduled_at, r.started_at, r.status, r.detail, r.finished_at,
                    r.manual_settings_json
             FROM scheduled_job_runs r JOIN scheduled_jobs j ON j.id = r.job_id
             WHERE r.id = ?1 AND j.id = ?2 AND j.project_id = ?3",
            params![id, job, project], |row| {
                let follow_up = row.get::<_, Option<String>>(8)?
                    .and_then(|snapshot| serde_json::from_str::<ScheduledJobSettings>(&snapshot).ok())
                    .is_some_and(|settings| matches!(settings.target, ScheduledJobTarget::FollowUp { .. }));
                Ok((read_run(row)?, follow_up))
            },
        ).optional()?.ok_or_else(|| StoreError::NotFound("No such scheduled run.".into()))?;
        match run.status {
            JobRunStatus::Cancelled => return Ok((run, follow_up)),
            JobRunStatus::Queued | JobRunStatus::WaitingForQuota | JobRunStatus::Running => {}
            _ => return Err(StoreError::Conflict("This run has already ended.".into())),
        }
        let detail = "Cancelled by the owner.";
        tx.execute(
            "UPDATE scheduled_job_runs SET status = 'cancelled', detail = ?2, finished_at = unixepoch() WHERE id = ?1",
            params![id, detail],
        )?;
        tx.commit()?;
        Ok((
            ScheduledJobRun {
                status: JobRunStatus::Cancelled,
                finished_at: Some(Utc::now()),
                detail: Some(detail.into()),
                ..run
            },
            follow_up,
        ))
    }

    pub fn scheduled_run_is_running(&self, id: &str) -> Result<bool, StoreError> {
        self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_job_runs WHERE id = ?1 AND status = 'running')",
            [id], |row| row.get(0),
        ).map_err(Into::into)
    }

    pub fn link_scheduled_run_session(&self, id: &str, session: &str) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE scheduled_job_runs SET session_id = ?2 WHERE id = ?1 AND status IN ('running', 'cancelled')",
            params![id, session],
        )?;
        Ok(())
    }

    pub fn record_scheduled_review_detail(&self, id: &str, detail: &str) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE scheduled_job_runs SET detail = ?2 WHERE id = ?1 AND status IN ('needs_review', 'completed')",
            params![id, detail],
        )?;
        Ok(())
    }

    pub fn runnable_jobs(&self) -> Result<Vec<(ScheduledJob, String)>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT j.id, j.project_id, j.next_at, COALESCE(r.manual_settings_json, j.settings_json), j.updated_at, r.id
             FROM scheduled_jobs j JOIN scheduled_job_runs r ON r.job_id = j.id
             WHERE (j.enabled = 1 OR r.manual_settings_json IS NOT NULL) AND r.status IN ('queued', 'waiting_for_quota')
             ORDER BY r.scheduled_at",
        )?;
        let mut rows = query.query([])?;
        let mut runnable = Vec::new();
        while let Some(row) = rows.next()? {
            if let Ok(job) = read_job(row) {
                runnable.push((job, row.get(5)?));
            }
        }
        Ok(runnable)
    }

    pub fn claim_scheduled_run(
        &self,
        id: &str,
        settings: &ScheduledJobSettings,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let saved: Option<String> = tx.query_row(
            "SELECT COALESCE(r.manual_settings_json, j.settings_json) FROM scheduled_job_runs r
             JOIN scheduled_jobs j ON r.job_id = j.id WHERE r.id = ?1 AND (j.enabled = 1 OR r.manual_settings_json IS NOT NULL)",
            [id], |row| row.get(0),
        ).optional()?;
        if saved
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .as_ref()
            != Some(settings)
        {
            return Ok(false);
        }
        let claimed = tx.execute(
            "UPDATE scheduled_job_runs SET status = 'running', started_at = ?2, detail = NULL
             WHERE id = ?1 AND status IN ('queued', 'waiting_for_quota')",
            params![id, now.timestamp()],
        )? == 1;
        tx.commit()?;
        Ok(claimed)
    }

    pub fn update_scheduled_run(
        &self,
        id: &str,
        status: JobRunStatus,
        session_id: Option<&str>,
        detail: Option<&str>,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE scheduled_job_runs SET status = ?2, session_id = COALESCE(?3, session_id), detail = ?4,
                 finished_at = CASE WHEN ?2 IN ('queued', 'waiting_for_quota', 'running') THEN NULL ELSE unixepoch() END
             WHERE id = ?1 AND status IN ('queued', 'waiting_for_quota', 'running')",
            params![id, status.as_str(), session_id, detail],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn review_scheduled_run(
        &self,
        project: &str,
        job: &str,
        run: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn()?.execute(
            "UPDATE scheduled_job_runs SET status = 'completed' WHERE id = ?1 AND job_id = ?2
             AND status = 'needs_review' AND EXISTS (SELECT 1 FROM scheduled_jobs WHERE id = ?2 AND project_id = ?3)",
            params![run, job, project],
        )?;
        if changed != 1 {
            return Err(StoreError::Conflict(
                "This job run is not awaiting review.".into(),
            ));
        }
        Ok(())
    }

    pub fn recover_scheduled_runs(&self) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE scheduled_job_runs SET status = 'failed', finished_at = unixepoch(), detail = 'The backend restarted while this run was in progress.'
             WHERE status = 'running'",
            [],
        )?;
        Ok(())
    }

    /// Schedule one current occurrence per job, even if several were missed.
    /// The next occurrence and the overlap decision commit with the run row.
    pub fn enqueue_due_jobs(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut skipped = Vec::new();
        let pending = {
            let mut query = tx.prepare(
                "SELECT j.id, j.project_id, r.id, r.scheduled_at, COALESCE(r.manual_settings_json, j.settings_json), j.enabled, r.manual_settings_json IS NOT NULL
                 FROM scheduled_job_runs r JOIN scheduled_jobs j ON r.job_id = j.id
                 WHERE r.status IN ('queued', 'waiting_for_quota')",
            )?;
            query
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        timestamp(row.get(3)?, 3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, bool>(5)?,
                        row.get::<_, bool>(6)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (job, project, run, scheduled_at, json, enabled, snapshot) in pending {
            let settings = serde_json::from_str::<ScheduledJobSettings>(&json);
            let (status, detail) = match settings {
                Err(_) => ("failed", "The job settings could not be read."),
                Ok(_) if !enabled && !snapshot => ("cancelled", "The job was disabled."),
                Ok(settings) if settings.schedule.catch_up_expired(scheduled_at, now) => (
                    "skipped",
                    "Missed the catch-up window while waiting to run.",
                ),
                _ => continue,
            };
            tx.execute(
                    "UPDATE scheduled_job_runs SET status = ?2, detail = ?3, finished_at = ?4 WHERE id = ?1",
                    params![run, status, detail, now.timestamp()],
                )?;
            if status == "skipped" {
                skipped.push((project, job));
            }
        }
        let due = {
            let mut query = tx.prepare(
                "SELECT id, project_id, next_at, settings_json, updated_at FROM scheduled_jobs
                 WHERE enabled = 1 AND next_at <= ?1 ORDER BY next_at LIMIT 100",
            )?;
            query
                .query_map([now.timestamp()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(2)?,
                        read_job(row),
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (id, next_at, job) in due {
            let scheduled = job
                .as_ref()
                .ok()
                .and_then(|job| job.settings.schedule.due(job.next_at, now).ok().flatten());
            let (Ok(job), Some(occurrence)) = (job, scheduled) else {
                tx.execute("UPDATE scheduled_jobs SET enabled = 0 WHERE id = ?1", [&id])?;
                tx.execute(
                    "INSERT INTO scheduled_job_runs(id, job_id, scheduled_at, status, detail, finished_at)
                     VALUES (?1, ?2, ?3, 'failed', 'The job was disabled because its saved schedule or settings could not be read.', ?4)
                     ON CONFLICT(job_id, scheduled_at, manual) DO UPDATE SET detail = excluded.detail",
                    params![format!("run_{}", uuid::Uuid::new_v4().simple()), id, next_at, now.timestamp()],
                )?;
                continue;
            };
            let previous: Option<String> = tx.query_row(
                "SELECT id FROM scheduled_job_runs WHERE job_id = ?1 AND status IN ('queued', 'waiting_for_quota', 'running', 'needs_review') LIMIT 1",
                [&job.id], |row| row.get(0),
            ).optional()?;
            let detail = if occurrence.too_late {
                Some("Missed the catch-up window.")
            } else if previous.is_some() {
                Some("The previous run is active or awaiting review.")
            } else {
                None
            };
            let status = if detail.is_some() {
                JobRunStatus::Skipped
            } else {
                JobRunStatus::Queued
            };
            // Snapshot a one-off's settings so the queued run remains runnable
            // even though the schedule is consumed in this same transaction.
            let snapshot = if occurrence.next_at.is_none() && status == JobRunStatus::Queued {
                Some(serde_json::to_string(&job.settings)?)
            } else {
                None
            };
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO scheduled_job_runs(id, job_id, scheduled_at, status, detail, manual_settings_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    format!("run_{}", uuid::Uuid::new_v4().simple()),
                    job.id,
                    occurrence.scheduled_at.timestamp(),
                    status.as_str(),
                    detail,
                    snapshot
                ],
            )?;
            if inserted == 1 && detail.is_some() {
                skipped.push((job.project_id, job.id.clone()));
            }
            if let Some(next_at) = occurrence.next_at {
                tx.execute(
                    "UPDATE scheduled_jobs SET next_at = ?2 WHERE id = ?1",
                    params![job.id, next_at.timestamp()],
                )?;
            } else {
                tx.execute(
                    "UPDATE scheduled_jobs SET enabled = 0, updated_at = MAX(updated_at + 1, ?2) WHERE id = ?1",
                    params![job.id, now.timestamp_millis()],
                )?;
            }
        }
        tx.commit()?;
        Ok(skipped)
    }
}

fn timestamp(seconds: i64, column: usize) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| rusqlite::Error::IntegralValueOutOfRange(column, seconds))
}

fn read_job(row: &Row<'_>) -> rusqlite::Result<ScheduledJob> {
    let settings_json = row.get::<_, String>(3)?;
    let settings = serde_json::from_str(&settings_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(ScheduledJob {
        id: row.get(0)?,
        project_id: row.get(1)?,
        next_at: timestamp(row.get(2)?, 2)?,
        settings,
        updated_at: row.get(4)?,
        problem: None,
    })
}

fn read_job_for_owner(row: &Row<'_>) -> rusqlite::Result<ScheduledJob> {
    let enabled: bool = row.get(5)?;
    let mut job = match read_job(row) {
        Ok(job) => job,
        Err(rusqlite::Error::FromSqlConversionFailure(..)) => ScheduledJob {
            id: row.get(0)?, project_id: row.get(1)?, next_at: timestamp(row.get(2)?, 2)?, updated_at: row.get(4)?,
            settings: serde_json::from_value(serde_json::json!({
                "title": "Unreadable job", "instruction": "", "enabled": false,
                "schedule": {"cron": "0 9 * * *", "time_zone": "UTC"}, "target": {"kind": "orchestrator"}
            })).expect("the recovery job settings use the current schema"),
            problem: Some("Saved job settings are unreadable. Edit or delete this job.".into()),
        },
        Err(error) => return Err(error),
    };
    job.settings.enabled = enabled && job.problem.is_none();
    Ok(job)
}

fn read_run(row: &Row<'_>) -> rusqlite::Result<ScheduledJobRun> {
    let value: String = row.get(5)?;
    let status = serde_json::from_value(serde_json::Value::String(value)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(ScheduledJobRun {
        id: row.get(0)?,
        job_id: row.get(1)?,
        session_id: row.get(2)?,
        scheduled_at: timestamp(row.get(3)?, 3)?,
        started_at: row
            .get::<_, Option<i64>>(4)?
            .map(|seconds| timestamp(seconds, 4))
            .transpose()?,
        status,
        detail: row.get(6)?,
        finished_at: row
            .get::<_, Option<i64>>(7)?
            .map(|seconds| timestamp(seconds, 7))
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use mh_core::job_schedule::{JobSchedule, ScheduledJobTarget};

    fn job_settings(title: &str, catch_up_minutes: u32) -> ScheduledJobSettings {
        ScheduledJobSettings {
            title: title.into(),
            instruction: "Check the project.".into(),
            enabled: true,
            schedule: JobSchedule {
                descriptor: None,
                cron: "* * * * *".into(),
                time_zone: "UTC".into(),
                catch_up_minutes,
            },
            target: ScheduledJobTarget::Orchestrator,
            approval_timeout_minutes: 480,
            max_run_minutes: 120,
            quota_reserve_percent: Default::default(),
            draft_pull_request: false,
            fetch_and_fast_forward: false,
        }
    }

    #[test]
    fn one_off_run_survives_restart_and_consumes_its_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.sqlite");
        let store = Store::open(&path).unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let run_at = now + TimeDelta::minutes(20);
        let mut settings = job_settings("Follow up", 360);
        settings.schedule = serde_json::from_value(serde_json::json!({
            "descriptor": { "frequency": "once", "run_at": run_at, "time_zone": "UTC" }
        }))
        .unwrap();
        let job = store
            .save_scheduled_job(&project.id, None, settings, now)
            .unwrap();
        store.enqueue_due_jobs(run_at).unwrap();
        drop(store);

        let store = Store::open(&path).unwrap();
        store.recover_scheduled_runs().unwrap();
        store
            .enqueue_due_jobs(run_at + TimeDelta::minutes(1))
            .unwrap();
        let (saved, run_id) = store.runnable_jobs().unwrap().pop().unwrap();
        assert!(
            store
                .claim_scheduled_run(&run_id, &saved.settings, run_at)
                .unwrap()
        );
        assert!(
            !store
                .claim_scheduled_run(&run_id, &saved.settings, run_at)
                .unwrap()
        );
        assert!(
            !store
                .get_scheduled_job(&project.id, &job.id)
                .unwrap()
                .settings
                .enabled
        );
        assert_eq!(
            store
                .scheduled_job_runs(&project.id, &job.id)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn pending_follow_up_limit_includes_consumed_schedules_with_queued_runs() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let run_at = now + TimeDelta::minutes(20);
        let mut settings = job_settings("Follow up", 360);
        settings.schedule = serde_json::from_value(serde_json::json!({
            "descriptor": { "frequency": "once", "run_at": run_at, "time_zone": "UTC" }
        }))
        .unwrap();
        settings.target = ScheduledJobTarget::FollowUp {
            session_id: "chat".into(),
            handle: "codex".into(),
            adapter_id: "codex".into(),
            access: Vec::new(),
            remaining_hops: Some(5),
        };
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('chat','Chat',1,2)",
                [],
            )
            .unwrap();
        let mut request = store
            .open_request("chat", "follow", crate::RequestBudget::new(4))
            .unwrap();
        for _ in 0..3 {
            store
                .save_self_follow_up(&mut request, &project.id, settings.clone(), now)
                .unwrap();
        }
        store.enqueue_due_jobs(run_at).unwrap();
        settings.schedule.descriptor.as_mut().unwrap().run_at =
            Some(run_at + TimeDelta::minutes(20));
        assert!(matches!(
            store.save_self_follow_up(&mut request, &project.id, settings.clone(), run_at),
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(request.budget.hops_used, 3);
        let (job, id) = store.runnable_jobs().unwrap().pop().unwrap();
        store
            .cancel_scheduled_run(&project.id, &job.id, &id)
            .unwrap();
        assert!(
            store
                .save_self_follow_up(&mut request, &project.id, settings, run_at)
                .is_ok()
        );
    }

    #[test]
    fn overdue_quota_wait_expires_and_disabling_cancels_pending_runs() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let mut job = store
            .save_scheduled_job(&project.id, None, job_settings("Quota", 1), now)
            .unwrap();
        store.enqueue_due_jobs(job.next_at).unwrap();
        let old = store
            .scheduled_job_runs(&project.id, &job.id)
            .unwrap()
            .remove(0);
        store
            .update_scheduled_run(&old.id, JobRunStatus::WaitingForQuota, None, None)
            .unwrap();
        let next = job.next_at + TimeDelta::minutes(1);
        store.enqueue_due_jobs(next).unwrap();
        let runs = store.scheduled_job_runs(&project.id, &job.id).unwrap();
        assert_eq!(runs[0].status, JobRunStatus::Queued);
        assert_eq!(runs[1].status, JobRunStatus::Skipped);
        assert!(runs[1].finished_at.is_some());
        job.settings.enabled = false;
        let disabled = store
            .save_scheduled_job(&project.id, Some(&job.id), job.settings, next)
            .unwrap();
        assert!(store.runnable_jobs().unwrap().is_empty());
        assert_eq!(
            store.scheduled_job_runs(&project.id, &job.id).unwrap()[0].status,
            JobRunStatus::Cancelled
        );
        let mut enabled = disabled.settings;
        enabled.enabled = true;
        store
            .save_scheduled_job(&project.id, Some(&job.id), enabled, next)
            .unwrap();
        assert!(store.runnable_jobs().unwrap().is_empty());
    }

    #[test]
    fn one_invalid_job_does_not_block_other_jobs_or_legacy_claims() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let bad = store
            .save_scheduled_job(&project.id, None, job_settings("Broken", 360), now)
            .unwrap();
        let good = store
            .save_scheduled_job(&project.id, None, job_settings("Healthy", 360), now)
            .unwrap();
        {
            let conn = store.conn().unwrap();
            conn.execute("UPDATE scheduled_jobs SET settings_json = json_set(settings_json, '$.schedule.time_zone', 'No/Such_Zone') WHERE id = ?1", [&bad.id]).unwrap();
            conn.execute("UPDATE scheduled_jobs SET settings_json = json_remove(settings_json, '$.max_run_minutes') WHERE id = ?1", [&good.id]).unwrap();
        }
        store.enqueue_due_jobs(good.next_at).unwrap();
        assert!(
            !store
                .get_scheduled_job(&project.id, &bad.id)
                .unwrap()
                .settings
                .enabled
        );
        assert_eq!(
            store.scheduled_job_runs(&project.id, &bad.id).unwrap()[0].status,
            JobRunStatus::Failed
        );
        let (job, run) = store.runnable_jobs().unwrap().pop().unwrap();
        assert_eq!(job.id, good.id);
        assert_eq!(job.settings.max_run_minutes, 120);
        assert!(store.claim_scheduled_run(&run, &job.settings, now).unwrap());
    }

    #[test]
    fn corrupt_settings_stay_visible_and_can_be_repaired() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let job = store
            .save_scheduled_job(&project.id, None, job_settings("Broken", 360), now)
            .unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "UPDATE scheduled_jobs SET settings_json = 'invalid' WHERE id = ?1",
                [&job.id],
            )
            .unwrap();
        store.enqueue_due_jobs(job.next_at).unwrap();
        let broken = store.scheduled_jobs(&project.id).unwrap().pop().unwrap();
        assert!(broken.problem.is_some());
        assert!(!broken.settings.enabled);
        assert!(
            store
                .enqueue_manual_job_run(&project.id, &job.id, now)
                .is_err()
        );
        let repaired = store
            .save_scheduled_job(
                &project.id,
                Some(&job.id),
                job_settings("Repaired", 360),
                now,
            )
            .unwrap();
        assert!(repaired.problem.is_none());
        assert!(repaired.settings.enabled);
    }

    #[test]
    fn repeated_due_checks_respect_a_busy_previous_run() {
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("Scheduled", "/scheduled", true)
            .unwrap();
        let now = DateTime::from_timestamp(1_797_000_000, 0).unwrap();
        let job = store
            .save_scheduled_job(
                &project.id,
                None,
                ScheduledJobSettings {
                    title: "Test".into(),
                    instruction: "Check the project.".into(),
                    enabled: true,
                    schedule: JobSchedule {
                        descriptor: None,
                        cron: "* * * * *".into(),
                        time_zone: "UTC".into(),
                        catch_up_minutes: 360,
                    },
                    target: ScheduledJobTarget::Orchestrator,
                    approval_timeout_minutes: 480,
                    max_run_minutes: 120,
                    quota_reserve_percent: Default::default(),
                    draft_pull_request: false,
                    fetch_and_fast_forward: false,
                },
                now,
            )
            .unwrap();
        store.enqueue_due_jobs(job.next_at).unwrap();
        store.enqueue_due_jobs(job.next_at).unwrap();
        store
            .enqueue_due_jobs(job.next_at + TimeDelta::minutes(1))
            .unwrap();
        let runs = store.scheduled_job_runs(&project.id, &job.id).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].status, JobRunStatus::Queued);
        assert_eq!(runs[1].status, JobRunStatus::Skipped);
        let mut changed = job.settings.clone();
        changed.quota_reserve_percent.insert("codex".into(), 40);
        store
            .save_scheduled_job(&project.id, Some(&job.id), changed.clone(), now)
            .unwrap();
        assert!(
            !store
                .claim_scheduled_run(&runs[0].id, &job.settings, now)
                .unwrap()
        );
        assert!(
            store
                .claim_scheduled_run(&runs[0].id, &changed, now)
                .unwrap()
        );
        store
            .update_scheduled_run(&runs[0].id, JobRunStatus::NeedsReview, None, None)
            .unwrap();
        {
            let conn = store.conn().unwrap();
            for index in 0..120 {
                conn.execute(
                    "INSERT INTO scheduled_job_runs(id,job_id,scheduled_at,status) VALUES (?1,?2,?3,'skipped')",
                    params![format!("skip_{index}"), job.id, now.timestamp() + 100_000 + index],
                ).unwrap();
            }
        }
        assert_eq!(
            store.scheduled_job_runs(&project.id, &job.id).unwrap()[0].id,
            runs[0].id
        );
    }
}
