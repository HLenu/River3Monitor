//! V2-compatible TOML configuration, P2-11 legacy migration, comment-preserving atomic save,
//! backup rotation, and DPAPI secret handling.

use crate::error::StorageError;
use crate::lease::atomic_write;
use crate::secrets;
use chrono::Utc;
use river3_core::alerts::QuietHours;
use river3_core::grid::Rule;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub ecoflow: EcoflowConfig,
    pub monitor: MonitorConfig,
    pub safety: SafetyConfig,
    pub web: WebConfig,
    pub heartbeat: HeartbeatConfig,
    pub ble: BleConfig,
    pub push: PushConfig,
    pub ui: UiConfig,
    #[serde(default, rename = "device")]
    pub devices: Vec<ExtraDeviceConfig>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EcoflowConfig {
    pub source: String,
    pub app_email: String,
    pub app_password: String,
    pub app_area_code: String,
    pub access_key: String,
    pub secret_key: String,
    pub host: String,
    pub device_sn: String,
    pub device_name_match: String,
    pub app_host: String,
}

impl Default for EcoflowConfig {
    fn default() -> Self {
        Self {
            source: "auto".to_string(),
            app_email: String::new(),
            app_password: String::new(),
            app_area_code: "86".to_string(),
            access_key: String::new(),
            secret_key: String::new(),
            host: "api.ecoflow.com".to_string(),
            device_sn: String::new(),
            device_name_match: "RIVER 3".to_string(),
            app_host: String::new(),
        }
    }
}

