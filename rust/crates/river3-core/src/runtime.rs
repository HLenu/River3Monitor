//! Instantaneous and smoothed battery runtime estimates.
use crate::grid::{percent, value, Charge, Metrics};
use crate::monitor::Channel;

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

pub(crate) fn load_w(m: &Metrics) -> Option<f64> {
    value(m.output)
        .filter(|w| positive(*w))
        .or_else(|| value(m.ac_power).filter(|w| positive(*w)))
}

fn available_energy(m: &Metrics, capacity_wh: f64) -> Option<f64> {
    if !positive(capacity_wh)
        || value(m.charge) == Some(Charge::Charging)
        // Allow 0.5 W tolerance for float `ac_in_w` vs integer-rounded `out_w` in AC bypass.
        || matches!((value(m.ac_power), value(m.output)), (Some(input), Some(output))
            if positive(input) && input > output + 0.5)
    {
        return None;
    }
    let soc = value(m.soc).filter(|s| percent(*s))?;
    let floor = value(m.floor).filter(|s| percent(*s)).unwrap_or(5.0);
    Some(capacity_wh * ((soc - floor).max(0.0) / 100.0))
}

fn runtime_minutes(energy_wh: f64, load: f64) -> f64 {
    energy_wh / load * 60.0
}

pub fn estimate_remain_minutes(m: &Metrics, capacity_wh: f64) -> Option<f64> {
    let load = load_w(m).filter(|w| *w >= 5.0)?;
    Some(runtime_minutes(available_energy(m, capacity_wh)?, load))
}

/// Smooths load across eligible samples in the same connection and outage state.
#[derive(Clone, Debug)]
pub struct SmoothedRuntime {
    alpha: f64,
    context: Option<(Channel, bool)>,
    load: Option<f64>,
}

impl SmoothedRuntime {
    /// Returns None unless alpha is in (0, 1].
    pub fn new(alpha: f64) -> Option<Self> {
        if !positive(alpha) || alpha > 1.0 {
            return None;
        }
        Some(Self {
            alpha,
            context: None,
            load: None,
        })
    }

    pub fn reset(&mut self) {
        self.context = None;
        self.load = None;
    }

    pub fn update(
        &mut self,
        m: &Metrics,
        capacity_wh: f64,
        channel: Channel,
        outage: bool,
    ) -> Option<f64> {
        let context = (channel, outage);
        if self.context != Some(context) {
            self.load = None;
            self.context = Some(context);
        }
        let load = load_w(m).filter(|w| *w >= 5.0)?;
        let energy = available_energy(m, capacity_wh)?;
        let load = self.load.map_or(load, |previous| {
            self.alpha * load + (1.0 - self.alpha) * previous
        });
        self.load = Some(load);
        Some(runtime_minutes(energy, load))
    }
}

pub fn fmt_minutes(mins: Option<f64>) -> String {
    let Some(mins) = mins.filter(|m| m.is_finite()) else {
        return "未知".into();
    };
    let minutes = mins.round_ties_even() as u64;
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    }
}

pub fn fmt_duration_secs(secs: f64) -> String {
    if !secs.is_finite() {
        return "未知".into();
    }
    let seconds = secs.round_ties_even() as u64;
    if seconds < 60 {
        format!("{seconds} 秒")
    } else {
        let minutes = (seconds as f64 / 60.0).round_ties_even() as u64;
        if minutes < 60 {
            format!("{minutes} 分钟")
        } else {
            format!("{} 小时 {} 分钟", minutes / 60, minutes % 60)
        }
    }
}
