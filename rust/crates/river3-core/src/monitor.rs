//! Per-device monitoring, confirmation, notices, and shutdown intents.
use crate::alerts::{effective_tiers, Notice, NoticeKind, NoticeLevel, QuietHours, DEFAULT_TIERS};
use crate::grid::{evaluate, nonnegative, percent, value, Charge, Grid, Metrics, Rule, Verdict};
use crate::runtime::{estimate_remain_minutes, fmt_duration_secs, fmt_minutes, load_w};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Ble,
    App,
    Public,
    Local,
    Heartbeat,
}

impl Source {
    const COUNT: usize = Self::Heartbeat as usize + 1;

    pub fn wire(self) -> &'static str {
        match self {
            Self::Ble => "ble",
            Self::App | Self::Public => "cloud",
            Self::Local | Self::Heartbeat => "local",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ble => "ble",
            Self::App => "app",
            Self::Public => "public",
            Self::Local => "local",
            Self::Heartbeat => "heartbeat",
        }
    }

    pub fn can_authorize_shutdown(self) -> bool {
        matches!(self, Self::Ble | Self::App | Self::Local)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Channel {
    pub source: Source,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Outage,
    Recovery,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownIntent {
    Start,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    pub rule: Rule,
    pub voltage_threshold: f64,
    pub power_threshold: f64,
    pub confirm_samples: u32,
    pub low_confirm_samples: u32,
    pub max_age_ms: u64,
    #[serde(default = "default_shutdown_max_age_ms")]
    pub shutdown_max_age_ms: u64,
    pub capacity_wh: f64,
    pub low_battery_thresholds: Vec<f64>,
    pub auto_safe_threshold: bool,
    pub low_battery_only_on_outage: bool,
    pub low_battery_hysteresis: f64,
    pub repeat_low_battery_minutes: u32,
    pub repeat_outage_minutes: u32,
    pub notify_recovery: bool,
    pub notify_device_offline_after: u32,
    pub quiet_hours: Option<QuietHours>,
    pub quiet_hours_min_soc: f64,
    pub auto_shutdown: bool,
    pub only_on_outage: bool,
    pub shutdown_soc: f64,
    pub cancel_on_power_restored: bool,
    /// The caller simulates Start intents in dry-run mode.
    pub dry_run: bool,
    pub device_name: String,
    pub scope: String,
}

const fn default_shutdown_max_age_ms() -> u64 {
    30_000
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            rule: Rule::Auto,
            voltage_threshold: 100.0,
            power_threshold: 5.0,
            confirm_samples: 2,
            low_confirm_samples: 2,
            max_age_ms: 30_000,
            shutdown_max_age_ms: default_shutdown_max_age_ms(),
            capacity_wh: 245.0,
            low_battery_thresholds: DEFAULT_TIERS.to_vec(),
            auto_safe_threshold: true,
            low_battery_only_on_outage: true,
            low_battery_hysteresis: 3.0,
            repeat_low_battery_minutes: 10,
            repeat_outage_minutes: 30,
            notify_recovery: true,
            notify_device_offline_after: 5,
            quiet_hours: None,
            quiet_hours_min_soc: 10.0,
            auto_shutdown: false,
            only_on_outage: true,
            shutdown_soc: 10.0,
            cancel_on_power_restored: true,
            dry_run: false,
            device_name: "RIVER 3".into(),
            scope: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[error("invalid policy field: {0}")]
pub struct PolicyError(pub &'static str);

impl Policy {
    pub fn validate(&self) -> Result<(), PolicyError> {
        let fields = [
            ("voltage_threshold", nonnegative(self.voltage_threshold)),
            ("power_threshold", nonnegative(self.power_threshold)),
            ("confirm_samples", self.confirm_samples > 0),
            ("low_confirm_samples", self.low_confirm_samples > 0),
            ("max_age_ms", self.max_age_ms > 0),
            ("shutdown_max_age_ms", self.shutdown_max_age_ms > 0),
            ("capacity_wh", nonnegative(self.capacity_wh)),
            (
                "low_battery_thresholds",
                self.low_battery_thresholds.iter().copied().all(percent),
            ),
            (
                "low_battery_hysteresis",
                nonnegative(self.low_battery_hysteresis),
            ),
            (
                "quiet_hours",
                self.quiet_hours.map_or(true, QuietHours::valid),
            ),
            ("quiet_hours_min_soc", percent(self.quiet_hours_min_soc)),
            ("shutdown_soc", percent(self.shutdown_soc)),
        ];
        for (name, valid) in fields {
            if !valid {
                return Err(PolicyError(name));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveSnapshot {
    pub device_id: String,
    pub device_name: String,
    pub ts_epoch: f64,
    pub sample_at_ms: Option<u64>,
    pub source: Source,
    pub source_generation: u64,
    pub grid: Grid,
    pub observed_grid: Grid,
    pub grid_text: String,
    pub fresh: bool,
    pub offline: bool,
    pub outage_confirmed: bool,
    pub soc: Option<f64>,
    pub in_w: Option<f64>,
    pub ac_in_w: Option<f64>,
    pub pv_w: Option<f64>,
    pub out_w: Option<f64>,
    pub voltage: Option<f64>,
    pub temp_c: Option<f64>,
    pub batt_vol: Option<f64>,
    pub charge: Option<Charge>,
    pub remain_min: Option<f64>,
    pub remain_text: String,
    pub updated_local: String,
    pub shutdown_deadline_epoch: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct TickOutput {
    pub source: Source,
    pub generation: u64,
    pub metrics: Metrics,
    pub observed: Verdict,
    pub confirmed: Grid,
    pub grid_fresh: bool,
    pub soc_fresh: bool,
    pub fresh: bool,
    pub outage_confirmed: bool,
    pub event: Option<Event>,
    pub notices: Vec<Notice>,
    pub shutdown_intent: Option<ShutdownIntent>,
    pub estimated_remain_min: Option<f64>,
    pub outage_duration_secs: Option<f64>,
    pub outage_wh: Option<f64>,
    pub consecutive_failures: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum MonitorError {
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error("monotonic clock went backwards")]
    BackwardClock,
    #[error("out-of-order source generation")]
    OutOfOrderGeneration,
}

#[derive(Clone, Copy, Default)]
struct Receipt {
    generation: u64,
    latest: Option<u64>,
}

struct Outage {
    started_ms: u64,
    start_soc: Option<f64>,
    last_reminder_ms: u64,
    previous_load: Option<(u64, f64)>,
    wh: f64,
}

impl Outage {
    fn new(now_ms: u64, soc: Option<f64>) -> Self {
        Self {
            started_ms: now_ms,
            start_soc: soc,
            last_reminder_ms: now_ms,
            previous_load: None,
            wh: 0.0,
        }
    }

    fn duration(&self, now_ms: u64) -> f64 {
        seconds(now_ms - self.started_ms)
    }

    fn sample(&mut self, now_ms: u64, load: Option<f64>) {
        if let Some((at, watts)) = self.previous_load {
            let dt = now_ms - at;
            if (1..=3_600_000).contains(&dt) {
                self.wh += watts * (dt as f64 / 3_600_000.0);
            }
        }
        self.previous_load = load.map(|watts| (now_ms, watts));
    }
}

pub struct MonitorEngine {
    policy: Policy,
    channel: Option<Channel>,
    receipts: [Receipt; Source::COUNT],
    last_now: Option<u64>,
    confirmed: Grid,
    pending: Option<(Grid, u32)>,
    outage_streak: u32,
    low_streak: u32,
    shutdown_latched: bool,
    manual_shutdown_suppressed: bool,
    cancel_on_disarm: bool,
    outage: Option<Outage>,
    device_floor: Option<f64>,
    notified_tiers: Vec<f64>,
    low_reminder: Option<(f64, u64)>,
    consecutive_failures: u32,
    offline_alerted: bool,
}

fn seconds(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

fn reminder_due(now: u64, previous: u64, minutes: u32) -> bool {
    minutes > 0 && now - previous >= u64::from(minutes) * 60_000
}

fn newer(stamp: Option<u64>, watermark: Option<u64>) -> bool {
    stamp.is_some_and(|at| watermark.map_or(true, |last| at > last))
}

impl MonitorEngine {
    pub fn new(policy: Policy) -> Result<Self, MonitorError> {
        policy.validate()?;
        Ok(Self {
            policy,
            channel: None,
            receipts: [Receipt::default(); Source::COUNT],
            last_now: None,
            confirmed: Grid::Unknown,
            pending: None,
            outage_streak: 0,
            low_streak: 0,
            shutdown_latched: false,
            manual_shutdown_suppressed: false,
            cancel_on_disarm: false,
            outage: None,
            device_floor: None,
            notified_tiers: Vec::new(),
            low_reminder: None,
            consecutive_failures: 0,
            offline_alerted: false,
        })
    }

    pub fn restore_display_grid(&mut self, grid: Grid) {
        if self.confirmed != grid {
            self.outage = None;
        }
        self.confirmed = grid;
        self.reset_evidence();
    }

    pub fn update_policy(&mut self, policy: Policy) -> Result<(), MonitorError> {
        policy.validate()?;
        let previous = &self.policy;
        let grid_changed = policy.rule != previous.rule
            || policy.voltage_threshold != previous.voltage_threshold
            || policy.power_threshold != previous.power_threshold
            || policy.confirm_samples != previous.confirm_samples
            || policy.max_age_ms != previous.max_age_ms;
        if self.shutdown_latched && policy.dry_run && !previous.dry_run {
            self.cancel_on_disarm = true;
        }
        if grid_changed
            || policy.shutdown_max_age_ms != previous.shutdown_max_age_ms
            || policy.shutdown_soc != previous.shutdown_soc
            || policy.low_confirm_samples != previous.low_confirm_samples
            || policy.auto_shutdown != previous.auto_shutdown
            || policy.only_on_outage != previous.only_on_outage
            || policy.dry_run != previous.dry_run
            || policy.cancel_on_power_restored != previous.cancel_on_power_restored
        {
            self.low_streak = 0;
        }
        if grid_changed {
            self.reset_evidence();
        }
        self.policy = policy;
        Ok(())
    }

    /// Acknowledge an executed intent or take over a pending shutdown.
    pub fn set_shutdown_latched(&mut self, latched: bool) {
        self.shutdown_latched = latched;
        if !latched {
            self.cancel_on_disarm = false;
            self.low_streak = 0;
        }
    }

    pub fn is_shutdown_latched(&self) -> bool {
        self.shutdown_latched
    }

    pub fn set_manual_shutdown_suppressed(&mut self, suppressed: bool) {
        self.manual_shutdown_suppressed = suppressed;
    }

    pub fn is_manual_shutdown_suppressed(&self) -> bool {
        self.manual_shutdown_suppressed
    }

    pub fn current_confirmed_grid(&self) -> Grid {
        self.confirmed
    }

    pub fn is_offline_display(&self) -> bool {
        self.consecutive_failures >= 2
    }

    fn reset_evidence(&mut self) {
        self.pending = None;
        self.reset_outage_evidence();
    }

    fn reset_outage_evidence(&mut self) {
        if matches!(self.pending, Some((Grid::Offline, _))) {
            self.pending = None;
        }
        self.outage_streak = 0;
        self.low_streak = 0;
        if let Some(outage) = &mut self.outage {
            outage.previous_load = None;
        }
    }

    fn enter_channel(
        &mut self,
        channel: Channel,
        now_ms: u64,
    ) -> Result<Option<u64>, MonitorError> {
        if self.last_now.is_some_and(|last| now_ms < last) {
            return Err(MonitorError::BackwardClock);
        }
        let receipt = &mut self.receipts[channel.source as usize];
        if channel.generation < receipt.generation {
            return Err(MonitorError::OutOfOrderGeneration);
        }
        // Receipt times share one clock. Retain the timestamp cutoff even after a reconnect.
        receipt.generation = channel.generation;
        let watermark = receipt.latest;
        self.last_now = Some(now_ms);
        if self.channel != Some(channel) {
            self.reset_evidence();
            self.channel = Some(channel);
        }
        Ok(watermark)
    }

    fn observe(&self, raw: Metrics, now_ms: u64) -> (Metrics, Verdict) {
        let metrics = raw.current(now_ms, self.policy.max_age_ms);
        let observed = evaluate(
            &metrics,
            self.policy.rule,
            self.policy.voltage_threshold,
            self.policy.power_threshold,
        );
        (metrics, observed)
    }

    pub fn observe_intervening(
        &mut self,
        channel: Channel,
        raw: Metrics,
        now_ms: u64,
        heartbeat_online: bool,
    ) -> Result<(), MonitorError> {
        let watermark = self.enter_channel(channel, now_ms)?;
        let (metrics, observed) = self.observe(raw, now_ms);
        let online = observed.grid == Grid::Online;
        let above_threshold = metrics
            .soc
            .is_some_and(|d| d.value > self.policy.shutdown_soc);
        if online || heartbeat_online {
            self.reset_outage_evidence();
        } else if above_threshold {
            // High SOC while still on battery (e.g. 92% > 10% shutdown threshold) breaks
            // low-SOC shutdown confirmation only; it must never wipe outage confirmation.
            self.low_streak = 0;
        }
        if online || above_threshold || heartbeat_online {
            let latest = metrics.latest();
            if newer(latest, watermark) {
                self.receipts[channel.source as usize].latest = latest;
            }
        }
        Ok(())
    }

    fn confirm(&mut self, grid: Grid, fresh: bool) -> Option<Event> {
        if grid == Grid::Unknown {
            self.reset_evidence();
            return None;
        }
        if !fresh {
            return None;
        }
        self.outage_streak = if grid == Grid::Offline {
            self.outage_streak
                .saturating_add(1)
                .min(self.policy.confirm_samples)
        } else {
            0
        };
        if self.confirmed == Grid::Unknown && grid == Grid::Online {
            self.confirmed = Grid::Online;
        }
        if self.confirmed == grid {
            self.pending = None;
            return None;
        }
        let count = self
            .pending
            .filter(|(value, _)| *value == grid)
            .map_or(1, |(_, count)| count.saturating_add(1));
        if count < self.policy.confirm_samples {
            self.pending = Some((grid, count));
            return None;
        }
        self.confirmed = grid;
        self.pending = None;
        Some(if grid == Grid::Offline {
            Event::Outage
        } else {
            Event::Recovery
        })
    }

    fn shutdown_intent(
        &mut self,
        tick: &TickOutput,
        heartbeat_online: bool,
        now_ms: u64,
    ) -> Option<ShutdownIntent> {
        let oldest_allowed = now_ms.saturating_sub(self.policy.shutdown_max_age_ms);
        let eligible = self.policy.auto_shutdown
            && !self.manual_shutdown_suppressed
            && tick.source.can_authorize_shutdown()
            && !heartbeat_online
            && tick.observed.grid == Grid::Offline
            && tick
                .observed
                .oldest(&tick.metrics)
                .is_some_and(|at| at >= oldest_allowed)
            && tick
                .metrics
                .soc
                .is_some_and(|d| d.at_ms >= oldest_allowed && d.value <= self.policy.shutdown_soc);
        if !eligible {
            self.low_streak = 0;
        } else if tick.soc_fresh {
            self.low_streak = self
                .low_streak
                .saturating_add(1)
                .min(self.policy.low_confirm_samples);
        }

        if self.shutdown_latched {
            let recovered = tick.source.can_authorize_shutdown()
                && tick.grid_fresh
                && tick.confirmed == Grid::Online
                && tick.observed.grid == Grid::Online;
            if !self.policy.auto_shutdown
                || self.cancel_on_disarm
                || (self.policy.cancel_on_power_restored && (heartbeat_online || recovered))
            {
                return Some(ShutdownIntent::Cancel);
            }
        } else if eligible
            && (tick.grid_fresh || tick.soc_fresh)
            && self.low_streak >= self.policy.low_confirm_samples
            && (!self.policy.only_on_outage || tick.outage_confirmed)
        {
            return Some(ShutdownIntent::Start);
        }
        None
    }

    pub fn tick(
        &mut self,
        channel: Channel,
        raw: Metrics,
        now_ms: u64,
        heartbeat_online: bool,
        local_hm: Option<(u8, u8)>,
    ) -> Result<TickOutput, MonitorError> {
        let watermark = self.enter_channel(channel, now_ms)?;
        let (metrics, mut observed) = self.observe(raw, now_ms);
        let latest = metrics.latest();
        let fresh = newer(latest, watermark);
        let soc = value(metrics.soc);
        let soc_fresh = newer(metrics.soc.map(|d| d.at_ms), watermark);
        let mut grid_fresh = newer(observed.newest(&metrics), watermark);
        if fresh {
            self.receipts[channel.source as usize].latest = latest;
            self.consecutive_failures = 0;
            self.offline_alerted = false;
        }
        if heartbeat_online && channel.source != Source::Heartbeat {
            self.reset_outage_evidence();
            if observed.grid != Grid::Online || !grid_fresh {
                observed = Verdict {
                    grid: Grid::Online,
                    fields: Vec::new(),
                };
                grid_fresh = false;
                if self.confirmed == Grid::Unknown {
                    self.confirmed = Grid::Online;
                }
            }
        }
        let event = self.confirm(observed.grid, grid_fresh);
        if event == Some(Event::Recovery) {
            self.manual_shutdown_suppressed = false;
        }
        let mut output = TickOutput {
            source: channel.source,
            generation: channel.generation,
            metrics,
            observed,
            confirmed: self.confirmed,
            grid_fresh,
            soc_fresh,
            fresh,
            outage_confirmed: self.confirmed == Grid::Offline
                && self.outage_streak >= self.policy.confirm_samples,
            event,
            notices: Vec::new(),
            shutdown_intent: None,
            estimated_remain_min: estimate_remain_minutes(&metrics, self.policy.capacity_wh),
            outage_duration_secs: None,
            outage_wh: None,
            consecutive_failures: self.consecutive_failures,
        };

        self.update_outage(&mut output, now_ms);
        let alerts_eligible = output.observed.grid != Grid::Unknown
            && self.confirmed != Grid::Unknown
            && !(output.observed.grid == Grid::Online && self.confirmed == Grid::Offline);
        if alerts_eligible {
            if fresh {
                self.device_floor = value(metrics.floor).or(self.device_floor);
            }
            if soc_fresh || event == Some(Event::Outage) {
                if let Some(soc) = soc {
                    self.check_low_battery(&mut output, soc, now_ms);
                }
            }
            if grid_fresh && self.confirmed == Grid::Offline {
                self.check_reminders(&mut output, now_ms);
            }
        }
        output.shutdown_intent = self.shutdown_intent(&output, heartbeat_online, now_ms);
        output
            .notices
            .retain(|notice| self.allows_notice(notice, soc, local_hm));
        Ok(output)
    }

    fn update_outage(&mut self, tick: &mut TickOutput, now_ms: u64) {
        let soc = value(tick.metrics.soc);
        if tick.event == Some(Event::Outage) {
            self.outage = Some(Outage::new(now_ms, soc));
            tick.notices.push(self.notice(
                NoticeKind::Outage,
                format!("⚠️ 停电：{} 已切换到电池供电", self.policy.device_name),
                self.battery_summary(tick),
                true,
            ));
        }
        if tick.grid_fresh {
            if let Some(outage) = &mut self.outage {
                let load = if tick.observed.grid == Grid::Offline {
                    load_w(&tick.metrics)
                } else {
                    None
                };
                outage.sample(now_ms, load);
            }
        }
        if tick.event != Some(Event::Recovery) {
            return;
        }
        self.notified_tiers.clear();
        self.low_reminder = None;

        let mut body = format!("当前电量：{}", soc_text(soc));
        if let Some(outage) = self.outage.take() {
            let duration = outage.duration(now_ms);
            tick.outage_duration_secs = Some(duration);
            body.push_str(&format!("\n停电时长：{}", fmt_duration_secs(duration)));
            if outage.wh > 0.0 {
                tick.outage_wh = Some(outage.wh);
                body.push_str(&format!("\n本次耗电：约 {:.0} Wh", outage.wh));
            }
            if let (Some(start), Some(end)) = (outage.start_soc, soc) {
                if start > end {
                    body.push_str(&format!(
                        "\n电量变化：{start:.0}% → {end:.0}%（-{:.0}%）",
                        start - end
                    ));
                }
            }
        }
        if self.policy.notify_recovery {
            tick.notices.push(self.notice(
                NoticeKind::Recovery,
                format!("✅ 市电已恢复（{}）", self.policy.device_name),
                body,
                false,
            ));
        }
    }

    fn check_low_battery(&mut self, tick: &mut TickOutput, soc: f64, now_ms: u64) {
        let hysteresis = self.policy.low_battery_hysteresis;
        self.notified_tiers.retain(|tier| soc < *tier + hysteresis);
        if self.policy.low_battery_only_on_outage && self.confirmed != Grid::Offline {
            return;
        }
        let tiers = effective_tiers(
            &self.policy.low_battery_thresholds,
            self.device_floor,
            self.policy.auto_safe_threshold,
        );
        if let Some(tier) = tiers
            .into_iter()
            .find(|t| soc <= *t && !self.notified_tiers.contains(t))
        {
            self.notified_tiers.push(tier);
            self.low_reminder = Some((tier, now_ms));
            let label = if tier <= 10.0 {
                "🔴 电量严重不足"
            } else {
                "🔋 电量不足"
            };
            tick.notices.push(self.notice(
                NoticeKind::LowBattery,
                format!(
                    "{label}：{} 剩余 {soc:.0}%（阈值 {tier}%）",
                    self.policy.device_name
                ),
                self.battery_summary(tick),
                tier <= 20.0,
            ));
        }
    }

    fn check_reminders(&mut self, tick: &mut TickOutput, now_ms: u64) {
        let outage_duration = self.outage.as_mut().and_then(|outage| {
            reminder_due(
                now_ms,
                outage.last_reminder_ms,
                self.policy.repeat_outage_minutes,
            )
            .then(|| {
                outage.last_reminder_ms = now_ms;
                outage.duration(now_ms)
            })
        });
        if let Some(duration) = outage_duration {
            tick.notices.push(self.notice(
                NoticeKind::Outage,
                "⏳ 停电仍在持续".into(),
                format!(
                    "停电已持续：{}\n{}",
                    fmt_duration_secs(duration),
                    self.battery_summary(tick)
                ),
                false,
            ));
        }
        if let Some((tier, previous)) = self.low_reminder {
            if value(tick.metrics.soc).is_some_and(|soc| soc <= tier)
                && reminder_due(now_ms, previous, self.policy.repeat_low_battery_minutes)
            {
                self.low_reminder = Some((tier, now_ms));
                tick.notices.push(self.notice(
                    NoticeKind::LowBattery,
                    format!("🔋 {} 电量仍然偏低", self.policy.device_name),
                    self.battery_summary(tick),
                    true,
                ));
            }
        }
    }

    fn battery_summary(&self, tick: &TickOutput) -> String {
        let remain = tick.estimated_remain_min.or(value(tick.metrics.remain_min));
        format!(
            "剩余电量：{}\n预计可支撑：{}",
            soc_text(value(tick.metrics.soc)),
            fmt_minutes(remain)
        )
    }

    fn notice(&self, kind: NoticeKind, title: String, body: String, urgent: bool) -> Notice {
        let level = match kind {
            NoticeKind::Outage | NoticeKind::Shutdown => NoticeLevel::Error,
            NoticeKind::LowBattery | NoticeKind::Offline => NoticeLevel::Warning,
            NoticeKind::Recovery => NoticeLevel::Success,
            _ => NoticeLevel::Info,
        };
        Notice {
            scope: self.policy.scope.clone(),
            kind,
            level,
            title,
            body,
            urgent,
        }
    }

    fn allows_notice(&self, notice: &Notice, soc: Option<f64>, local_hm: Option<(u8, u8)>) -> bool {
        match (self.policy.quiet_hours, local_hm) {
            (Some(quiet), Some((hour, minute))) => {
                quiet.allows_notice(notice, soc, self.policy.quiet_hours_min_soc, hour, minute)
            }
            _ => true,
        }
    }

    pub fn record_read_failure(
        &mut self,
        now_ms: u64,
        local_hm: Option<(u8, u8)>,
    ) -> Option<Notice> {
        if self.last_now.is_some_and(|last| now_ms < last) {
            return None;
        }
        self.last_now = Some(now_ms);
        self.reset_evidence();
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let limit = self.policy.notify_device_offline_after;
        if limit == 0 || self.consecutive_failures < limit || self.offline_alerted {
            return None;
        }
        self.offline_alerted = true;
        let notice = self.notice(
            NoticeKind::Offline,
            format!("❗ {} 数据读取失败", self.policy.device_name),
            format!("已连续 {} 次读取不到设备数据", self.consecutive_failures),
            false,
        );
        self.allows_notice(&notice, None, local_hm)
            .then_some(notice)
    }
}

fn soc_text(soc: Option<f64>) -> String {
    soc.map_or_else(|| "未知".into(), |soc| format!("{soc:.0}%"))
}
