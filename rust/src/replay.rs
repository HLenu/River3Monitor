//! Strict, offline trace format; each field carries its own receipt timestamp.
use crate::{grid::{Charge, Datum, Metrics}, monitor::{Channel, Source, Snapshot}};
use std::io;

fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }
fn integer(s: &str) -> io::Result<u64> { s.parse().map_err(|_| invalid("invalid unsigned integer")) }
fn datum<T>(s: &str, parse: impl FnOnce(&str) -> io::Result<T>) -> io::Result<Option<Datum<T>>> {
    if s.is_empty() { return Ok(None); }
    let (value, stamp) = s.split_once('@').ok_or_else(|| invalid("expected value@receipt_ms"))?;
    Ok(Some(Datum { value: parse(value)?, at_ms: integer(stamp)? }))
}
fn number(s: &str) -> io::Result<f64> {
    let n: f64 = s.parse().map_err(|_| invalid("invalid number"))?;
    if !n.is_finite() { return Err(invalid("non-finite number")); }
    Ok(n)
}
fn boolean(s: &str) -> io::Result<bool> { match s { "1" => Ok(true), "0" => Ok(false), _ => Err(invalid("expected 0 or 1")) } }
fn charge(s: &str) -> io::Result<Charge> { match s { "0" => Ok(Charge::Idle), "1" => Ok(Charge::Discharging), "2" => Ok(Charge::Charging), _ => Err(invalid("expected charge 0,1,2")) } }

pub fn parse(line: &str) -> io::Result<(u64, Channel, bool, Metrics)> {
    let f: Vec<_> = line.split(',').map(str::trim).collect();
    if f.len() != 14 { return Err(invalid("expected 14 columns")); }
    let now = integer(f[0])?;
    let source = match f[1] { "ble" => Source::Ble, "app" => Source::App, "public" => Source::Public, "local" => Source::Local, "heartbeat" => Source::Heartbeat, _ => return Err(invalid("unknown source")) };
    let channel = Channel { source, generation: integer(f[2])? };
    let hb = boolean(f[3])?;
    let m = Metrics { ac_line: datum(f[4], boolean)?, voltage: datum(f[5], number)?,
        ac_power: datum(f[6], number)?, total_power: datum(f[7], number)?,
        solar: datum(f[8], number)?, charge: datum(f[9], charge)?,
        soc: datum(f[10], number)?, ceiling: datum(f[11], number)?,
        output: datum(f[12], number)?, plug_zero: datum(f[13], boolean)? };
    Ok((now, channel, hb, m))
}

fn json_num(v: Option<f64>) -> String { v.filter(|n| n.is_finite()).map_or_else(|| "null".into(), |n| n.to_string()) }

/// Replay timestamp is synthetic seconds, not production epoch time.
pub fn status(s: &Snapshot, now_ms: u64) -> String {
    status_epoch(s, now_ms as f64 / 1000.0)
}

pub fn status_epoch(s: &Snapshot, epoch: f64) -> String {
    format!("{{\"type\":\"river3_status\",\"version\":1,\"ts\":{},\"source\":\"{}\",\"grid\":\"{}\",\"fresh\":{},\"soc\":{},\"out_w\":{},\"in_w\":{}}}",
        epoch, s.source.wire(), s.confirmed.as_str(), s.fresh,
        json_num(s.metrics.soc.map(|d| d.value)), json_num(s.metrics.output.map(|d| d.value)),
        json_num(s.metrics.ac_power.or(s.metrics.total_power).map(|d| d.value)))
}
