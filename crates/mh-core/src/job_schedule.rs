use std::str::FromStr as _;

use chrono::{DateTime, TimeDelta, Utc};
use chrono_tz::Tz;
use croner::Cron;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobSchedule {
    pub cron: String,
    pub time_zone: String,
    #[serde(default = "default_catch_up")]
    pub catch_up_minutes: u32,
}

fn default_catch_up() -> u32 {
    6 * 60
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum JobScheduleError {
    #[error("Use a valid five-field cron expression (minute, hour, day, month, weekday).")]
    Cron,
    #[error("Select an IANA time zone, such as Asia/Singapore.")]
    TimeZone,
    #[error("Catch-up must be between 0 and 1440 minutes.")]
    CatchUp,
    #[error("The schedule has no supported occurrence.")]
    NoOccurrence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueOccurrence {
    pub scheduled_at: DateTime<Utc>,
    pub next_at: DateTime<Utc>,
    pub too_late: bool,
}

impl JobSchedule {
    fn parsed(&self) -> Result<(Cron, Tz), JobScheduleError> {
        if self.cron.len() > 120 || self.cron.split_whitespace().count() != 5 {
            return Err(JobScheduleError::Cron);
        }
        if self.catch_up_minutes > 24 * 60 {
            return Err(JobScheduleError::CatchUp);
        }
        let pattern = Cron::from_str(&self.cron).map_err(|_| JobScheduleError::Cron)?;
        let time_zone = self
            .time_zone
            .parse::<Tz>()
            .map_err(|_| JobScheduleError::TimeZone)?;
        Ok((pattern, time_zone))
    }

    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>, JobScheduleError> {
        let (pattern, zone) = self.parsed()?;
        pattern
            .find_next_occurrence(&after.with_timezone(&zone), false)
            .map(|time| time.to_utc())
            .map_err(|_| JobScheduleError::NoOccurrence)
    }

    /// Returns only the latest due occurrence. Persist its following occurrence
    /// together with the run so a restart neither duplicates nor replays old work.
    pub fn due(
        &self,
        next_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<DueOccurrence>, JobScheduleError> {
        if next_at > now {
            return Ok(None);
        }
        let (pattern, zone) = self.parsed()?;
        let now_zoned = now.with_timezone(&zone);
        let latest = pattern
            .find_previous_occurrence(&now_zoned, true)
            .map(|time| time.to_utc())
            .map_err(|_| JobScheduleError::NoOccurrence)?;
        let next_at = pattern
            .find_next_occurrence(&now_zoned, false)
            .map(|time| time.to_utc())
            .map_err(|_| JobScheduleError::NoOccurrence)?;
        let grace = TimeDelta::minutes(i64::from(self.catch_up_minutes)).max(TimeDelta::minutes(1));
        Ok(Some(DueOccurrence {
            scheduled_at: latest,
            next_at,
            too_late: now - latest >= grace,
        }))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledJobSettings {
    pub title: String,
    pub instruction: String,
    pub schedule: JobSchedule,
    pub enabled: bool,
    pub target: ScheduledJobTarget,
    #[serde(default = "default_approval_timeout")]
    pub approval_timeout_minutes: u32,
    #[serde(default)]
    pub quota_reserve_percent: std::collections::BTreeMap<String, u8>,
    #[serde(default)]
    pub fetch_and_fast_forward: bool,
    #[serde(default)]
    pub draft_pull_request: bool,
}

fn default_approval_timeout() -> u32 {
    8 * 60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduledJobTarget {
    Orchestrator,
    Persona { handle: String },
    Adapter { adapter_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledJob {
    pub id: String,
    pub project_id: String,
    pub settings: ScheduledJobSettings,
    pub next_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobRunStatus {
    Queued,
    WaitingForQuota,
    Running,
    NeedsReview,
    Completed,
    Failed,
    TimedOut,
    Cancelled,
    Skipped,
}

impl JobRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::WaitingForQuota => "waiting_for_quota",
            Self::Running => "running",
            Self::NeedsReview => "needs_review",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledJobRun {
    pub id: String,
    pub job_id: String,
    pub session_id: Option<String>,
    pub scheduled_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub status: JobRunStatus,
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn schedules_the_same_local_hour_on_both_sides_of_daylight_saving() {
        let schedule = JobSchedule {
            cron: "0 9 * * MON".into(),
            time_zone: "America/New_York".into(),
            catch_up_minutes: 360,
        };
        let march = Utc.with_ymd_and_hms(2026, 3, 2, 13, 0, 0).unwrap();
        let next = schedule.next_after(march).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 3, 2, 14, 0, 0).unwrap());
        assert_eq!(
            schedule.next_after(next).unwrap(),
            Utc.with_ymd_and_hms(2026, 3, 9, 13, 0, 0).unwrap()
        );
    }

    #[test]
    fn catches_up_the_latest_occurrence_once_and_detects_an_expired_run() {
        let schedule = JobSchedule {
            cron: "0 3 * * *".into(),
            time_zone: "UTC".into(),
            catch_up_minutes: 360,
        };
        let old = Utc.with_ymd_and_hms(2026, 12, 1, 3, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 8, 7, 0, 0).unwrap();
        let due = schedule.due(old, now).unwrap().unwrap();
        assert_eq!(
            due.scheduled_at,
            Utc.with_ymd_and_hms(2026, 12, 8, 3, 0, 0).unwrap()
        );
        assert!(!due.too_late);
        assert!(schedule.due(due.next_at, now).unwrap().is_none());
        assert!(
            schedule
                .due(old, now + TimeDelta::hours(3))
                .unwrap()
                .unwrap()
                .too_late
        );
    }

    #[test]
    fn rejects_unsupported_schedules_and_zones() {
        let mut schedule = JobSchedule {
            cron: "0 0 9 * * MON".into(),
            time_zone: "UTC".into(),
            catch_up_minutes: 360,
        };
        assert_eq!(schedule.parsed().unwrap_err(), JobScheduleError::Cron);
        schedule.cron = "0 9 * * MON".into();
        schedule.time_zone = "Unsupported/Zone".into();
        assert_eq!(schedule.parsed().unwrap_err(), JobScheduleError::TimeZone);
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobEventKind {
    NeedsReview,
    NeedsApproval,
    Failed,
    Skipped,
}
