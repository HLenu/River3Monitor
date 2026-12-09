#![forbid(unsafe_code)]
//! Shared typed IPC contracts between river3d daemon, river3-desktop GUI, and river3 CLI.

use river3_core::grid::Grid;
use river3_core::monitor::LiveSnapshot;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Errors returned by NDJSON IPC serialization/deserialization helpers.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Computes the deterministic Windows Named Pipe path for a given config file path.
///
/// Canonicalizes (when possible) and lowercases on Windows, hashes with SHA-256,
/// and returns `\\.\pipe\river3-monitor-v3-<12hex>`.
pub fn pipe_name_for_config(config_path: &Path) -> String {
    let resolved = std::fs::canonicalize(config_path).unwrap_or_else(|_| {
        if config_path.is_absolute() {
            config_path.to_path_buf()
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(config_path)
        } else {
            config_path.to_path_buf()
        }
    });
    let mut normalized = resolved.to_string_lossy().into_owned();
    if cfg!(windows) {
        if let Some(stripped) = normalized.strip_prefix(r"\\?\") {
            normalized = stripped.to_owned();
        }
        normalized = normalized.to_lowercase();
    }
    let digest = Sha256::digest(normalized.as_bytes());
    let hex = format!("{digest:x}");
    format!(r"\\.\pipe\river3-monitor-v3-{}", &hex[..12])
}

/// Encodes any IPC message as a single NDJSON line (terminated by `\n`).
pub fn encode_ndjson<T: Serialize>(value: &T) -> Result<String, IpcError> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    Ok(line)
}

