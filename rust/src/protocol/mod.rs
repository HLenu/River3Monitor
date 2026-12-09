//! Native River 3 wire decoder shared by cloud and BLE transports.
//! Only scalar numeric telemetry is projected. Repeated arrays and text fields
//! are intentionally not exposed to the policy engine.
mod schema;
pub mod frame;

use crate::grid::{nonnegative, percent, Charge, Datum, Metrics};
use std::{collections::BTreeMap, fmt};

pub type RawMetrics = BTreeMap<String, f64>;
const MAX_PACKET: usize = 1024 * 1024;
const MAX_DEPTH: usize = 12;
const MAX_FIELDS: usize = 16_384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError { TooLarge, Truncated, InvalidVarint, InvalidTag, WireType, WrongType, Depth, TooManyFields, InvalidBase64 }

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "River3 decode: {self:?}") }
}
impl std::error::Error for DecodeError {}

#[derive(Clone, Copy)]
enum Kind { Unsigned, Signed, Zigzag, Float, Bool, Ignore, Message(&'static str) }
#[derive(Clone, Copy)]
struct Spec(u32, &'static str, Kind, bool);

#[derive(Clone, Copy, Debug)]
enum Wire<'a> { Varint(u64), Fixed32([u8; 4]), Fixed64, Bytes(&'a [u8]) }

struct Reader<'a> { bytes: &'a [u8], pos: usize }
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { bytes, pos: 0 } }
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::TooLarge)?;
        let out = self.bytes.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(out)
    }
    fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut result = 0u64;
        for i in 0..10 {
            let b = self.take(1)?[0];
            if i == 9 && b > 1 { return Err(DecodeError::InvalidVarint); }
            result |= ((b & 127) as u64) << (7 * i);
            if b < 128 { return Ok(result); }
        }
        Err(DecodeError::InvalidVarint)
    }
    fn next(&mut self, budget: &mut usize) -> Result<Option<(u32, Wire<'a>)>, DecodeError> {
        if self.pos == self.bytes.len() { return Ok(None); }
        *budget = budget.checked_sub(1).ok_or(DecodeError::TooManyFields)?;
        let tag = self.varint()?;
        let n = tag >> 3;
        if n == 0 || n > 0x1fff_ffff { return Err(DecodeError::InvalidTag); }
        let w = match tag & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => { self.take(8)?; Wire::Fixed64 },
            2 => { let len = usize::try_from(self.varint()?).map_err(|_| DecodeError::TooLarge)?; Wire::Bytes(self.take(len)?) },
            5 => Wire::Fixed32(self.take(4)?.try_into().map_err(|_| DecodeError::Truncated)?),
            _ => return Err(DecodeError::WireType),
        };
        Ok(Some((n as u32, w)))
    }
}

fn project(name: &str, bytes: &[u8], prefix: &str, depth: usize, budget: &mut usize, out: &mut RawMetrics) -> Result<(), DecodeError> {
    if depth > MAX_DEPTH { return Err(DecodeError::Depth); }
    let specs = schema::fields(name);
    let mut reader = Reader::new(bytes);
    while let Some((num, wire)) = reader.next(budget)? {
        let Ok(i) = specs.binary_search_by_key(&num, |s| s.0) else { continue };
        let Spec(_, key, kind, repeated) = specs[i];
        if repeated { continue; } // V2's scalar extraction ignores repeated arrays.
        let key = if prefix.is_empty() { key.to_owned() } else { format!("{prefix}_{key}") };
        let val = match (kind, wire) {
            (Kind::Message(child), Wire::Bytes(data)) => {
                // Singular embedded messages can contain multiple parts; merge leaf fields.
                project(child, data, &key, depth + 1, budget, out)?;
                continue;
            }
            (Kind::Float, Wire::Fixed32(raw)) => f32::from_le_bytes(raw) as f64,
            (Kind::Unsigned, Wire::Varint(n)) => (n as u32) as f64,
            (Kind::Signed, Wire::Varint(n)) => (n as i32) as f64,
            (Kind::Zigzag, Wire::Varint(n)) => (((n >> 1) as i64) ^ -((n & 1) as i64)) as f64,
            (Kind::Bool, Wire::Varint(_)) | (Kind::Ignore, Wire::Bytes(_)) => continue,
            _ => return Err(DecodeError::WrongType),
        };
        // Preserve a non-finite scalar until normalization: an invalid update
        // must replace its previous cached value rather than refresh it.
        out.insert(key, val);
    }
    Ok(())
}

fn command_name(func: u8, id: u8, bms: bool) -> Option<&'static str> {
    match (func, id) {
        (254, 21) => Some("River3DisplayPropertyUpload"),
        (254, 22) => Some("River3RuntimePropertyUpload"),
        (32, 2) => Some("River3CMSHeartBeatReport"),
        (3, 1 | 2 | 30 | 50) | (32, 1 | 3 | 50 | 51 | 52) | (254, 24..=30) if bms => Some("River3BMSHeartBeatReport"),
        _ => None,
    }
}

/// Payload of a verified, already-decrypted BLE inner packet.
/// Transport handshake and AES are outside this boundary.
pub fn decode_ble_payload(func: u8, id: u8, payload: &[u8]) -> Result<RawMetrics, DecodeError> {
    if payload.len() > MAX_PACKET { return Err(DecodeError::TooLarge); }
    let mut out = RawMetrics::new();
    if let Some(name) = command_name(func, id, false) {
        let mut budget = MAX_FIELDS;
        project(name, payload, "", 0, &mut budget, &mut out)?;
    }
    Ok(out)
}

