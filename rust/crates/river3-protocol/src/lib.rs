#![forbid(unsafe_code)]
//! River3Monitor V3 wire protocols (Protobuf, BLE framing/ECDH/AES, EcoFlow App & OpenAPI).

pub mod app_auth;
pub mod ble_crypto;
pub mod frame;
pub mod openapi;
pub mod proto;
pub mod secp160r1;

pub use ble_crypto::CryptoError;
pub use proto::{
    decode_ble_payload, decode_json_quota, decode_mqtt, recognized_key, DecodeError, RawMetrics,
    TelemetryCache,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProtocolError {
    #[error("unsupported EcoFlow region host")]
    UnsupportedHost,
    #[error("invalid EcoFlow account or password")]
    InvalidLogin,
    #[error("invalid phone area code or number")]
    InvalidPhone,
    #[error("invalid EcoFlow JSON response")]
    InvalidJson,
    #[error("EcoFlow API rejected request")]
    Rejected,
    #[error("EcoFlow API response is missing data")]
    MissingData,
    #[error("invalid MQTT broker hostname")]
    InvalidBroker,
    #[error("MQTT TLS port unavailable")]
    InvalidTlsPort,
    #[error("invalid MQTT credentials")]
    InvalidCredentials,
}

fn json_envelope(body: &[u8]) -> Result<serde_json::Value, ProtocolError> {
    let body: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| ProtocolError::InvalidJson)?;
    if body.is_object() {
        Ok(body)
    } else {
        Err(ProtocolError::InvalidJson)
    }
}

fn successful_message(body: &serde_json::Value) -> bool {
    match body.get("message") {
        None => true,
        Some(serde_json::Value::String(message)) => {
            message.is_empty() || message.eq_ignore_ascii_case("success")
        }
        _ => false,
    }
}
