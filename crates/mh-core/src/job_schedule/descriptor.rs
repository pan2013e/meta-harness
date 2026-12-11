use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::JobScheduleError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    Once,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];
    const CRON: [&'static str; 7] = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
    const LABELS: [&'static str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];

    fn cron(self) -> &'static str {
        Self::CRON[self as usize]
    }

    fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }

    fn parse(day: &str) -> Option<Self> {
        Self::CRON
            .iter()
            .position(|name| name.eq_ignore_ascii_case(day))
            .map(|index| Self::ALL[index])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MonthDay {
    Number(u8),
    Last(LastDay),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LastDay {
    Last,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleDescriptor {
    pub frequency: Frequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub time: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Weekday>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_of_month: Option<MonthDay>,
    pub time_zone: String,
}

impl ScheduleDescriptor {
    pub(super) fn to_cron(&self) -> Result<String, JobScheduleError> {
        let (hour, minute) = parse_time(&self.time).ok_or(JobScheduleError::Descriptor)?;
        let month_day = match self.day_of_month {
            Some(MonthDay::Number(day @ 1..=28)) => day.to_string(),
            Some(MonthDay::Last(LastDay::Last)) => "L".into(),
            _ => "*".into(),
        };
        let days = self.canonical_days();
        match self.frequency {
            Frequency::Hourly => Ok(format!("{minute} * * * *")),
            Frequency::Daily => Ok(format!("{minute} {hour} * * *")),
            Frequency::Weekdays => Ok(format!("{minute} {hour} * * MON-FRI")),
            Frequency::Weekly if !days.is_empty() => {
                let days = days
                    .into_iter()
                    .map(Weekday::cron)
                    .collect::<Vec<_>>()
                    .join(",");
                Ok(format!("{minute} {hour} * * {days}"))
            }
            Frequency::Monthly if month_day != "*" => {
                Ok(format!("{minute} {hour} {month_day} * *"))
            }
            Frequency::Once | Frequency::Weekly | Frequency::Monthly => {
                Err(JobScheduleError::Descriptor)
            }
        }
    }

    pub(super) fn from_cron(cron: &str, time_zone: &str) -> Option<Self> {
        let fields: Vec<_> = cron.split_whitespace().collect();
        let [minute, hour, day, "*", weekday] = fields.as_slice() else {
            return None;
        };
        let minute = minute.parse::<u8>().ok().filter(|value| *value < 60)?;
        let mut days = Vec::new();
        let mut day_of_month = None;
        let (frequency, hour) = if *hour == "*" && *day == "*" && *weekday == "*" {
            (Frequency::Hourly, 0)
        } else {
            let hour = hour.parse::<u8>().ok().filter(|value| *value < 24)?;
            let frequency = match (*day, *weekday) {
                ("*", "*") => Frequency::Daily,
                ("*", rule) if rule.eq_ignore_ascii_case("MON-FRI") => Frequency::Weekdays,
                ("*", rule) => {
                    days = rule
                        .split(',')
                        .map(Weekday::parse)
                        .collect::<Option<Vec<_>>>()?;
                    Frequency::Weekly
                }
                ("L" | "l", "*") => {
                    day_of_month = Some(MonthDay::Last(LastDay::Last));
                    Frequency::Monthly
                }
                (day, "*") => {
                    let number = day.parse().ok().filter(|value| (1..=28).contains(value))?;
                    day_of_month = Some(MonthDay::Number(number));
                    Frequency::Monthly
                }
                _ => return None,
            };
            (frequency, hour)
        };
        days.sort_unstable();
        days.dedup();
        Some(Self {
            frequency,
            run_at: None,
            time: format!("{hour:02}:{minute:02}"),
            days,
            day_of_month,
            time_zone: time_zone.into(),
        })
    }

    pub fn description(&self) -> String {
        if self.frequency == Frequency::Once {
            return "Runs once".into();
        }
        let Some((hour, minute)) = parse_time(&self.time) else {
            return "Custom schedule".into();
        };
        let clock = format!(
            "{}:{minute:02} {}",
            if hour % 12 == 0 { 12 } else { hour % 12 },
            if hour < 12 { "AM" } else { "PM" }
        );
        match self.frequency {
            Frequency::Once => unreachable!("handled before parsing recurring time"),
            Frequency::Hourly => format!("Every hour at minute {minute:02}"),
            Frequency::Daily => format!("Every day at {clock}"),
            Frequency::Weekdays => format!("Every weekday at {clock}"),
            Frequency::Weekly => {
                let days = self
                    .canonical_days()
                    .into_iter()
                    .map(Weekday::label)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Every {days} at {clock}")
            }
            Frequency::Monthly => match self.day_of_month {
                Some(MonthDay::Number(day)) => format!("Every month on day {day} at {clock}"),
                Some(MonthDay::Last(_)) => format!("On the last day of each month at {clock}"),
                None => "Custom schedule".into(),
            },
        }
    }

    fn canonical_days(&self) -> Vec<Weekday> {
        let mut days = self.days.clone();
        days.sort_unstable();
        days.dedup();
        days
    }
}

fn parse_time(value: &str) -> Option<(u8, u8)> {
    let (hour, minute) = value.split_once(':')?;
    let hour = hour.parse::<u8>().ok().filter(|value| *value < 24)?;
    let minute = minute.parse::<u8>().ok().filter(|value| *value < 60)?;
    Some((hour, minute))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_patterns_round_trip_and_custom_patterns_stay_advanced() {
        let zone = "America/Los_Angeles";
        for cron in [
            "5 * * * *",
            "0 9 * * *",
            "30 9 * * MON-FRI",
            "0 9 * * MON,THU",
            "0 9 14 * *",
            "0 9 L * *",
        ] {
            let descriptor = ScheduleDescriptor::from_cron(cron, zone).unwrap();
            assert_eq!(descriptor.to_cron().unwrap(), cron);
        }
        assert!(ScheduleDescriptor::from_cron("*/5 9 * * *", zone).is_none());
        assert!(ScheduleDescriptor::from_cron("0 9 31 * *", zone).is_none());
    }
}
