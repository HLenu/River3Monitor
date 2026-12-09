//! Crash-safe shutdown lease and V2 `monitor_state.json` persistence.

use crate::error::StorageError;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Atomically writes `bytes` to `path` via a unique sibling temp file, `sync_all()`, and rename.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_result = (|| -> Result<(), StorageError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

/// Lifecycle state of a persisted shutdown lease.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseState {
    /// Write-ahead intent persisted immediately before invoking the OS shutdown command.
    Pending,
    /// Confirmed active OS shutdown countdown (default for legacy V2 leases omitting `state`).
    #[default]
    Active,
}

/// Persisted shutdown countdown lease matching V2 `ecoflow/service/safety.py` with two-phase state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShutdownLease {
    pub deadline_epoch: f64,
    pub command: String,
    pub cancel_command: String,
    pub grace: u64,
    #[serde(default)]
    pub cancel_shell: bool,
    #[serde(default)]
    pub state: LeaseState,
}

impl ShutdownLease {
    /// Returns `true` when the persisted lease contains all fields required to safely identify
    /// and manage a shutdown countdown owned by River3Monitor.
    pub fn is_complete(&self) -> bool {
        if !self.deadline_epoch.is_finite() || self.deadline_epoch <= 0.0 {
            return false;
        }
        if self.command.trim().is_empty() {
            return false;
        }
        if self.state == LeaseState::Pending && self.grace == 0 {
            return false;
        }
        true
    }
}

/// Returns the V2-compatible lease path `<state_file>.shutdown.lease.json`.
pub fn lease_path_for(state_file: &Path) -> PathBuf {
    let mut os = state_file.as_os_str().to_os_string();
    os.push(".shutdown.lease.json");
    PathBuf::from(os)
}

/// Atomically saves a shutdown lease alongside `state_file`.
pub fn save_lease(state_file: &Path, lease: &ShutdownLease) -> Result<(), StorageError> {
    let path = lease_path_for(state_file);
    let json = serde_json::to_vec(lease)?;
    atomic_write(&path, &json)
}

/// Loads a shutdown lease if present (`Ok(None)` if missing).
pub fn load_lease(state_file: &Path) -> Result<Option<ShutdownLease>, StorageError> {
    let path = lease_path_for(state_file);
    match fs::read(&path) {
        Ok(bytes) => {
            let lease: ShutdownLease = serde_json::from_slice(&bytes)?;
            Ok(Some(lease))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(StorageError::Io(err)),
    }
}

/// Removes the shutdown lease file if it exists.
pub fn clear_lease(state_file: &Path) -> Result<(), StorageError> {
    let path = lease_path_for(state_file);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StorageError::Io(err)),
    }
}

/// Validates whether a recovered lease deadline is still within the V2 active window:
/// `0 < remaining <= max(current_grace, lease.grace, 3600) + 60`.
pub fn active_deadline(lease: &ShutdownLease, current_grace: u64, now_epoch: f64) -> Option<f64> {
    if !lease.is_complete() || !now_epoch.is_finite() {
        return None;
    }
    let remaining = lease.deadline_epoch - now_epoch;
    let lease_grace = if lease.grace == 0 {
        current_grace
    } else {
        lease.grace
    };
    let max_window = (current_grace.max(lease_grace).max(3600) + 60) as f64;
    if remaining > 0.0 && remaining <= max_window {
        Some(lease.deadline_epoch)
    } else {
        None
    }
}

/// V2-compatible `state/monitor_state.json` schema.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorStateJson {
    pub grid_on: Option<bool>,
    pub offline: Option<bool>,
    pub updated_at: Option<String>,
    pub updated_ts: Option<f64>,
    pub grid_observed_at: Option<f64>,
    pub device: Option<String>,
    pub sn: Option<String>,
    pub source: Option<String>,
}

/// Loads `monitor_state.json` if it exists (`Ok(None)` if missing).
pub fn load_monitor_state(state_file: &Path) -> Result<Option<MonitorStateJson>, StorageError> {
    match fs::read(state_file) {
        Ok(bytes) => {
            let state: MonitorStateJson = serde_json::from_slice(&bytes)?;
            Ok(Some(state))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(StorageError::Io(err)),
    }
}

/// Atomically writes `monitor_state.json`.
pub fn save_monitor_state(state_file: &Path, state: &MonitorStateJson) -> Result<(), StorageError> {
    let json = serde_json::to_vec_pretty(state)?;
    atomic_write(state_file, &json)
}
