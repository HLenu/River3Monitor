//! Native River 3 wire decoder shared by cloud and BLE transports.
//! Projects scalar numeric telemetry for the policy engine.
#[rustfmt::skip]
mod schema;

use base64::{engine::general_purpose::STANDARD, Engine};
use river3_core::grid::{
    nonnegative, normalize_device_remain_min, percent, Charge, Datum, Metrics,
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt};

pub type RawMetrics = BTreeMap<String, f64>;
const MAX_PACKET: usize = 1024 * 1024;
const MAX_DEPTH: usize = 12;
const MAX_FIELDS: usize = 16_384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    EmptyEnvelope,
    TooLarge,
    Truncated,
    InvalidVarint,
    InvalidTag,
    WireType,
    WrongType,
    Depth,
    TooManyFields,
    InvalidBase64,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "River3 decode: {self:?}")
    }
}
impl std::error::Error for DecodeError {}

#[derive(Clone, Copy)]
enum Kind {
    Unsigned,
    Signed,
    Zigzag,
    Float,
    Bool,
    Ignore,
    Message(&'static str),
}
#[derive(Clone, Copy)]
struct Spec(u32, &'static str, Kind, bool);

#[derive(Clone, Copy, Debug)]
enum Wire<'a> {
    Varint(u64),
    Fixed32([u8; 4]),
    Fixed64,
    Bytes(&'a [u8]),
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::TooLarge)?;
        let out = self
            .bytes
            .get(self.pos..end)
            .ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(out)
    }

    fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut result = 0u64;
        for i in 0..10 {
            let b = self.take(1)?[0];
            if i == 9 && b > 1 {
                return Err(DecodeError::InvalidVarint);
            }
            result |= u64::from(b & 127) << (7 * i);
            if b < 128 {
                return Ok(result);
            }
        }
        Err(DecodeError::InvalidVarint)
    }

    fn next(&mut self, budget: &mut usize) -> Result<Option<(u32, Wire<'a>)>, DecodeError> {
        if self.pos == self.bytes.len() {
            return Ok(None);
        }
        *budget = budget.checked_sub(1).ok_or(DecodeError::TooManyFields)?;
        let tag = self.varint()?;
        let n = tag >> 3;
        if n == 0 || n > 0x1fff_ffff {
            return Err(DecodeError::InvalidTag);
        }
        let wire = match tag & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Wire::Fixed64
            }
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| DecodeError::TooLarge)?;
                Wire::Bytes(self.take(len)?)
            }
            5 => Wire::Fixed32(self.take(4)?.try_into().expect("four-byte field")),
            _ => return Err(DecodeError::WireType),
        };
        Ok(Some((n as u32, wire)))
    }
}

fn project(
    name: &str,
    bytes: &[u8],
    prefix: &str,
    depth: usize,
    budget: &mut usize,
    out: &mut RawMetrics,
    legacy_display: bool,
) -> Result<(), DecodeError> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::Depth);
    }
    let specs = schema::fields(name);
    let mut reader = Reader::new(bytes);
    while let Some((num, wire)) = reader.next(budget)? {
        let legacy = if legacy_display {
            display_fallback(num, wire)
        } else {
            None
        };
        if let Some(("sys_status", value)) = legacy {
            out.insert("sys_status".to_owned(), value);
        }
        let Ok(i) = specs.binary_search_by_key(&num, |s| s.0) else {
            if let Some((key, value)) = legacy {
                out.insert(key.to_owned(), value);
            }
            continue;
        };
        let Spec(_, key, kind, repeated) = specs[i];
        if repeated {
            continue;
        }
        let key = if prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{prefix}_{key}")
        };
        let val = match (kind, wire) {
            (Kind::Message(child), Wire::Bytes(data)) => {
                // Singular embedded messages can contain multiple parts; merge leaf fields.
                project(child, data, &key, depth + 1, budget, out, false)?;
                continue;
            }
            (Kind::Float, Wire::Fixed32(raw)) => f32::from_le_bytes(raw) as f64,
            (Kind::Unsigned, Wire::Varint(n)) => (n as u32) as f64,
            (Kind::Signed, Wire::Varint(n)) => (n as i32) as f64,
            (Kind::Zigzag, Wire::Varint(n)) => (((n >> 1) as i64) ^ -((n & 1) as i64)) as f64,
            (Kind::Bool, Wire::Varint(_)) | (Kind::Ignore, Wire::Bytes(_)) => continue,
            _ => match legacy {
                Some((_, value)) => value,
                None => return Err(DecodeError::WrongType),
            },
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
        (3, 1 | 2 | 30 | 50) | (32, 1 | 3 | 50 | 51 | 52) | (254, 24..=30) if bms => {
            Some("River3BMSHeartBeatReport")
        }
        _ => None,
    }
}

