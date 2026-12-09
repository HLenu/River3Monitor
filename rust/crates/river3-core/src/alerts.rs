//! Notification data, quiet hours, and effective battery thresholds.
use crate::grid::percent;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Outage,
    Recovery,
    LowBattery,
    Offline,
    Shutdown,
    Digest,
    Startup,
    Test,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    pub scope: String,
    pub kind: NoticeKind,
    pub level: NoticeLevel,
    pub title: String,
    pub body: String,
    pub urgent: bool,
}

const DAY_MINUTES: u16 = 24 * 60;
pub(crate) const DEFAULT_TIERS: [f64; 4] = [50.0, 30.0, 20.0, 10.0];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start_min: u16,
    pub end_min: u16,
}

fn minute_of_day(hour: u8, minute: u8) -> Option<u16> {
    (hour < 24 && minute < 60).then(|| u16::from(hour) * 60 + u16::from(minute))
}

fn parse_time(s: &str) -> Option<u16> {
    let (hour, minute) = s.trim().split_once(':')?;
    minute_of_day(hour.parse().ok()?, minute.parse().ok()?)
}

impl QuietHours {
    pub fn parse(spec: &str) -> Option<Self> {
        let (start, end) = spec.split_once('-')?;
        Some(Self {
            start_min: parse_time(start)?,
            end_min: parse_time(end)?,
        })
    }

    pub(crate) fn valid(self) -> bool {
        self.start_min < DAY_MINUTES && self.end_min < DAY_MINUTES
    }

    pub fn is_quiet(&self, local_hour: u8, local_minute: u8) -> bool {
        let Some(now) = minute_of_day(local_hour, local_minute) else {
            return false;
        };
        self.valid()
            && if self.start_min <= self.end_min {
                (self.start_min..self.end_min).contains(&now)
            } else {
                now >= self.start_min || now < self.end_min
            }
    }

    pub fn allows_notice(
        &self,
        notice: &Notice,
        soc: Option<f64>,
        min_soc: f64,
        local_hour: u8,
        local_minute: u8,
    ) -> bool {
        !self.is_quiet(local_hour, local_minute)
            || notice.kind == NoticeKind::Shutdown
            || (notice.kind == NoticeKind::Outage && notice.title.contains("停电"))
            || (matches!(notice.kind, NoticeKind::LowBattery | NoticeKind::Offline)
                && soc.is_some_and(|s| s <= min_soc))
    }
}

pub fn effective_tiers(configured: &[f64], floor: Option<f64>, auto_safe: bool) -> Vec<f64> {
    let configured = if configured.is_empty() {
        &DEFAULT_TIERS
    } else {
        configured
    };
    let mut tiers: Vec<_> = configured
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if auto_safe {
        if let Some(floor) = floor.filter(|f| percent(*f)) {
            if tiers.iter().any(|v| *v <= floor) {
                tiers.push((floor + 5.0).min(95.0));
            }
        }
    }
    tiers.sort_by(|a, b| b.total_cmp(a));
    tiers.dedup();
    tiers
}
