//! V2 rules::grid_observation, with explicit proof fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grid { Online, Offline, Unknown }

impl Grid {
    pub fn as_str(self) -> &'static str {
        match self { Self::Online => "online", Self::Offline => "offline", Self::Unknown => "unknown" }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rule { Auto, Voltage, Power, Charge }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Charge { Idle, Discharging, Charging }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field { AcLine, Voltage, AcPower, TotalPower, Solar, Charge, Soc, Ceiling, Output, PlugZero }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Datum<T> { pub value: T, pub at_ms: u64 }

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub ac_line: Option<Datum<bool>>,
    pub voltage: Option<Datum<f64>>,
    pub ac_power: Option<Datum<f64>>,
    pub total_power: Option<Datum<f64>>,
    pub solar: Option<Datum<f64>>,
    pub charge: Option<Datum<Charge>>,
    pub soc: Option<Datum<f64>>,
    pub ceiling: Option<Datum<f64>>,
    pub output: Option<Datum<f64>>,
    pub plug_zero: Option<Datum<bool>>,
}

impl Metrics {
    pub fn current(mut self, now: u64, max_age: u64) -> Self {
        fn live<T: Copy>(d: Option<Datum<T>>, now: u64, age: u64) -> Option<Datum<T>> {
            d.filter(|d| now.checked_sub(d.at_ms).is_some_and(|elapsed| elapsed <= age))
        }
        self.ac_line = live(self.ac_line, now, max_age);
        self.voltage = live(self.voltage, now, max_age).filter(|d| nonnegative(d.value));
        self.ac_power = live(self.ac_power, now, max_age).filter(|d| nonnegative(d.value));
        self.total_power = live(self.total_power, now, max_age).filter(|d| nonnegative(d.value));
        self.solar = live(self.solar, now, max_age).filter(|d| nonnegative(d.value));
        self.charge = live(self.charge, now, max_age);
        self.soc = live(self.soc, now, max_age).filter(|d| percent(d.value));
        self.ceiling = live(self.ceiling, now, max_age).filter(|d| percent(d.value));
        self.output = live(self.output, now, max_age).filter(|d| d.value.is_finite()).map(|mut d| { d.value = d.value.abs(); d });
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
            Field::Output => self.output.map(|d| d.at_ms),
            Field::PlugZero => self.plug_zero.map(|d| d.at_ms),
        }
    }

    pub fn latest(&self) -> Option<u64> {
        [Field::AcLine, Field::Voltage, Field::AcPower, Field::TotalPower, Field::Solar,
         Field::Charge, Field::Soc, Field::Ceiling, Field::Output, Field::PlugZero]
            .into_iter().filter_map(|f| self.stamp(f)).max()
    }
}

pub fn percent(v: f64) -> bool { (0.0..=100.0).contains(&v) }
pub fn nonnegative(v: f64) -> bool { v.is_finite() && v >= 0.0 }
fn value<T: Copy>(d: Option<Datum<T>>) -> Option<T> { d.map(|d| d.value) }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict { pub grid: Grid, pub fields: Vec<Field> }
impl Verdict {
    pub fn newest(&self, m: &Metrics) -> Option<u64> {
        self.fields.iter().filter_map(|f| m.stamp(*f)).max()
    }
}
fn known(online: bool, fields: Vec<Field>) -> Verdict {
    Verdict { grid: if online { Grid::Online } else { Grid::Offline }, fields }
}
fn unknown() -> Verdict { Verdict { grid: Grid::Unknown, fields: Vec::new() } }
fn choose(m: &Metrics, candidates: Vec<Vec<Field>>) -> Verdict {
    let mut best: Option<(u64, Vec<Field>)> = None;
    for fields in candidates {
        let stamp = fields.iter().filter_map(|f| m.stamp(*f)).max().unwrap_or(0);
        if best.as_ref().map_or(true, |(t, _)| stamp > *t) { best = Some((stamp, fields)); }
    }
    best.map_or_else(unknown, |(_, fields)| known(false, fields))
}

/// The caller supplies current, normalized metrics (see Metrics::current).
pub fn evaluate(m: &Metrics, rule: Rule, voltage_threshold: f64, power_threshold: f64) -> Verdict {
    use Field::*;
    if let Some(line) = value(m.ac_line) { return known(line, vec![AcLine]); }
    let voltage = value(m.voltage);
    if rule == Rule::Voltage { return voltage.map_or_else(unknown, |v| known(v >= voltage_threshold, vec![Voltage])); }
    let (mut power, mut pf) = if m.ac_power.is_some() { (value(m.ac_power), vec![AcPower]) } else { (value(m.total_power), vec![TotalPower]) };
    let dedicated = m.ac_power.is_some();
    if rule == Rule::Auto && !dedicated {
        if let (Some(p), Some(pv)) = (power, value(m.solar)) {
            if pv > 0.0 { power = Some((p - pv).max(0.0)); pf.push(Solar); }
        }
    }
    let charge = value(m.charge);
    let above = matches!((value(m.soc), value(m.ceiling)), (Some(s), Some(c)) if s > c + 1.0);
    let plug = m.plug_zero.is_some();
    let charging = charge == Some(crate::grid::Charge::Charging);
    let discharging = charge == Some(crate::grid::Charge::Discharging);
    let mut power_charge = pf.clone(); power_charge.push(Charge);
    if rule == Rule::Power {
        return match power {
            None => unknown(),
            Some(p) if p > power_threshold => known(true, pf),
            Some(_) if charge.is_none() => known(false, pf),
            Some(_) => known(!discharging || above, power_charge),
        };
    }
    if rule == Rule::Charge { return charge.map_or_else(unknown, |_| known(!discharging, vec![Charge])); }
    let positive_ac = dedicated && power.is_some_and(|p| p > power_threshold);
    if let Some(v) = voltage {
        if v < voltage_threshold {
            if positive_ac || charging { return unknown(); }
            let mut proofs = vec![vec![Voltage]];
            if plug { proofs.push(vec![PlugZero]); }
            return choose(m, proofs);
        }
        if power.is_some_and(|p| p <= power_threshold) && discharging && !above {
            let mut proofs = vec![power_charge];
            if plug { proofs.push(vec![PlugZero]); }
            return choose(m, proofs);
        }
        return if plug { unknown() } else { known(true, vec![Voltage]) };
    }
    if plug && (positive_ac || charging) { return unknown(); }
    if let Some(p) = power {
        if p > power_threshold { return if plug { unknown() } else { known(true, pf) }; }
        let mut proofs = Vec::new();
        if discharging && !above { proofs.push(power_charge); }
        else if (charging || above) && !plug { return unknown(); }
        if value(m.output).is_some_and(|w| w > power_threshold) && !charging && !above {
            let mut fields = pf.clone(); fields.push(Output); proofs.push(fields);
        }
        if plug { proofs.push(vec![PlugZero]); }
        if !proofs.is_empty() { return choose(m, proofs); }
        if value(m.soc).is_some_and(|s| s >= 98.0) { return known(true, pf); }
        return unknown();
    }
    if plug { return known(false, vec![PlugZero]); }
    charge.map_or_else(unknown, |_| known(!discharging, vec![Charge]))
}
