//! Configuration, V2 migration, Windows DPAPI secrets, SQLite WAL history, shutdown lease, and rotating logs.

pub mod config;
pub mod error;
pub mod lease;
pub mod logging;
pub mod secrets;
pub mod sqlite;

pub use config::{
    encrypt_config_file, AppriseConfig, BarkConfig, BleConfig, Config, DingtalkConfig,
    EcoflowConfig, ExtraDeviceConfig, FeishuConfig, HeartbeatConfig, LoadedConfig, MonitorConfig,
    NtfyConfig, PushConfig, PushplusConfig, SafetyConfig, ServerchanConfig, SmtpConfig,
    TelegramConfig, UiConfig, WebConfig, WebhookConfig, WecomConfig, WindowsToastConfig,
};
pub use error::StorageError;
pub use lease::{
    active_deadline, clear_lease, lease_path_for, load_lease, load_monitor_state, save_lease,
    save_monitor_state, LeaseState, MonitorStateJson, ShutdownLease,
};
pub use logging::{
    init_logging, init_logging_with_stream, LogEvent, LogHook, LogStream, RotatingFileWriter,
    DEFAULT_MAX_BYTES,
};
pub use secrets::{
    available as dpapi_available, protect, unprotect, SecretError, DPAPI_PREFIX, SECRET_PATHS,
};
pub use sqlite::{HistoryStore, SampleRow, V2Import};
