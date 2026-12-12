//! Presentation-only freshness. A new IPC tick is not a new UPS sample.
use std::time::{Duration, Instant};

use river3_core::monitor::LiveSnapshot;
use river3_ipc::DaemonStatus;

#[derive(Default)]
pub struct LiveDisplay {
    seen: Option<Instant>,
    watermark: Option<u64>,
    needs_new_sample: bool,
    confirmed: u8,
}

impl LiveDisplay {
    fn budget(poll_seconds: u64) -> Duration {
        Duration::from_secs(poll_seconds.saturating_mul(3).max(15))
    }

    pub fn remaining(&self, now: Instant, poll_seconds: u64) -> Option<Duration> {
        self.age(now)
            .and_then(|age| Self::budget(poll_seconds).checked_sub(age))
    }

    pub fn confirmed(&self) -> u8 {
        self.confirmed
    }

    #[cfg(test)]
    pub fn observe(
        &mut self,
        previous: Option<&DaemonStatus>,
        status: &DaemonStatus,
        now: Instant,
        epoch: f64,
    ) {
        self.record(previous, status, now, epoch, 10);
    }

    pub fn record(
        &mut self,
        previous: Option<&DaemonStatus>,
        status: &DaemonStatus,
        now: Instant,
        epoch: f64,
        poll_seconds: u64,
    ) {
        let s = &status.primary;
        let previous = previous.filter(|old| {
            let a = &old.primary;
            old.pid == status.pid
                && a.device_id == s.device_id
                && a.source == s.source
                && a.source_generation == s.source_generation
        });
        if previous.is_none() {
            self.seen = None;
            self.watermark = None;
        }
        let budget = Self::budget(poll_seconds);
        let grid_known = s.grid != river3_core::grid::Grid::Unknown && s.grid == s.observed_grid;
        if !grid_known || self.age(now).is_none_or(|age| age >= budget) {
            self.confirmed = 0;
        }
        let Some(ms) = s.sample_at_ms else {
            self.disconnected();
            return;
        };
        if !s.fresh || s.offline || self.watermark.is_some_and(|last| ms < last) {
            self.disconnected();
            return;
        }
        if self.watermark >= Some(ms) {
            return;
        }
        self.watermark = Some(ms);
        // Opening the UI on an old snapshot must not restart the sample's lifetime.
        let lag = epoch - s.ts_epoch;
        let delta = status.uptime_secs as f64 - ms as f64 / 1000.0;
        self.seen = if s.ts_epoch <= 0.0 || lag < -5.0 || delta <= -1.0 {
            None
        } else {
            Duration::try_from_secs_f64(lag.max(0.0) + delta.max(0.0))
                .ok()
                .and_then(|d| now.checked_sub(d))
        };
        self.needs_new_sample = self.seen.is_none();
        if grid_known && self.age(now).is_some_and(|age| age < budget) {
            self.confirmed = (self.confirmed + 1).min(3);
        } else {
            self.confirmed = 0;
        }
    }

    pub fn disconnected(&mut self) {
        self.needs_new_sample = true;
        self.confirmed = 0;
    }

    pub fn age(&self, now: Instant) -> Option<Duration> {
        self.seen.map(|seen| now.saturating_duration_since(seen))
    }

    pub fn view<'a>(
        &self,
        snapshot: Option<&'a LiveSnapshot>,
        connected: bool,
        now: Instant,
        poll_seconds: u64,
    ) -> View<'a> {
        let age = self.age(now);
        let budget = Self::budget(poll_seconds);
        let (live, label) = match snapshot {
            _ if !connected => (None, "守护离线"),
            None => (None, "等待采样"),
            Some(s) if s.offline => (None, "设备离线"),
            Some(s) if s.sample_at_ms.is_none() => (None, "等待采样"),
            Some(s)
                if s.fresh
                    && !self.needs_new_sample
                    && s.sample_at_ms == self.watermark
                    && age.is_some_and(|a| a < budget) =>
            {
                (Some(s), "监控中")
            }
            Some(_) => (None, "无新样本"),
        };
        View { live, label, age }
    }
}

pub struct Surface<'a> {
    pub view: View<'a>,
    pub startup: &'static str,
}

pub struct View<'a> {
    pub live: Option<&'a LiveSnapshot>,
    pub label: &'static str,
    pub age: Option<Duration>,
}

