//! Error types for `river3-storage`.

use crate::secrets::SecretError;

/// Unified storage error for config, secrets, SQLite history, lease, and logging.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("TOML edit error: {0}")]
    TomlEdit(#[from] toml_edit::TomlError),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("secret protection error: {0}")]
    Secret(#[from] SecretError),

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("invalid storage data: {0}")]
    InvalidData(String),
}
