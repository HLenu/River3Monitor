//! V2 evidence watermarks, confirmation and simulated shutdown policy.
//! There is deliberately no real OS shutdown executor in this experimental crate.
use crate::grid::{evaluate, nonnegative, percent, Grid, Metrics, Rule, Verdict};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source { Ble, App, Public, Local, Heartbeat }

impl Source {
    pub fn wire(self) -> &'static str {
        match self { Self::Ble => "ble", Self::App | Self::Public => "cloud", _ => "local" }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel { pub source: Source, pub generation: u64 }

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub rule: Rule,
    pub voltage_threshold: f64,
    pub power_threshold: f64,
    pub confirm_samples: u32,
    pub max_age_ms: u64,
    pub simulate_shutdown: bool,
    pub shutdown_soc: f64,
    pub low_confirm_samples: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self { rule: Rule::Auto, voltage_threshold: 100.0, power_threshold: 5.0,
            confirm_samples: 2, max_age_ms: 30_000, simulate_shutdown: false,
            shutdown_soc: 10.0, low_confirm_samples: 2 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event { Outage, Recovery }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intent { SimulateStart, SimulateCancel }

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub source: Source,
    pub metrics: Metrics,
    pub observed: Verdict,
    pub confirmed: Grid,
    pub grid_fresh: bool,
    pub soc_fresh: bool,
    pub fresh: bool,
    pub outage_confirmed: bool,
    pub event: Option<Event>,
    pub intent: Option<Intent>,
}

pub struct Monitor {
    policy: Policy,
    channel: Option<Channel>,
    watermark: Option<u64>,
    grid_watermark: Option<u64>,
    last_now: Option<u64>,
    confirmed: Grid,
    pending: Option<(Grid, u32)>,
    outage_streak: u32,
    low_streak: u32,
    simulated_pending: bool,
}

fn newer(stamp: Option<u64>, watermark: Option<u64>) -> bool {
    stamp.is_some_and(|s| watermark.map_or(true, |w| s > w))
}

impl Monitor {
    pub fn new(policy: Policy) -> Result<Self, &'static str> {
        if !nonnegative(policy.voltage_threshold) || !nonnegative(policy.power_threshold)
            || !percent(policy.shutdown_soc) || policy.confirm_samples == 0
            || policy.low_confirm_samples == 0 || policy.max_age_ms == 0 {
            return Err("invalid policy");
        }
        Ok(Self { policy, channel: None, watermark: None, grid_watermark: None, last_now: None,
            confirmed: Grid::Unknown, pending: None, outage_streak: 0, low_streak: 0,
            simulated_pending: false })
    }

    fn reset_evidence(&mut self) {
        self.pending = None; self.outage_streak = 0; self.low_streak = 0;
    }

    /// Timestamps share a monotonic millisecond clock. A generation identifies
    /// one connection lifetime. On a generation change, cached evidence cannot
    /// inherit confirmation from the previous connection.
    pub fn tick(&mut self, channel: Channel, raw: Metrics, now: u64, heartbeat_online: bool) -> Result<Snapshot, &'static str> {
        if self.last_now.is_some_and(|t| now < t) { return Err("monotonic clock went backwards"); }
        if let Some(previous) = self.channel {
            if previous.source == channel.source && channel.generation < previous.generation {
                return Err("out-of-order source generation");
            }
        }
        self.last_now = Some(now);
        if self.channel != Some(channel) {
            // Preserve displayed state but discard confirmation and watermark.
            // Data adapters must never carry old fields into a new generation.
            self.reset_evidence();
            self.watermark = None; self.grid_watermark = None; self.channel = Some(channel);
        }
        let metrics = raw.current(now, self.policy.max_age_ms);
        let mut observed = evaluate(&metrics, self.policy.rule, self.policy.voltage_threshold, self.policy.power_threshold);
        let grid_at = observed.newest(&metrics);
        let mut grid_fresh = newer(grid_at, self.grid_watermark) && newer(grid_at, self.watermark);
        let soc_fresh = newer(metrics.soc.map(|d| d.at_ms), self.watermark);
        let latest = metrics.latest();
        let fresh = newer(latest, self.watermark);
        if grid_fresh { self.grid_watermark = grid_at; }
        if fresh { self.watermark = latest; }
        if heartbeat_online && channel.source != Source::Heartbeat {
            // A heartbeat is an online veto, not a substitute battery measurement.
            self.reset_evidence();
            grid_fresh = false;
            observed = Verdict { grid: Grid::Online, fields: Vec::new() };
        }
        let mut event = None;
        if observed.grid == Grid::Unknown {
            self.reset_evidence();
        } else if grid_fresh {
            if observed.grid == Grid::Offline {
                self.outage_streak = self.outage_streak.saturating_add(1).min(self.policy.confirm_samples);
            } else { self.outage_streak = 0; }
            if self.confirmed == Grid::Unknown && observed.grid == Grid::Online {
                self.confirmed = Grid::Online; self.pending = None;
            } else if observed.grid == self.confirmed {
                self.pending = None;
            } else {
                let count = match self.pending {
                    Some((previous, n)) if previous == observed.grid => n.saturating_add(1),
                    _ => 1,
                };
                if count >= self.policy.confirm_samples {
                    self.confirmed = observed.grid; self.pending = None;
                    event = Some(if observed.grid == Grid::Offline { Event::Outage } else { Event::Recovery });
                } else { self.pending = Some((observed.grid, count)); }
            }
        }
        let outage_confirmed = self.confirmed == Grid::Offline && self.outage_streak >= self.policy.confirm_samples;
        let low = metrics.soc.is_some_and(|d| d.value <= self.policy.shutdown_soc);
        if !low || observed.grid != Grid::Offline || heartbeat_online || matches!(channel.source, Source::Public | Source::Heartbeat) {
            self.low_streak = 0;
        } else if soc_fresh {
            self.low_streak = self.low_streak.saturating_add(1).min(self.policy.low_confirm_samples);
        }
        let intent = if !self.policy.simulate_shutdown { None }
            else if self.simulated_pending && (heartbeat_online || (grid_fresh && self.confirmed == Grid::Online && observed.grid == Grid::Online)) {
                Some(Intent::SimulateCancel)
            } else if !self.simulated_pending && outage_confirmed && observed.grid == Grid::Offline
                && !heartbeat_online && !matches!(channel.source, Source::Public | Source::Heartbeat)
                && (grid_fresh || soc_fresh) && self.low_streak >= self.policy.low_confirm_samples {
                Some(Intent::SimulateStart)
            } else { None };
        Ok(Snapshot { source: channel.source, metrics, observed, confirmed: self.confirmed,
            grid_fresh, soc_fresh, fresh, outage_confirmed, event, intent })
    }

    pub fn acknowledge_simulation(&mut self, intent: Intent) {
        self.simulated_pending = intent == Intent::SimulateStart;
    }
}
