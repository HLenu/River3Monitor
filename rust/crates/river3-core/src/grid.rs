//! V2 mains detection and its supporting telemetry fields.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grid {
    Online,
    Offline,
    Unknown,
}

impl Grid {
    pub fn as_bool(self) -> Option<bool> {
        match self {
            Self::Online => Some(true),
            Self::Offline => Some(false),
            Self::Unknown => None,
        }
    }

    pub fn zh_text(self) -> &'static str {
        match self {
            Self::Online => "市电正常",
            Self::Offline => "市电中断",
            Self::Unknown => "未知",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
            Self::Unknown => "unknown",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Auto,
    Voltage,
    Power,
    Charge,
}

impl Rule {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "ac_vol" | "voltage" => Some(Self::Voltage),
            "ac_power" | "power" => Some(Self::Power),
            "chg_state" | "charge" => Some(Self::Charge),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Charge {
    Idle,
    Discharging,
    Charging,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Field {
    AcLine,
    Voltage,
    AcPower,
    TotalPower,
    Solar,
    Charge,
    Soc,
    Ceiling,
    Floor,
    Output,
    RemainMin,
    TempC,
    BattVol,
    PlugZero,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Datum<T> {
    pub value: T,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub ac_line: Option<Datum<bool>>,
    pub voltage: Option<Datum<f64>>,
    pub ac_power: Option<Datum<f64>>,
    pub total_power: Option<Datum<f64>>,
    pub solar: Option<Datum<f64>>,
    pub charge: Option<Datum<Charge>>,
    pub soc: Option<Datum<f64>>,
    pub ceiling: Option<Datum<f64>>,
    pub floor: Option<Datum<f64>>,
    pub output: Option<Datum<f64>>,
    pub remain_min: Option<Datum<f64>>,
    pub temp_c: Option<Datum<f64>>,
    pub batt_vol: Option<Datum<f64>>,
    pub plug_zero: Option<Datum<bool>>,
}

impl Metrics {
    pub fn current(mut self, now: u64, max_age: u64) -> Self {
        fn live<T: Copy>(d: Option<Datum<T>>, now: u64, age: u64) -> Option<Datum<T>> {
            d.filter(|d| {
                now.checked_sub(d.at_ms)
                    .is_some_and(|elapsed| elapsed <= age)
            })
        }
        self.ac_line = live(self.ac_line, now, max_age);
        self.voltage = live(self.voltage, now, max_age).filter(|d| nonnegative(d.value));
        self.ac_power = live(self.ac_power, now, max_age).filter(|d| nonnegative(d.value));
        self.total_power = live(self.total_power, now, max_age).filter(|d| nonnegative(d.value));
        self.solar = live(self.solar, now, max_age).filter(|d| nonnegative(d.value));
        self.charge = live(self.charge, now, max_age);
        self.soc = live(self.soc, now, max_age).filter(|d| percent(d.value));
        self.ceiling = live(self.ceiling, now, max_age).filter(|d| percent(d.value));
        self.floor = live(self.floor, now, max_age).filter(|d| percent(d.value));
        self.output = live(self.output, now, max_age)
            .filter(|d| d.value.is_finite())
            .map(|d| Datum {
                value: d.value.abs(),
                ..d
            });
        self.remain_min = live(self.remain_min, now, max_age).filter(|d| nonnegative(d.value));
        self.temp_c =
            live(self.temp_c, now, max_age).filter(|d| (-40.0..=120.0).contains(&d.value));
        self.batt_vol = live(self.batt_vol, now, max_age).filter(|d| nonnegative(d.value));
        self.plug_zero = live(self.plug_zero, now, max_age).filter(|d| d.value);
        self
    }

    pub fn stamp(&self, f: Field) -> Option<u64> {
        match f {
            Field::AcLine => self.ac_line.map(|d| d.at_ms),
            Field::Voltage => self.voltage.map(|d| d.at_ms),
            Field::AcPower => self.ac_power.map(|d| d.at_ms),
            Field::TotalPower => self.total_power.map(|d| d.at_ms),
            Field::Solar => self.solar.map(|d| d.at_ms),
            Field::Charge => self.charge.map(|d| d.at_ms),
            Field::Soc => self.soc.map(|d| d.at_ms),
            Field::Ceiling => self.ceiling.map(|d| d.at_ms),
            Field::Floor => self.floor.map(|d| d.at_ms),
            Field::Output => self.output.map(|d| d.at_ms),
            Field::RemainMin => self.remain_min.map(|d| d.at_ms),
            Field::TempC => self.temp_c.map(|d| d.at_ms),
            Field::BattVol => self.batt_vol.map(|d| d.at_ms),
            Field::PlugZero => self.plug_zero.map(|d| d.at_ms),
        }
    }

    pub fn latest(&self) -> Option<u64> {
        [
            Field::AcLine,
            Field::Voltage,
            Field::AcPower,
            Field::TotalPower,
            Field::Solar,
            Field::Charge,
            Field::Soc,
            Field::Ceiling,
            Field::Floor,
            Field::Output,
            Field::RemainMin,
            Field::TempC,
            Field::BattVol,
            Field::PlugZero,
        ]
        .into_iter()
        .filter_map(|f| self.stamp(f))
        .max()
    }

    pub fn input_power(&self) -> Option<f64> {
        value(self.ac_power.or(self.total_power))
    }
}

pub fn percent(v: f64) -> bool {
    v.is_finite() && (0.0..=100.0).contains(&v)
}

pub fn nonnegative(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

pub(crate) fn value<T: Copy>(d: Option<Datum<T>>) -> Option<T> {
    d.map(|d| d.value)
}

/// Converts the firmware's ambiguous remaining-time units to minutes.
pub fn normalize_device_remain_min(raw: f64, is_local_ups: bool) -> Option<f64> {
    if !nonnegative(raw) {
        return None;
    }
    if is_local_ups {
        return (raw > 0.0 && raw < 1440.0).then_some(raw);
    }
    Some(if raw > 600.0 && raw <= 2400.0 {
        raw / 60.0
    } else {
        raw
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub grid: Grid,
    pub fields: Vec<Field>,
}

impl Verdict {
    pub fn oldest(&self, m: &Metrics) -> Option<u64> {
        self.fields.iter().filter_map(|f| m.stamp(*f)).min()
    }

    pub fn newest(&self, m: &Metrics) -> Option<u64> {
        self.fields.iter().filter_map(|f| m.stamp(*f)).max()
    }
}
fn known(online: bool, fields: Vec<Field>) -> Verdict {
    Verdict {
        grid: if online { Grid::Online } else { Grid::Offline },
        fields,
    }
}

fn unknown() -> Verdict {
    Verdict {
        grid: Grid::Unknown,
        fields: Vec::new(),
    }
}

fn choose(m: &Metrics, candidates: Vec<Vec<Field>>) -> Verdict {
    let mut best: Option<(u64, Vec<Field>)> = None;
    for fields in candidates {
        let stamp = fields.iter().filter_map(|f| m.stamp(*f)).max().unwrap_or(0);
        // V2 keeps the first proof on ties.
        if best.as_ref().map_or(true, |(t, _)| stamp > *t) {
            best = Some((stamp, fields));
        }
    }
    best.map_or_else(unknown, |(_, fields)| known(false, fields))
}

/// The caller supplies current, normalized metrics (see Metrics::current).
pub fn evaluate(m: &Metrics, rule: Rule, voltage_threshold: f64, power_threshold: f64) -> Verdict {
    use Field::{
        AcLine, AcPower, Charge as ChargeField, Output, PlugZero, Solar, TotalPower, Voltage,
    };

    if let Some(line) = value(m.ac_line) {
        return known(line, vec![AcLine]);
    }
    let voltage = value(m.voltage).filter(|v| nonnegative(*v));
    if rule == Rule::Voltage {
        return voltage.map_or_else(unknown, |v| known(v >= voltage_threshold, vec![Voltage]));
    }
    let charge = value(m.charge);
    let charging = charge == Some(Charge::Charging);
    let discharging = charge == Some(Charge::Discharging);
    if rule == Rule::Charge {
        return charge.map_or_else(unknown, |_| known(!discharging, vec![ChargeField]));
    }

    let dedicated = m.ac_power.is_some();
    let mut power = m.input_power().filter(|p| nonnegative(*p));
    let mut power_fields = vec![if dedicated { AcPower } else { TotalPower }];
    if rule == Rule::Auto && !dedicated {
        if let (Some(p), Some(pv)) = (power, value(m.solar).filter(|pv| *pv > 0.0)) {
            power = Some((p - pv).max(0.0));
            power_fields.push(Solar);
        }
    }

    let above_ceiling =
        matches!((value(m.soc), value(m.ceiling)), (Some(s), Some(c)) if s > c + 1.0);
    let mut power_charge = power_fields.clone();
    power_charge.push(ChargeField);
    if rule == Rule::Power {
        return match power {
            None => unknown(),
            Some(p) if p > power_threshold => known(true, power_fields),
            Some(_) if charge.is_none() => known(false, power_fields),
            Some(_) => known(!discharging || above_ceiling, power_charge),
        };
    }

    let plug = value(m.plug_zero) == Some(true);
    let positive_ac = dedicated && power.is_some_and(|p| p > power_threshold);
    if let Some(v) = voltage {
        if v < voltage_threshold {
            if positive_ac || charging {
                return unknown();
            }
            let mut proofs = vec![vec![Voltage]];
            if plug {
                proofs.push(vec![PlugZero]);
            }
            return choose(m, proofs);
        }
        if power.is_some_and(|p| p <= power_threshold) && discharging && !above_ceiling {
            let mut proofs = vec![power_charge];
            if plug {
                proofs.push(vec![PlugZero]);
            }
            return choose(m, proofs);
        }
        return if plug {
            unknown()
        } else {
            known(true, vec![Voltage])
        };
    }

    if plug && (positive_ac || charging) {
        return unknown();
    }
    if let Some(p) = power {
        if p > power_threshold {
            return if plug {
                unknown()
            } else {
                known(true, power_fields)
            };
        }
        let mut proofs = Vec::new();
        if discharging && !above_ceiling {
            proofs.push(power_charge);
        } else if (charging || above_ceiling) && !plug {
            return unknown();
        }
        if value(m.output).is_some_and(|w| w > power_threshold) && !charging && !above_ceiling {
            let mut fields = power_fields.clone();
            fields.push(Output);
            proofs.push(fields);
        }
        if plug {
            proofs.push(vec![PlugZero]);
        }
        if !proofs.is_empty() {
            return choose(m, proofs);
        }
        if value(m.soc).is_some_and(|s| s >= 98.0) {
            return known(true, power_fields);
        }
        return unknown();
    }

    if plug {
        return known(false, vec![PlugZero]);
    }
    charge.map_or_else(unknown, |_| known(!discharging, vec![ChargeField]))
}