// FE:15 also carries the numeric fields used by older BLE firmware.
fn display_fallback(num: u32, wire: Wire<'_>) -> Option<(&'static str, f64)> {
    let (key, float) = match num {
        1 => ("sys_status", false),
        3 => ("pow_in_sum_w", true),
        4 => ("pow_out_sum_w", true),
        54 => ("pow_get_ac_in", true),
        61 => ("plug_in_info_ac_in_flag", false),
        202 => ("plug_in_info_ac_charger_flag", false),
        242 => ("bms_batt_soc", true),
        254 => ("bms_dsg_rem_time", false),
        259 => ("bms_max_cell_temp", false),
        270 => ("cms_max_chg_soc", false),
        271 => ("cms_min_dsg_soc", false),
        281 => ("bms_chg_dsg_state", false),
        _ => return None,
    };
    let value = match wire {
        Wire::Varint(n) => n as f64,
        Wire::Fixed32(raw) if float => f32::from_le_bytes(raw) as f64,
        _ => return None,
    };
    Some((key, value))
}

/// Payload of a verified, already-decrypted BLE inner packet.
pub fn decode_ble_payload(func: u8, id: u8, payload: &[u8]) -> Result<RawMetrics, DecodeError> {
    if payload.len() > MAX_PACKET {
        return Err(DecodeError::TooLarge);
    }
    let mut out = RawMetrics::new();
    if let Some(name) = command_name(func, id, false) {
        let mut budget = MAX_FIELDS;
        project(
            name,
            payload,
            "",
            0,
            &mut budget,
            &mut out,
            (func, id) == (254, 21),
        )?;
    }
    Ok(out)
}

fn uint(wire: Wire<'_>) -> Result<u64, DecodeError> {
    match wire {
        Wire::Varint(n) => Ok(n),
        _ => Err(DecodeError::WrongType),
    }
}

fn blob(wire: Wire<'_>) -> Result<&[u8], DecodeError> {
    match wire {
        Wire::Bytes(data) => Ok(data),
        _ => Err(DecodeError::WrongType),
    }
}

/// Binary MQTT envelope or the base64-wrapped payload used by EcoFlow.
pub fn decode_mqtt(payload: &[u8]) -> Result<RawMetrics, DecodeError> {
    if payload.len() > MAX_PACKET {
        return Err(DecodeError::TooLarge);
    }
    match maybe_base64(payload) {
        Ok(None) => decode_mqtt_envelope(payload),
        // The protobuf tag for a header is an ASCII newline. Prefer a valid
        // raw envelope even when its bytes also look like base64 with whitespace.
        Ok(Some(decoded)) => {
            decode_mqtt_envelope(payload).or_else(|_| decode_mqtt_envelope(&decoded))
        }
        Err(error) => decode_mqtt_envelope(payload).or(Err(error)),
    }
}

fn decode_mqtt_envelope(payload: &[u8]) -> Result<RawMetrics, DecodeError> {
    let mut reader = Reader::new(payload);
    let mut budget = MAX_FIELDS;
    let mut out = RawMetrics::new();
    let mut clean_header = false;
    let mut inner_error = None;

    while let Some((field, wire)) = reader.next(&mut budget)? {
        if field != 1 {
            continue;
        }
        let header = blob(wire)?;
        match decode_header(header, &mut budget) {
            Ok(metrics) => {
                clean_header = true;
                out.extend(metrics);
            }
            Err(DecodeError::TooManyFields) => return Err(DecodeError::TooManyFields),
            Err(error) => {
                inner_error.get_or_insert(error);
            }
        }
    }
    if clean_header {
        Ok(out)
    } else {
        Err(inner_error.unwrap_or(DecodeError::EmptyEnvelope))
    }
}