/// Decodes a single NDJSON line into an IPC message.
pub fn decode_ndjson<T: for<'de> Deserialize<'de>>(line: &str) -> Result<T, IpcError> {
    Ok(serde_json::from_str(
        line.trim_end_matches(&['\r', '\n'][..]),
    )?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcEnvelope {
    pub id: u64,
    pub request: IpcRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    GetStatus,
    Subscribe,
    ReloadConfig,
    CancelShutdown,
    TriggerDrill,
    SwitchSource {
        source: String,
    },
    ScanBle {
        timeout_secs: u64,
    },
    TestNotify {
        channel: Option<String>,
    },
    QueryHistory {
        device_id: Option<String>,
        hours: f64,
        max_points: usize,
    },
    QueryEvents {
        device_id: Option<String>,
        limit: usize,
    },
    QueryNotifyAudit {
        limit: usize,
    },
    RunDoctor {
        fix: bool,
        notify: bool,
    },
    StopDaemon,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcReply {
    pub id: u64,
    pub ok: bool,
    pub error: Option<String>,
    pub payload: IpcPayload,
}

impl RpcReply {
    pub fn ok(id: u64, payload: IpcPayload) -> Self {
        Self {
            id,
            ok: true,
            error: None,
            payload,
        }
    }

    pub fn err(id: u64, error: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            error: Some(error.into()),
            payload: IpcPayload::Ack {
                message: String::new(),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum IpcPayload {
    Pong {
        version: String,
        pid: u32,
        uptime_secs: u64,
    },
    Status(DaemonStatus),
    Subscribed(DaemonStatus),
    Ack {
        message: String,
    },
    BleScan(Vec<BleDeviceInfo>),
    History(HistoryResponse),
    Events(Vec<EventRecord>),
    NotifyAudit(Vec<NotifyAuditRecord>),
    Doctor(DoctorReport),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PushEvent {
    StatusUpdate(Box<DaemonStatus>),
    DeviceEvent(EventRecord),
    NotifyResult(NotifyAuditRecord),
    LogLine {
        ts_epoch: f64,
        level: String,
        target: String,
        message: String,
    },
    ConfigReloaded {
        ok: bool,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub pid: u32,
    pub uptime_secs: u64,
    pub config_path: String,
    pub primary: LiveSnapshot,
    pub extras: Vec<LiveSnapshot>,
    pub shutdown: ShutdownStatus,
    pub active_source: String,
    pub web_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShutdownStatus {
    pub armed: bool,
    pub dry_run: bool,
    pub active_deadline_epoch: Option<f64>,
    pub grace_seconds: u64,
    pub cancel_available: bool,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BleDeviceInfo {
    pub name: String,
    pub address: String,
    pub rssi: Option<i16>,
    pub is_ecoflow: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub ts_epoch: f64,
    pub soc: Option<f64>,
    pub out_w: Option<f64>,
    pub in_w: Option<f64>,
    pub grid: Grid,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistorySummary {
    pub rows: u64,
    pub hours: f64,
    pub outages: u64,
    pub outage_minutes: f64,
    pub soc_min: Option<f64>,
    pub soc_last: Option<f64>,
    pub out_w_avg: Option<f64>,
    pub out_w_max: Option<f64>,
    pub est_wh: Option<f64>,
    pub first_time: Option<String>,
    pub last_time: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UptimeSlot {
    pub start_epoch: f64,
    pub end_epoch: f64,
    pub state: Grid,
    pub sample_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryResponse {
    pub summary: HistorySummary,
    pub points: Vec<HistoryPoint>,
    pub uptime_slots: Vec<UptimeSlot>,
    pub uptime_pct: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub ts_epoch: f64,
    pub time_local: String,
    pub device_id: String,
    pub kind: String,
    pub level: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotifyAuditRecord {
    pub id: i64,
    pub ts_epoch: f64,
    pub time_local: String,
    pub event_type: String,
    pub title: String,
    pub body: String,
    pub level: String,
    pub success: bool,
    pub results: Vec<ChannelDelivery>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelDelivery {
    pub channel: String,
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorReport {
    pub passed: usize,
    pub warned: usize,
    pub failed: usize,
    pub checks: Vec<DoctorCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_format_and_determinism() {
        let p = Path::new("/tmp/river3-test-nonexistent/config.toml");
        let name1 = pipe_name_for_config(p);
        let name2 = pipe_name_for_config(p);
        assert_eq!(name1, name2);
        assert!(name1.starts_with(r"\\.\pipe\river3-monitor-v3-"));
        let suffix = name1.trim_start_matches(r"\\.\pipe\river3-monitor-v3-");
        assert_eq!(suffix.len(), 12);
        assert!(suffix.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn ndjson_roundtrip_requests_and_events() {
        let env = RpcEnvelope {
            id: 42,
            request: IpcRequest::QueryHistory {
                device_id: Some("R3-SN123".into()),
                hours: 24.0,
                max_points: 240,
            },
        };
        let encoded = encode_ndjson(&env).unwrap();
        assert!(encoded.ends_with('\n'));
        let decoded: RpcEnvelope = decode_ndjson(&encoded).unwrap();
        assert_eq!(decoded.id, 42);
        match decoded.request {
            IpcRequest::QueryHistory {
                device_id,
                hours,
                max_points,
            } => {
                assert_eq!(device_id.as_deref(), Some("R3-SN123"));
                assert_eq!(hours, 24.0);
                assert_eq!(max_points, 240);
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let push = PushEvent::LogLine {
            ts_epoch: 1_700_000_000.5,
            level: "INFO".into(),
            target: "river3_daemon".into(),
            message: "connected".into(),
        };
        let line = encode_ndjson(&push).unwrap();
        assert!(line.contains(r#""event":"log_line""#));
        let back: PushEvent = decode_ndjson(&line).unwrap();
        match back {
            PushEvent::LogLine { level, .. } => assert_eq!(level, "INFO"),
            other => panic!("unexpected push: {other:?}"),
        }

        // Verify all list-carrying IpcPayload variants serialize and roundtrip cleanly.
        for reply in [
            RpcReply::ok(
                1,
                IpcPayload::BleScan(vec![BleDeviceInfo {
                    name: "EF-R3-001".into(),
                    address: "AA:BB:CC:DD:EE:FF".into(),
                    rssi: Some(-55),
                    is_ecoflow: true,
                }]),
            ),
            RpcReply::ok(
                2,
                IpcPayload::Events(vec![EventRecord {
                    id: 1,
                    ts_epoch: 1000.0,
                    time_local: "2026-01-01 00:00:00".into(),
                    device_id: "R3".into(),
                    kind: "outage".into(),
                    level: "error".into(),
                    title: "Outage".into(),
                    body: "Grid lost".into(),
                }]),
            ),
            RpcReply::ok(
                3,
                IpcPayload::NotifyAudit(vec![NotifyAuditRecord {
                    id: 1,
                    ts_epoch: 1000.0,
                    time_local: "2026-01-01 00:00:00".into(),
                    event_type: "test".into(),
                    title: "Test".into(),
                    body: "Body".into(),
                    level: "info".into(),
                    success: true,
                    results: vec![ChannelDelivery {
                        channel: "console".into(),
                        status: "ok".into(),
                        detail: "ok".into(),
                    }],
                }]),
            ),
        ] {
            let line = encode_ndjson(&reply).unwrap();
            let decoded: RpcReply = decode_ndjson(&line).unwrap();
            assert_eq!(decoded.id, reply.id);
            assert!(decoded.ok);
        }
    }
}