impl EcoflowConfig {
    /// Returns the effective EcoFlow App API host matching V2 `Config.app_host`.
    pub fn effective_app_host(&self) -> &str {
        let explicit = self.app_host.trim();
        if !explicit.is_empty() {
            return explicit;
        }
        if self.app_area_code.trim().starts_with("86") {
            return "api-cn.ecoflow.com";
        }
        self.host.trim()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    pub poll_seconds: u64,
    pub confirm_samples: usize,
    pub grid_rule: String,
    pub ac_vol_threshold: f64,
    pub ac_power_threshold: f64,
    pub low_battery_thresholds: Vec<f64>,
    pub auto_safe_threshold: bool,
    pub capacity_wh: f64,
    pub low_battery_only_on_outage: bool,
    pub low_battery_hysteresis: f64,
    pub repeat_low_battery_minutes: u64,
    pub repeat_outage_minutes: u64,
    pub notify_recovery: bool,
    pub notify_on_start: bool,
    pub notify_device_offline_after: u32,
    pub quiet_hours: String,
    pub quiet_hours_min_soc: f64,
    pub history_file: String,
    pub digest_hour: i32,
    pub log_file: String,
    pub state_file: String,
    pub http_timeout: u64,
    pub db_file: String,
    pub retention_days: u32,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            poll_seconds: 10,
            confirm_samples: 2,
            grid_rule: "auto".to_string(),
            ac_vol_threshold: 100.0,
            ac_power_threshold: 5.0,
            low_battery_thresholds: vec![50.0, 30.0, 20.0, 10.0],
            auto_safe_threshold: true,
            capacity_wh: 245.0,
            low_battery_only_on_outage: true,
            low_battery_hysteresis: 3.0,
            repeat_low_battery_minutes: 10,
            repeat_outage_minutes: 30,
            notify_recovery: true,
            notify_on_start: false,
            notify_device_offline_after: 5,
            quiet_hours: String::new(),
            quiet_hours_min_soc: 10.0,
            history_file: "logs/history.csv".to_string(),
            digest_hour: 9,
            log_file: "logs/monitor.log".to_string(),
            state_file: "state/monitor_state.json".to_string(),
            http_timeout: 20,
            db_file: "state/river3.db".to_string(),
            retention_days: 90,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    pub auto_shutdown: bool,
    pub shutdown_at_soc: f64,
    pub grace_seconds: u64,
    pub only_on_outage: bool,
    pub dry_run: bool,
    pub cancel_on_power_restored: bool,
    pub command: String,
    pub cancel_command: String,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            auto_shutdown: false,
            shutdown_at_soc: 10.0,
            grace_seconds: 60,
            only_on_outage: true,
            dry_run: false,
            cancel_on_power_restored: true,
            command: String::new(),
            cancel_command: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    pub port: u16,
    pub token: String,
    pub bind: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 8765,
            token: String::new(),
            bind: "127.0.0.1".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeartbeatConfig {
    pub enabled: bool,
    pub port: u16,
    pub timeout_seconds: u64,
    pub allowed_senders: Vec<String>,
    pub token: String,
    pub note: String,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 9999,
            timeout_seconds: 3,
            allowed_senders: Vec::new(),
            token: String::new(),
            note: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BleConfig {
    pub enabled: bool,
    pub address: String,
    pub name: String,
    pub user_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PushConfig {
    pub channels: Vec<String>,
    pub wecom: WecomConfig,
    pub dingtalk: DingtalkConfig,
    pub feishu: FeishuConfig,
    pub serverchan: ServerchanConfig,
    pub pushplus: PushplusConfig,
    pub bark: BarkConfig,
    pub ntfy: NtfyConfig,
    pub telegram: TelegramConfig,
    pub webhook: WebhookConfig,
    pub smtp: SmtpConfig,
    pub windows_toast: WindowsToastConfig,
    pub apprise: AppriseConfig,
}

impl Default for PushConfig {
    fn default() -> Self {
        Self {
            channels: vec!["console".to_string()],
            wecom: WecomConfig::default(),
            dingtalk: DingtalkConfig::default(),
            feishu: FeishuConfig::default(),
            serverchan: ServerchanConfig::default(),
            pushplus: PushplusConfig::default(),
            bark: BarkConfig::default(),
            ntfy: NtfyConfig::default(),
            telegram: TelegramConfig::default(),
            webhook: WebhookConfig::default(),
            smtp: SmtpConfig::default(),
            windows_toast: WindowsToastConfig::default(),
            apprise: AppriseConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WecomConfig {
    pub webhook: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DingtalkConfig {
    pub webhook: String,
    pub keyword: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeishuConfig {
    pub webhook: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerchanConfig {
    pub sendkey: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PushplusConfig {
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarkConfig {
    pub server: String,
    pub key: String,
    pub sound: String,
    pub level: String,
}

impl Default for BarkConfig {
    fn default() -> Self {
        Self {
            server: "https://api.day.app".to_string(),
            key: String::new(),
            sound: "alarm".to_string(),
            level: "timeSensitive".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NtfyConfig {
    pub server: String,
    pub topic: String,
    pub token: String,
    pub priority: i32,
}

impl Default for NtfyConfig {
    fn default() -> Self {
        Self {
            server: "https://ntfy.sh".to_string(),
            topic: String::new(),
            token: String::new(),
            priority: 4,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramConfig {
    pub bot_token: String,
    pub chat_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhookConfig {
    pub url: String,
    pub method: String,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: "POST".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub security: String,
    pub username: String,
    pub password: String,
    pub from: String,
    pub to: String,
    pub subject_prefix: String,
}

impl Default for SmtpConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 465,
            security: "ssl".to_string(),
            username: String::new(),
            password: String::new(),
            from: String::new(),
            to: String::new(),
            subject_prefix: "[睿3 监控] ".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowsToastConfig {
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppriseConfig {
    pub urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub theme: String,
    pub effects: String,
    pub mini_bar: bool,
    pub mini_bar_pos: String,
    pub close_to_tray: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "auto".to_string(),
            effects: "smooth".to_string(),
            mini_bar: false,
            mini_bar_pos: String::new(),
            close_to_tray: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtraDeviceConfig {
    pub name: String,
    pub source: String,
    pub sn: String,
}

/// Loaded configuration with canonicalized path metadata and any DPAPI warnings.
#[derive(Clone, Debug)]
pub struct LoadedConfig {
    pub config: Config,
    pub path: PathBuf,
    pub base_dir: PathBuf,
    pub secret_warnings: Vec<String>,
    pub failed_secret_paths: Vec<String>,
}

impl LoadedConfig {
    /// Resolves `rel` relative to `self.base_dir` unless it is already absolute.
    pub fn resolve_path(&self, rel: &str) -> PathBuf {
        let p = Path::new(rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    /// Returns `true` if `dotted_path` (or any array element `dotted_path[i]`) failed DPAPI decryption.
    pub fn secret_failed(&self, dotted_path: &str) -> bool {
        let array_prefix = format!("{dotted_path}[");
        self.failed_secret_paths
            .iter()
            .any(|p| p == dotted_path || p.starts_with(&array_prefix))
    }

    /// Returns deduplicated lowercase push channels, appending `windows_toast` when enabled.
    pub fn effective_channels(&self) -> Vec<String> {
        let mut out = Vec::new();
        for ch in &self.config.push.channels {
            let norm = ch.trim().to_ascii_lowercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
        if self.config.push.windows_toast.enabled && !out.iter().any(|ch| ch == "windows_toast") {
            out.push("windows_toast".to_string());
        }
        out
    }

    /// Converts loaded config fields into `river3_core::monitor::Policy`.
    pub fn to_core_policy(&self) -> Result<river3_core::monitor::Policy, StorageError> {
        self.config.validate()?;
        let m = &self.config.monitor;
        let s = &self.config.safety;
        let e = &self.config.ecoflow;

        let rule = Rule::parse(m.grid_rule.trim()).ok_or_else(|| {
            StorageError::InvalidConfig(format!("invalid monitor.grid_rule: {}", m.grid_rule))
        })?;
        let confirm_samples = u32::try_from(m.confirm_samples).map_err(|_| {
            StorageError::InvalidConfig("monitor.confirm_samples exceeds u32::MAX".into())
        })?;
        let quiet_hours = if m.quiet_hours.trim().is_empty() {
            None
        } else {
            Some(QuietHours::parse(m.quiet_hours.trim()).ok_or_else(|| {
                StorageError::InvalidConfig(format!(
                    "invalid monitor.quiet_hours: {}",
                    m.quiet_hours
                ))
            })?)
        };
        let device_name = if e.device_name_match.trim().is_empty() {
            "RIVER 3".to_string()
        } else {
            e.device_name_match.trim().to_string()
        };

        let policy = river3_core::monitor::Policy {
            rule,
            voltage_threshold: m.ac_vol_threshold,
            power_threshold: m.ac_power_threshold,
            confirm_samples,
            low_confirm_samples: confirm_samples,
            max_age_ms: m
                .poll_seconds
                .saturating_mul(3)
                .max(30)
                .saturating_mul(1000),
            shutdown_max_age_ms: 30_000,
            capacity_wh: m.capacity_wh,
            low_battery_thresholds: m.low_battery_thresholds.clone(),
            auto_safe_threshold: m.auto_safe_threshold,
            low_battery_only_on_outage: m.low_battery_only_on_outage,
            low_battery_hysteresis: m.low_battery_hysteresis,
            repeat_low_battery_minutes: u32::try_from(m.repeat_low_battery_minutes)
                .unwrap_or(u32::MAX),
            repeat_outage_minutes: u32::try_from(m.repeat_outage_minutes).unwrap_or(u32::MAX),
            notify_recovery: m.notify_recovery,
            notify_device_offline_after: m.notify_device_offline_after,
            quiet_hours,
            quiet_hours_min_soc: m.quiet_hours_min_soc,
            auto_shutdown: s.auto_shutdown,
            only_on_outage: s.only_on_outage,
            shutdown_soc: s.shutdown_at_soc,
            cancel_on_power_restored: s.cancel_on_power_restored,
            dry_run: s.dry_run,
            device_name,
            scope: e.device_sn.trim().to_string(),
        };
        policy
            .validate()
            .map_err(|err| StorageError::InvalidConfig(err.to_string()))?;
        Ok(policy)
    }
}

impl Config {
    /// Loads a TOML config file, applying P2-11 legacy migration BEFORE defaults,
    /// decrypting DPAPI secrets (preserving ciphertext & recording warnings on error),
    /// and validating bounds.
    pub fn load(path: &Path) -> Result<LoadedConfig, StorageError> {
        let text = fs::read_to_string(path)?;
        let mut raw: toml::Value = toml::from_str(&text)?;

        migrate_legacy_toml(&mut raw);
        let (_, raw_warnings) = secrets::decrypt_toml_value(&mut raw);
        let failed_secret_paths: Vec<String> = raw_warnings
            .iter()
            .map(|(field, _)| field.clone())
            .collect();
        let secret_warnings = raw_warnings
            .into_iter()
            .map(|(field, err)| format!("{field}: {err}"))
            .collect();

        let config: Config = raw.try_into()?;
        config.validate()?;

        let abs_path = fs::canonicalize(path).unwrap_or_else(|_| {
            if path.is_absolute() {
                path.to_path_buf()
            } else if let Ok(cwd) = std::env::current_dir() {
                cwd.join(path)
            } else {
                path.to_path_buf()
            }
        });
        let base_dir = abs_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        Ok(LoadedConfig {
            config,
            path: abs_path,
            base_dir,
            secret_warnings,
            failed_secret_paths,
        })
    }

    /// Validates configuration invariants and value bounds.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.monitor.poll_seconds == 0 {
            return Err(StorageError::InvalidConfig(
                "monitor.poll_seconds must be >= 1".into(),
            ));
        }
        if self.monitor.confirm_samples == 0 {
            return Err(StorageError::InvalidConfig(
                "monitor.confirm_samples must be >= 1".into(),
            ));
        }
        if self.monitor.http_timeout == 0 {
            return Err(StorageError::InvalidConfig(
                "monitor.http_timeout must be >= 1".into(),
            ));
        }
        if Rule::parse(self.monitor.grid_rule.trim()).is_none() {
            return Err(StorageError::InvalidConfig(format!(
                "invalid monitor.grid_rule: {}",
                self.monitor.grid_rule
            )));
        }
        if !self.monitor.capacity_wh.is_finite() || self.monitor.capacity_wh <= 0.0 {
            return Err(StorageError::InvalidConfig(
                "monitor.capacity_wh must be > 0".into(),
            ));
        }
        if !self.monitor.ac_vol_threshold.is_finite() || self.monitor.ac_vol_threshold < 0.0 {
            return Err(StorageError::InvalidConfig(
                "monitor.ac_vol_threshold must be >= 0".into(),
            ));
        }
        if !self.monitor.ac_power_threshold.is_finite() || self.monitor.ac_power_threshold < 0.0 {
            return Err(StorageError::InvalidConfig(
                "monitor.ac_power_threshold must be >= 0".into(),
            ));
        }
        if !self
            .monitor
            .low_battery_thresholds
            .iter()
            .all(|v| v.is_finite() && (0.0..=100.0).contains(v))
        {
            return Err(StorageError::InvalidConfig(
                "monitor.low_battery_thresholds values must be in 0..=100".into(),
            ));
        }
        if !self.monitor.quiet_hours.trim().is_empty()
            && QuietHours::parse(self.monitor.quiet_hours.trim()).is_none()
        {
            return Err(StorageError::InvalidConfig(format!(
                "invalid monitor.quiet_hours (expected HH:MM-HH:MM): {}",
                self.monitor.quiet_hours
            )));
        }
        if !self.monitor.quiet_hours_min_soc.is_finite()
            || !(0.0..=100.0).contains(&self.monitor.quiet_hours_min_soc)
        {
            return Err(StorageError::InvalidConfig(
                "monitor.quiet_hours_min_soc must be in 0..=100".into(),
            ));
        }
        if !(-1..=23).contains(&self.monitor.digest_hour) {
            return Err(StorageError::InvalidConfig(
                "monitor.digest_hour must be in -1..=23".into(),
            ));
        }
        if self.monitor.retention_days == 0 {
            return Err(StorageError::InvalidConfig(
                "monitor.retention_days must be >= 1".into(),
            ));
        }
        if !self.safety.shutdown_at_soc.is_finite()
            || !(0.0..=100.0).contains(&self.safety.shutdown_at_soc)
        {
            return Err(StorageError::InvalidConfig(
                "safety.shutdown_at_soc must be in 0..=100".into(),
            ));
        }
        if self.web.enabled && self.web.port == 0 {
            return Err(StorageError::InvalidConfig(
                "web.port must be > 0 when web.enabled = true".into(),
            ));
        }
        if self.heartbeat.enabled && self.heartbeat.port == 0 {
            return Err(StorageError::InvalidConfig(
                "heartbeat.port must be > 0 when heartbeat.enabled = true".into(),
            ));
        }
        Ok(())
    }

    /// Persist local desktop controls without re-encrypting secrets or changing daemon policy.
    pub fn save_ui_atomic(path: &Path, ui: &UiConfig) -> Result<(), StorageError> {
        let existing = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut doc: toml_edit::DocumentMut = existing.parse()?;
        if !doc.as_table().contains_key("ui") {
            doc["ui"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let inline = doc["ui"].is_inline_table();
        let table = doc["ui"]
            .as_table_like_mut()
            .ok_or_else(|| StorageError::InvalidConfig("ui must be a table".into()))?;
        let values = toml::Value::try_from(ui)?;
        if let Some(values) = values.as_table() {
            apply_table_to_doc(table, values, inline);
        }
        let output = doc.to_string();
        if output == existing {
            return Ok(());
        }
        let parsed: toml::Value = toml::from_str(&output)?;
        let _: Config = parsed.try_into()?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        atomic_write(path, output.as_bytes())
    }

    /// Saves `cfg` to `path` atomically, preserving existing TOML comments via `toml_edit`.
    ///
    /// Security invariant: if the existing file on disk contains any plaintext secrets,
    /// no `.bak` backup is created. Otherwise rotates up to 3 `*.toml.<ts>.bak` backups.
    pub fn save_atomic(
        path: &Path,
        cfg: &Config,
        encrypt_secrets: bool,
        rotate_backups: bool,
    ) -> Result<(), StorageError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let mut cfg_val = toml::Value::try_from(cfg)?;
        if encrypt_secrets {
            secrets::encrypt_toml_value(&mut cfg_val)?;
        }

        let existing_text = match fs::read_to_string(path) {
            Ok(s) => Some(s),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(StorageError::Io(err)),
        };

        if let Some(ref old_text) = existing_text {
            let old_has_plaintext = toml::from_str::<toml::Value>(old_text)
                .map(|v| secrets::has_plaintext_secrets(&v))
                .unwrap_or(true);
            if rotate_backups && !old_has_plaintext {
                create_and_rotate_backup(path, old_text)?;
            }
        }

        let output_text = if let Some(old_text) = existing_text {
            let mut doc: toml_edit::DocumentMut = old_text.parse()?;
            if let Some(table) = cfg_val.as_table() {
                apply_table_to_doc(doc.as_table_mut(), table, false);
            }
            doc.to_string()
        } else {
            if let Some(table) = cfg_val.as_table_mut() {
                if table
                    .get("device")
                    .and_then(|v| v.as_array())
                    .is_some_and(Vec::is_empty)
                {
                    table.remove("device");
                }
            }
            toml::to_string_pretty(&cfg_val)?
        };

        // Verify the rendered TOML parses back into a valid Config before replacing disk file.
        let parsed_back: toml::Value = toml::from_str(&output_text)?;
        let _: Config = parsed_back.try_into()?;

        atomic_write(path, output_text.as_bytes())
    }
}

/// Applies P2-11 legacy migrations before defaults are merged.
/// Explicit new fields (even empty strings) always take precedence.
fn migrate_legacy_toml(root: &mut toml::Value) {
    let Some(top) = root.as_table_mut() else {
        return;
    };

    // Extract legacy [quiet_hours] values before borrowing monitor mutably.
    let (legacy_qh_range, legacy_qh_min_soc) =
        match top.get("quiet_hours").and_then(|v| v.as_table()) {
            Some(qh) => (qh.get("time_range").cloned(), qh.get("min_soc").cloned()),
            None => (None, None),
        };

    // Ensure [ecoflow] migration: device_name -> device_name_match (only if absent).
    if let Some(ecoflow) = top.get_mut("ecoflow").and_then(|v| v.as_table_mut()) {
        if !ecoflow.contains_key("device_name_match") {
            if let Some(legacy_name) = ecoflow.get("device_name").cloned() {
                ecoflow.insert("device_name_match".to_string(), legacy_name);
            }
        }
    }

    // Ensure [monitor] migrations: battery_wh -> capacity_wh; [quiet_hours].* -> monitor.*.
    let need_monitor = top.get("monitor").is_some_and(|v| v.is_table())
        || legacy_qh_range.is_some()
        || legacy_qh_min_soc.is_some();
    if need_monitor {
        if !top.get("monitor").is_some_and(|v| v.is_table()) {
            top.insert(
                "monitor".to_string(),
                toml::Value::Table(toml::map::Map::new()),
            );
        }
        if let Some(monitor) = top.get_mut("monitor").and_then(|v| v.as_table_mut()) {
            if !monitor.contains_key("capacity_wh") {
                if let Some(legacy_wh) = monitor.get("battery_wh").cloned() {
                    monitor.insert("capacity_wh".to_string(), legacy_wh);
                }
            }
            if !monitor.contains_key("quiet_hours") {
                if let Some(range) = legacy_qh_range {
                    monitor.insert("quiet_hours".to_string(), range);
                }
            }
            if !monitor.contains_key("quiet_hours_min_soc") {
                if let Some(min_soc) = legacy_qh_min_soc {
                    monitor.insert("quiet_hours_min_soc".to_string(), min_soc);
                }
            }
        }
    }
}

fn create_and_rotate_backup(path: &Path, old_text: &str) -> Result<(), StorageError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());

    let ts_ms = Utc::now().timestamp_millis();
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed) % 1000;
    let backup_name = format!("{file_name}.{ts_ms}{seq:03}.bak");
    let backup_path = parent.join(backup_name);
    atomic_write(&backup_path, old_text.as_bytes())?;

    let prefix = format!("{file_name}.");
    let mut backups: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".bak") {
            backups.push((name, entry.path()));
        }
    }
    backups.sort_by(|a, b| a.0.cmp(&b.0));
    if backups.len() > 3 {
        let remove_count = backups.len() - 3;
        for (_, old_bak) in backups.into_iter().take(remove_count) {
            let _ = fs::remove_file(old_bak);
        }
    }
    Ok(())
}

fn toml_value_to_edit_value(val: &toml::Value) -> toml_edit::Value {
    match val {
        toml::Value::String(s) => toml_edit::Value::from(s.as_str()),
        toml::Value::Integer(i) => toml_edit::Value::from(*i),
        toml::Value::Float(f) => {
            if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64 {
                // Keep clean integer-looking floats readable when updating, or float:
                // Actually use float if original was float, handled at callsite.
                toml_edit::Value::from(*f)
            } else {
                toml_edit::Value::from(*f)
            }
        }
        toml::Value::Boolean(b) => toml_edit::Value::from(*b),
        toml::Value::Datetime(dt) => match dt.to_string().parse::<toml_edit::Datetime>() {
            Ok(edit_dt) => toml_edit::Value::from(edit_dt),
            Err(_) => toml_edit::Value::from(dt.to_string()),
        },
        toml::Value::Array(arr) => {
            let mut out = toml_edit::Array::new();
            for item in arr {
                out.push(toml_value_to_edit_value(item));
            }
            toml_edit::Value::Array(out)
        }
        toml::Value::Table(tbl) => {
            let mut inline = toml_edit::InlineTable::new();
            for (k, v) in tbl {
                inline.insert(k, toml_value_to_edit_value(v));
            }
            toml_edit::Value::InlineTable(inline)
        }
    }
}

fn apply_table_to_doc(
    doc_table: &mut dyn toml_edit::TableLike,
    src: &toml::map::Map<String, toml::Value>,
    is_inline: bool,
) {
    for (key, val) in src {
        match val {
            toml::Value::Table(sub_src) => {
                if let Some(existing) = doc_table.get_mut(key) {
                    let child_inline = is_inline || existing.as_inline_table().is_some();
                    if let Some(sub_doc) = existing.as_table_like_mut() {
                        apply_table_to_doc(sub_doc, sub_src, child_inline);
                        continue;
                    }
                    if is_inline {
                        *existing = toml_edit::Item::Value(toml_value_to_edit_value(val));
                        continue;
                    }
                    let mut new_tbl = toml_edit::Table::new();
                    new_tbl.set_implicit(false);
                    *existing = toml_edit::Item::Table(new_tbl);
                    if let Some(sub_doc) = existing.as_table_like_mut() {
                        apply_table_to_doc(sub_doc, sub_src, false);
                    }
                } else if is_inline {
                    doc_table.insert(key, toml_edit::Item::Value(toml_value_to_edit_value(val)));
                } else {
                    let mut new_tbl = toml_edit::Table::new();
                    new_tbl.set_implicit(false);
                    doc_table.insert(key, toml_edit::Item::Table(new_tbl));
                    if let Some(sub_doc) = doc_table
                        .get_mut(key)
                        .and_then(|item| item.as_table_like_mut())
                    {
                        apply_table_to_doc(sub_doc, sub_src, false);
                    }
                }
            }
            toml::Value::Array(arr)
                if !is_inline && !arr.is_empty() && arr.iter().all(|v| v.is_table()) =>
            {
                let mut aot = toml_edit::ArrayOfTables::new();
                for item in arr {
                    if let Some(tbl_map) = item.as_table() {
                        let mut t = toml_edit::Table::new();
                        apply_table_to_doc(&mut t, tbl_map, false);
                        aot.push(t);
                    }
                }
                doc_table.insert(key, toml_edit::Item::ArrayOfTables(aot));
            }
            toml::Value::Array(arr) if key == "device" && arr.is_empty() => {
                doc_table.remove(key);
            }
            scalar_or_array => {
                let mut new_val = toml_value_to_edit_value(scalar_or_array);
                if let Some(existing) = doc_table.get_mut(key) {
                    if let Some(old_val) = existing.as_value() {
                        // Preserve existing inline/leading comments & integer vs float style when unchanged numerically.
                        if let (Some(old_i), toml::Value::Float(new_f)) =
                            (old_val.as_integer(), scalar_or_array)
                        {
                            if (*new_f - old_i as f64).abs() < f64::EPSILON {
                                new_val = toml_edit::Value::from(old_i);
                            }
                        }
                        *new_val.decor_mut() = old_val.decor().clone();
                    }
                    *existing = toml_edit::Item::Value(new_val);
                } else {
                    doc_table.insert(key, toml_edit::Item::Value(new_val));
                }
            }
        }
    }
}

/// In-place encrypts or decrypts secrets inside an existing TOML file on disk,
/// preserving comments and formatting. Returns the number of values modified.
pub fn encrypt_config_file(path: &Path, decrypt: bool) -> Result<usize, StorageError> {
    let text = fs::read_to_string(path)?;
    let mut doc: toml_edit::DocumentMut = text.parse()?;
    let count = if decrypt {
        let (decrypted, mut warnings) = secrets::decrypt_document(&mut doc);
        if !warnings.is_empty() {
            let (_, err) = warnings.remove(0);
            return Err(StorageError::Secret(err));
        }
        decrypted
    } else {
        secrets::encrypt_document(&mut doc)?
    };
    if count > 0 {
        atomic_write(path, doc.to_string().as_bytes())?;
    }
    Ok(count)
}
