//! Strict, offline trace format with per-field receipt timestamps.
use crate::grid::{Charge, Datum, Grid, Metrics};
use crate::monitor::{Channel, Source, TickOutput};
use std::io;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn integer(s: &str) -> io::Result<u64> {
    s.parse().map_err(|_| invalid("invalid unsigned integer"))
}

fn datum<T>(s: &str, parse: impl FnOnce(&str) -> io::Result<T>) -> io::Result<Option<Datum<T>>> {
    if s.is_empty() {
        return Ok(None);
    }
    let (value, stamp) = s
        .split_once('@')
        .ok_or_else(|| invalid("expected value@receipt_ms"))?;
    Ok(Some(Datum {
        value: parse(value)?,
        at_ms: integer(stamp)?,
    }))
}

fn number(s: &str) -> io::Result<f64> {
    let n: f64 = s.parse().map_err(|_| invalid("invalid number"))?;
    if !n.is_finite() {
        return Err(invalid("non-finite number"));
    }
    Ok(n)
}

fn boolean(s: &str) -> io::Result<bool> {
    match s {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err(invalid("expected 0 or 1")),
    }
}

fn charge(s: &str) -> io::Result<Charge> {
    match s {
        "0" => Ok(Charge::Idle),
        "1" => Ok(Charge::Discharging),
        "2" => Ok(Charge::Charging),
        _ => Err(invalid("expected charge 0,1,2")),
    }
}

pub fn parse(line: &str) -> io::Result<(u64, Channel, bool, Metrics)> {
    let columns: Vec<_> = line.split(',').map(str::trim).collect();
    let [now, source, generation, hb, ac_line, voltage, ac_power, total_power, solar, state, soc, ceiling, output, plug_zero] =
        columns.as_slice()
    else {
        return Err(invalid("expected 14 columns"));
    };
    let now = integer(now)?;
    let source = match *source {
        "ble" => Source::Ble,
        "app" => Source::App,
        "public" => Source::Public,
        "local" => Source::Local,
        "heartbeat" => Source::Heartbeat,
        _ => return Err(invalid("unknown source")),
    };
    let channel = Channel {
        source,
        generation: integer(generation)?,
    };
    let hb = boolean(hb)?;
    let metrics = Metrics {
        ac_line: datum(ac_line, boolean)?,
        voltage: datum(voltage, number)?,
        ac_power: datum(ac_power, number)?,
        total_power: datum(total_power, number)?,
        solar: datum(solar, number)?,
        charge: datum(state, charge)?,
        soc: datum(soc, number)?,
        ceiling: datum(ceiling, number)?,
        output: datum(output, number)?,
        plug_zero: datum(plug_zero, boolean)?,
        ..Metrics::default()
    };
    Ok((now, channel, hb, metrics))
}

fn json_num(v: Option<f64>) -> String {
    v.filter(|n| n.is_finite())
        .map_or_else(|| "null".into(), |n| n.to_string())
}

/// Uses synthetic replay time in seconds.
pub fn status(s: &TickOutput, now_ms: u64) -> String {
    status_epoch(s, now_ms as f64 / 1000.0)
}

pub fn status_epoch(s: &TickOutput, epoch: f64) -> String {
    let grid = if s.observed.grid == Grid::Unknown || s.consecutive_failures >= 2 {
        Grid::Unknown
    } else {
        s.confirmed
    };
    format!(
        concat!(
            "{{\"type\":\"river3_status\",\"version\":1,\"ts\":{},\"source\":\"{}\",",
            "\"grid\":\"{}\",\"fresh\":{},\"soc\":{},\"out_w\":{},\"in_w\":{}}}"
        ),
        json_num(Some(epoch)),
        s.source.wire(),
        grid.as_str(),
        s.fresh,
        json_num(s.metrics.soc.map(|d| d.value)),
        json_num(s.metrics.output.map(|d| d.value)),
        json_num(s.metrics.input_power()),
    )
}