fn decode_header(header: &[u8], budget: &mut usize) -> Result<RawMetrics, DecodeError> {
    if header.is_empty() {
        return Err(DecodeError::EmptyEnvelope);
    }
    let mut reader = Reader::new(header);
    let (mut pdata, mut src, mut enc, mut seq, mut func, mut id) = (&[][..], 0, 0, 0, 0, 0);
    let specs = schema::fields("River3Header");
    while let Some((num, wire)) = reader.next(budget)? {
        match num {
            1 => pdata = blob(wire)?,
            2 => src = uint(wire)?,
            6 => enc = uint(wire)?,
            8 => func = uint(wire)?,
            9 => id = uint(wire)?,
            14 => seq = uint(wire)?,
            _ => {
                if let Ok(index) = specs.binary_search_by_key(&num, |spec| spec.0) {
                    match specs[index].2 {
                        Kind::Signed => {
                            uint(wire)?;
                        }
                        Kind::Ignore => {
                            blob(wire)?;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let mut out = RawMetrics::new();
    if let (Ok(func), Ok(id)) = (u8::try_from(func), u8::try_from(id)) {
        if let Some(name) = command_name(func, id, true).filter(|_| !pdata.is_empty()) {
            let xor;
            let data = if enc == 1 && src != 32 {
                xor = pdata
                    .iter()
                    .map(|byte| byte ^ seq as u8)
                    .collect::<Vec<_>>();
                &xor
            } else {
                pdata
            };
            project(name, data, "", 2, budget, &mut out, false)?;
        }
    }
    Ok(out)
}

fn maybe_base64(raw: &[u8]) -> Result<Option<Vec<u8>>, DecodeError> {
    if !raw.is_ascii() {
        return Ok(None);
    }
    let text: Vec<_> = raw
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if text.is_empty()
        || text.len() % 4 != 0
        || !text
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Ok(None);
    }
    STANDARD
        .decode(text)
        .map(Some)
        .map_err(|_| DecodeError::InvalidBase64)
}

const METRIC_NAMES: &[&str] = &[
    "soc",
    "ac_in_vol",
    "ac_in_w",
    "in_sum_w",
    "pv_w",
    "chg_state",
    "remain_min",
    "out_w",
    "min_dsg_soc",
    "local_battery_minutes",
    "local_ac_line",
    "max_chg_soc",
];
const PLUG_FLAGS: &[&str] = &[
    "plug_in_info_ac_charger_flag",
    "ac_charger_flag",
    "plug_in_info_ac_in_flag",
];
const TEMPERATURES: &[&str] = &[
    "bms_max_cell_temp",
    "max_cell_temp",
    "temp",
    "temperature",
    "inv_temperature",
    "cell_temp",
    "bms_bmsStatus.temp",
    "bms_bmsStatus.maxCellTemp",
    "inv.outTemp",
];
const BATTERY_VOLTAGES: &[&str] = &["bms_batt_vol", "batt_vol", "bms_bmsStatus.vol"];

fn quota_aliases(name: &str) -> &'static [&'static str] {
    match name {
        "soc" => &[
            "bms_bmsStatus.soc",
            "pd.soc",
            "bms_bmsStatus.f32ShowSoc",
            "cmsBattSoc",
        ],
        "ac_in_vol" => &["inv.acInVol", "inv.inputVol"],
        "ac_in_w" => &["inv.inputWatts"],
        "in_sum_w" => &["pd.wattsInSum", "inv.inputWatts"],
        "pv_w" => &["mppt.inWatts", "mppt.pv2InWatts"],
        "chg_state" => &["pd.chgDsgState", "bms_emsStatus.chgState"],
        "out_w" => &["pd.wattsOutSum", "inv.outputWatts"],
        "remain_min" => &["pd.remainTime", "bms_emsStatus.dsgRemainTime"],
        "max_chg_soc" => &["bms_emsStatus.maxChargeSoc"],
        "min_dsg_soc" => &["bms_emsStatus.minDsgSoc"],
        _ => &[],
    }
}

pub fn recognized_key(key: &str) -> bool {
    METRIC_NAMES.iter().any(|&name| {
        name == key || schema::aliases(name).contains(&key) || quota_aliases(name).contains(&key)
    }) || PLUG_FLAGS.contains(&key)
        || TEMPERATURES.contains(&key)
        || BATTERY_VOLTAGES.contains(&key)
}

pub(crate) fn finite_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|number| number.is_finite())
}

pub fn decode_json_quota(payload: &[u8]) -> RawMetrics {
    if payload.len() > MAX_PACKET {
        return RawMetrics::new();
    }
    let Ok(body) = serde_json::from_slice::<Value>(payload) else {
        return RawMetrics::new();
    };
    let quota = body["quotaMap"]
        .as_object()
        .filter(|q| !q.is_empty())
        .or_else(|| body["data"]["quotaMap"].as_object());
    let Some(quota) = quota else {
        return RawMetrics::new();
    };
    quota
        .iter()
        .filter(|(key, _)| recognized_key(key))
        .filter_map(|(key, value)| Some((key.clone(), finite_number(value)?)))
        .collect()
}

#[derive(Default)]
pub struct TelemetryCache {
    values: BTreeMap<String, Datum<f64>>,
}

impl TelemetryCache {
    pub fn clear(&mut self) {
        self.values.clear();
    }

    pub fn merge(&mut self, raw: RawMetrics, at_ms: u64) {
        for (key, value) in raw {
            if recognized_key(&key) && !self.values.get(&key).is_some_and(|old| old.at_ms > at_ms) {
                self.values.insert(key, Datum { value, at_ms });
            }
        }
    }

    pub fn snapshot(&mut self, now_ms: u64, max_age_ms: u64) -> Metrics {
        // Retain the last timestamp per recognized key so expired samples
        // still prevent late updates from replacing newer data.
        let get = |key: &str| {
            self.values.get(key).copied().filter(|datum| {
                now_ms
                    .checked_sub(datum.at_ms)
                    .is_some_and(|age| age <= max_age_ms)
            })
        };
        let pick = |keys: &[&str], valid: fn(f64) -> bool| {
            keys.iter()
                .find_map(|key| get(key).filter(|datum| valid(datum.value)))
        };
        let metric = |name, valid: fn(f64) -> bool| {
            pick(schema::aliases(name), valid)
                .or_else(|| get(name).filter(|datum| valid(datum.value)))
                .or_else(|| pick(quota_aliases(name), valid))
        };
        let plug_zero = pick(PLUG_FLAGS, |value| value == 0.0).map(|datum| Datum {
            value: true,
            at_ms: datum.at_ms,
        });
        let charge = metric("chg_state", |value| {
            value == 0.0 || value == 1.0 || value == 2.0
        })
        .map(|datum| Datum {
            value: match datum.value as u8 {
                0 => Charge::Idle,
                1 => Charge::Discharging,
                _ => Charge::Charging,
            },
            at_ms: datum.at_ms,
        });
        let remain_min = metric("remain_min", nonnegative).and_then(|datum| {
            normalize_device_remain_min(datum.value, false).map(|value| Datum {
                value,
                at_ms: datum.at_ms,
            })
        });

        Metrics {
            ac_line: None,
            voltage: metric("ac_in_vol", nonnegative),
            ac_power: metric("ac_in_w", nonnegative),
            total_power: metric("in_sum_w", nonnegative),
            solar: metric("pv_w", nonnegative),
            charge,
            soc: metric("soc", percent),
            ceiling: metric("max_chg_soc", percent),
            floor: metric("min_dsg_soc", percent),
            output: metric("out_w", f64::is_finite),
            remain_min,
            temp_c: pick(TEMPERATURES, |value| (-40.0..=120.0).contains(&value)),
            batt_vol: pick(BATTERY_VOLTAGES, nonnegative),
            plug_zero,
        }
    }
}