fn uint(wire: Wire<'_>) -> Result<u64, DecodeError> {
    match wire { Wire::Varint(n) => Ok(n), _ => Err(DecodeError::WrongType) }
}
fn blob(wire: Wire<'_>) -> Result<&[u8], DecodeError> {
    match wire { Wire::Bytes(data) => Ok(data), _ => Err(DecodeError::WrongType) }
}

/// Binary MQTT header or the base64-wrapped payload used by EcoFlow.
pub fn decode_mqtt(payload: &[u8]) -> Result<RawMetrics, DecodeError> {
    if payload.len() > MAX_PACKET { return Err(DecodeError::TooLarge); }
    let decoded = maybe_base64(payload)?;
    let data = decoded.as_deref().unwrap_or(payload);
    let mut reader = Reader::new(data);
    let mut budget = MAX_FIELDS;
    let mut out = RawMetrics::new();
    while let Some((field, wire)) = reader.next(&mut budget)? {
        if field != 1 { continue; }
        let mut h = Reader::new(blob(wire)?);
        let (mut pdata, mut src, mut enc, mut seq, mut func, mut id) = (&[][..], 0, 0, 0, 0, 0);
        while let Some((num, wire)) = h.next(&mut budget)? {
            match num {
                1 => pdata = blob(wire)?,
                2 => src = uint(wire)?,
                6 => enc = uint(wire)?,
                8 => func = uint(wire)?,
                9 => id = uint(wire)?,
                14 => seq = uint(wire)?,
                _ => {}
            }
        }
        if pdata.is_empty() || func > 255 || id > 255 { continue; }
        if let Some(name) = command_name(func as u8, id as u8, true) {
            let xor;
            let data = if enc == 1 && src != 32 {
                xor = pdata.iter().map(|b| b ^ (seq as u8)).collect::<Vec<_>>();
                &xor
            } else { pdata };
            project(name, data, "", 0, &mut budget, &mut out)?;
        }
    }
    Ok(out)
}

fn base64_digit(b: u8) -> Option<u8> {
    match b { b'A'..=b'Z' => Some(b - b'A'), b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52), b'+' => Some(62), b'/' => Some(63), _ => None }
}
fn maybe_base64(raw: &[u8]) -> Result<Option<Vec<u8>>, DecodeError> {
    if !raw.is_ascii() { return Ok(None); }
    let text: Vec<_> = raw.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    if text.len() < 8 || text.len() % 4 != 0 || !text.iter().all(|b| base64_digit(*b).is_some() || *b == b'=') {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for (i, chunk) in text.chunks_exact(4).enumerate() {
        let last = (i + 1) * 4 == text.len();
        let a = base64_digit(chunk[0]).ok_or(DecodeError::InvalidBase64)?;
        let b = base64_digit(chunk[1]).ok_or(DecodeError::InvalidBase64)?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' || b & 15 != 0 { return Err(DecodeError::InvalidBase64); }
            continue;
        }
        let c = base64_digit(chunk[2]).ok_or(DecodeError::InvalidBase64)?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !last || c & 3 != 0 { return Err(DecodeError::InvalidBase64); }
        } else {
            let d = base64_digit(chunk[3]).ok_or(DecodeError::InvalidBase64)?;
            out.push((c << 6) | d);
        }
    }
    Ok(Some(out))
}

#[derive(Default)]
pub struct TelemetryCache {
    values: BTreeMap<String, Datum<f64>>,
}
impl TelemetryCache {
    pub fn clear(&mut self) { self.values.clear(); }
    pub fn merge(&mut self, raw: RawMetrics, at_ms: u64) {
        for (key, value) in raw {
            if self.values.get(&key).is_some_and(|old| old.at_ms > at_ms) { continue; }
            self.values.insert(key, Datum { value, at_ms });
        }
    }
    pub fn snapshot(&mut self, now: u64, max_age: u64) -> Metrics {
        self.values.retain(|_, d| now.checked_sub(d.at_ms).is_some_and(|age| age <= max_age));
        let pick = |name, validate: fn(f64) -> bool| {
            schema::aliases(name).iter().find_map(|k| self.values.get(*k).copied().filter(|d| validate(d.value)))
        };
        let plug_zero = ["plug_in_info_ac_charger_flag", "ac_charger_flag", "plug_in_info_ac_in_flag"].iter()
            .find_map(|k| self.values.get(*k).filter(|d| d.value == 0.0).map(|d| Datum { value: true, at_ms: d.at_ms }));
        let charge = pick("chg_state", |v| v == 0.0 || v == 1.0 || v == 2.0)
            .map(|d| Datum { value: match d.value as u8 { 0 => Charge::Idle, 1 => Charge::Discharging, _ => Charge::Charging }, at_ms: d.at_ms });
        Metrics { ac_line: None, voltage: pick("ac_in_vol", nonnegative),
            ac_power: pick("ac_in_w", nonnegative), total_power: pick("in_sum_w", nonnegative),
            solar: pick("pv_w", nonnegative), charge, soc: pick("soc", percent),
            ceiling: pick("max_chg_soc", percent), output: pick("out_w", f64::is_finite),
            plug_zero }
    }
}

/// Bound JSON quota projection to known V2 scalar telemetry keys.
pub fn recognized_key(key: &str) -> bool {
    ["soc","ac_in_vol","ac_in_w","in_sum_w","pv_w","chg_state","remain_min","out_w",
     "min_dsg_soc","local_battery_minutes","local_ac_line","max_chg_soc"]
        .into_iter().any(|name| schema::aliases(name).contains(&key))
    || ["plug_in_info_ac_charger_flag","ac_charger_flag","plug_in_info_ac_in_flag"].contains(&key)
}
