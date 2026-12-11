mod descriptor;
pub use descriptor::{Frequency, LastDay, MonthDay, ScheduleDescriptor, Weekday};

use std::str::FromStr as _;

use chrono::{DateTime, TimeDelta, Utc};
use chrono_tz::Tz;
use croner::Cron;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobSchedule {
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<ScheduleDescriptor>,
    #[serde(default = "default_catch_up")]
    pub catch_up_minutes: u32,
}

fn default_catch_up() -> u32 {
    6 * 60
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum JobScheduleError {
    #[error("Choose a supported frequency, time, and days for the job.")]
    Descriptor,
    #[error("Use a valid five-field cron expression (minute, hour, day, month, weekday).")]
    Cron,
    #[error("Select an IANA time zone, such as Asia/Singapore.")]
    TimeZone,
    #[error("Catch-up must be between 0 and 1440 minutes.")]
    CatchUp,
    #[error("The schedule has no supported occurrence.")]
    NoOccurrence,
    #[error("Choose a future date and time for a one-off job.")]
    FutureRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueOccurrence {
    pub scheduled_at: DateTime<Utc>,
    pub next_at: Option<DateTime<Utc>>,
    pub too_late: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchedulePreview {
    pub cron: String,
    pub description: String,
    pub next_runs: Vec<DateTime<Utc>>,
    pub descriptor: Option<ScheduleDescriptor>,
}

impl JobSchedule {
    pub fn normalize(&mut self) -> Result<(), JobScheduleError> {
        if let Some(descriptor) = self.descriptor.as_mut()
            && descriptor.frequency == Frequency::Once
        {
            if !self.cron.trim().is_empty() {
                return Err(JobScheduleError::Descriptor);
            }
            let run_at = descriptor.run_at.ok_or(JobScheduleError::FutureRun)?;
            // The scheduler stores occurrences at second resolution. Round up
            // so an explicit timestamp is never fired ahead of its deadline.
            descriptor.run_at = Some(
                DateTime::from_timestamp(
                    run_at.timestamp() + i64::from(run_at.timestamp_subsec_nanos() != 0),
                    0,
                )
                .ok_or(JobScheduleError::FutureRun)?,
            );
            if self.catch_up_minutes > 24 * 60 {
                return Err(JobScheduleError::CatchUp);
            }
            descriptor
                .time_zone
                .parse::<Tz>()
                .map_err(|_| JobScheduleError::TimeZone)?;
            self.time_zone.clone_from(&descriptor.time_zone);
            descriptor.time.clear();
            descriptor.days.clear();
            descriptor.day_of_month = None;
            return Ok(());
        }
        if self.cron.trim().is_empty() {
            let descriptor = self
                .descriptor
                .as_ref()
                .ok_or(JobScheduleError::Descriptor)?;
            self.cron = descriptor.to_cron()?;
            self.time_zone = descriptor.time_zone.clone();
        }
        self.cron = self.cron.split_whitespace().collect::<Vec<_>>().join(" ");
        self.parsed()?;
        self.descriptor = ScheduleDescriptor::from_cron(&self.cron, &self.time_zone);
        Ok(())
    }

    pub fn preview(&self, now: DateTime<Utc>) -> Result<SchedulePreview, JobScheduleError> {
        if let Some(run_at) = self.run_at() {
            return Ok(SchedulePreview {
                cron: String::new(),
                description: "Runs once".into(),
                next_runs: (run_at > now).then_some(run_at).into_iter().collect(),
                descriptor: self.descriptor.clone(),
            });
        }
        let (pattern, zone) = self.parsed()?;
        let first = pattern
            .find_next_occurrence(&now.with_timezone(&zone), false)
            .map_err(|_| JobScheduleError::NoOccurrence)?;
        let second = pattern
            .find_next_occurrence(&first, false)
            .map_err(|_| JobScheduleError::NoOccurrence)?;
        let third = pattern
            .find_next_occurrence(&second, false)
            .map_err(|_| JobScheduleError::NoOccurrence)?;
        let descriptor = ScheduleDescriptor::from_cron(&self.cron, &self.time_zone);
        let description = descriptor
            .as_ref()
            .map_or_else(|| "Custom schedule".into(), ScheduleDescriptor::description);
        Ok(SchedulePreview {
            cron: self.cron.clone(),
            description,
            next_runs: vec![first.to_utc(), second.to_utc(), third.to_utc()],
            descriptor,
        })
    }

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

    pub fn format_occurrence(&self, time: DateTime<Utc>) -> Result<String, JobScheduleError> {
        let zone = self
            .time_zone
            .parse::<Tz>()
            .map_err(|_| JobScheduleError::TimeZone)?;
        Ok(time
            .with_timezone(&zone)
            .format("%a %b %-d, %-I:%M %p")
            .to_string())
    }

    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>, JobScheduleError> {
        if let Some(run_at) = self.run_at() {
            return (run_at > after)
                .then_some(run_at)
                .ok_or(JobScheduleError::FutureRun);
        }
        let (pattern, zone) = self.parsed()?;
        pattern
            .find_next_occurrence(&after.with_timezone(&zone), false)
            .map(|time| time.to_utc())
            .map_err(|_| JobScheduleError::NoOccurrence)
    }

    pub fn run_at(&self) -> Option<DateTime<Utc>> {
        self.descriptor
            .as_ref()
            .filter(|descriptor| descriptor.frequency == Frequency::Once)
            .and_then(|descriptor| descriptor.run_at)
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
        if let Some(run_at) = self.run_at() {
            return Ok(Some(DueOccurrence {
                scheduled_at: run_at,
                next_at: None,
                too_late: self.catch_up_expired(run_at, now),
            }));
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
        Ok(Some(DueOccurrence {
            scheduled_at: latest,
            next_at: Some(next_at),
            too_late: self.catch_up_expired(latest, now),
        }))
    }

    pub fn catch_up_expired(&self, scheduled_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        now - scheduled_at >= TimeDelta::minutes(i64::from(self.catch_up_minutes.max(1)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScheduledJobSettings {
    pub title: String,
    pub instruction: String,
    pub schedule: JobSchedule,
    pub enabled: bool,
    pub target: ScheduledJobTarget,
    #[serde(default = "default_approval_timeout")]
    pub approval_timeout_minutes: u32,
    #[serde(default = "default_max_run_minutes")]
    pub max_run_minutes: u32,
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

fn default_max_run_minutes() -> u32 {
    120
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduledJobTarget {
    Orchestrator,
    Persona {
        handle: String,
    },
    Adapter {
        adapter_id: String,
    },
    MemoryTidy,
    FollowUp {
        session_id: String,
        handle: String,
        adapter_id: String,
        #[serde(default)]
        access: Vec<crate::AccessScopeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remaining_hops: Option<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledJob {
    pub id: String,
    pub project_id: String,
    pub settings: ScheduledJobSettings,
    pub next_at: DateTime<Utc>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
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
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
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
            descriptor: None,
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
            descriptor: None,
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
        assert!(schedule.due(due.next_at.unwrap(), now).unwrap().is_none());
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
            descriptor: None,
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