impl View<'_> {
    pub fn age_text(&self) -> String {
        self.age.map_or_else(
            || "最近样本估计：—".into(),
            |age| format!("最近样本估计：{} 秒前", age.as_secs()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use river3_core::grid::Grid;

    fn fixture() -> DaemonStatus {
        let mut s: DaemonStatus =
            serde_json::from_str(include_str!("../tests/fixtures/live-display-status.json"))
                .unwrap();
        s.uptime_secs = 0;
        s
    }

    #[test]
    fn reopening_on_an_old_snapshot_or_a_frozen_sample_is_not_live() {
        let now = Instant::now();
        for (uptime, epoch) in [(0, 1060.0), (90, 1000.0), (0, 900.0)] {
            let mut source = fixture();
            source.uptime_secs = uptime;
            let mut tracker = LiveDisplay::default();
            tracker.observe(None, &source, now, epoch);
            let view = tracker.view(Some(&source.primary), true, now, 10);
            assert!(view.live.is_none());
            assert_eq!(view.label, "无新样本");
        }
    }

    #[test]
    fn ipc_ticks_do_not_refresh_age_and_disconnect_hides_readings() {
        let now = Instant::now();
        let source = fixture();
        let mut tracker = LiveDisplay::default();
        tracker.observe(None, &source, now, 1000.0);
        assert!(tracker
            .view(Some(&source.primary), true, now, 10)
            .live
            .is_some());
        assert!(tracker
            .view(Some(&source.primary), false, now, 10)
            .live
            .is_none());
        let mut frozen_tracker = tracker;
        let mut tracker = LiveDisplay::default();
        tracker.observe(None, &source, now, 1000.0);
        tracker.disconnected();
        tracker.observe(Some(&source), &source, now, 1000.0);
        assert!(tracker
            .view(Some(&source.primary), true, now, 10)
            .live
            .is_none());
        let mut unchanged = source.clone();
        unchanged.primary.ts_epoch += 30.0;
        let later = now + Duration::from_secs(30);
        frozen_tracker.observe(Some(&source), &unchanged, later, 1030.0);
        let view = frozen_tracker.view(Some(&unchanged.primary), true, later, 10);
        assert!(view.live.is_none());
        assert_eq!(view.age, Some(Duration::from_secs(30)));
        unchanged.primary.sample_at_ms = Some(501);
        unchanged.primary.grid = Grid::Unknown;
        tracker.observe(Some(&source), &unchanged, later, 1030.0);
        let recovered = tracker.view(Some(&unchanged.primary), true, later, 10);
        assert_eq!(recovered.live.unwrap().grid, Grid::Unknown);
        assert_eq!(recovered.age, Some(Duration::ZERO));
    }

    #[test]
    fn count_advances_only_on_distinct_fresh_samples_for_the_same_stream() {
        let now = Instant::now();
        let mut tracker = LiveDisplay::default();
        let mut source = fixture();
        tracker.observe(None, &source, now, 1000.0);
        tracker.observe(Some(&source), &source, now, 1000.0);
        assert_eq!(tracker.confirmed(), 1);
        for i in 2..=3 {
            let previous = source.clone();
            source.primary.sample_at_ms = Some(500 + i);
            tracker.observe(Some(&previous), &source, now, 1000.0);
            assert_eq!(tracker.confirmed(), i as u8);
        }
        let old = source.clone();
        source.primary.sample_at_ms = Some(504);
        tracker.observe(Some(&old), &source, now + Duration::from_secs(32), 1000.0);
        assert_eq!(tracker.confirmed(), 1);
        source.primary.observed_grid = Grid::Unknown;
        tracker.observe(Some(&old), &source, now + Duration::from_secs(32), 1000.0);
        assert_eq!(tracker.confirmed(), 0);
        tracker.disconnected();
        assert_eq!(tracker.confirmed(), 0);
    }

    #[test]
    fn no_sample_and_stale_new_stream_do_not_inherit_freshness() {
        let now = Instant::now();
        let old = fixture();
        let mut tracker = LiveDisplay::default();
        tracker.observe(None, &old, now, 1000.0);
        let mut new = old.clone();
        new.pid += 1;
        new.primary.fresh = false;
        tracker.observe(Some(&old), &new, now, 1000.0);
        assert!(tracker
            .view(Some(&new.primary), true, now, 10)
            .live
            .is_none());
        assert_eq!(tracker.age(now), None);
        new.primary.sample_at_ms = None;
        assert_eq!(
            tracker.view(Some(&new.primary), true, now, 10).label,
            "等待采样"
        );
    }
}
