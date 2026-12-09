//! EcoFlow OpenAPI request signing and quota projection.

use std::{collections::BTreeMap, fmt::Write};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

pub use crate::ProtocolError;
use crate::{json_envelope, successful_message, RawMetrics};

pub struct SignedHeaders {
    pub access_key: String,
    pub nonce: String,
    pub timestamp_ms: String,
    pub sign: String,
    pub query: String,
}

pub fn sign_request(
    access_key: &str,
    secret_key: &str,
    params: &BTreeMap<String, String>,
    nonce: u32,
    timestamp_ms: u64,
) -> SignedHeaders {
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let nonce = nonce.to_string();
    let timestamp_ms = timestamp_ms.to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret_key.as_bytes())
        .expect("HMAC accepts keys of any length");
    if !query.is_empty() {
        mac.update(query.as_bytes());
        mac.update(b"&");
    }
    mac.update(format!("accessKey={access_key}&nonce={nonce}&timestamp={timestamp_ms}").as_bytes());
    let mut sign = String::with_capacity(64);
    for byte in mac.finalize().into_bytes() {
        write!(sign, "{byte:02x}").expect("writing to a String succeeds");
    }
    SignedHeaders {
        access_key: access_key.to_owned(),
        nonce,
        timestamp_ms,
        sign,
        query,
    }
}

/// Validates and returns the complete OpenAPI response.
pub fn parse_openapi_envelope(body: &[u8]) -> Result<Value, ProtocolError> {
    let body = json_envelope(body)?;
    let ok_code = match body.get("code") {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_i64() == Some(0),
        Some(Value::String(s)) => matches!(s.as_str(), "0" | "None"),
        _ => false,
    };
    if !ok_code || !successful_message(&body) {
        return Err(ProtocolError::Rejected);
    }
    Ok(body)
}

fn flatten_object(data: &Value, prefix: &str, out: &mut RawMetrics) {
    if let Some(object) = data.as_object() {
        for (key, value) in object {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            if value.is_object() {
                flatten_object(value, &path, out);
            } else if let Some(number) = crate::proto::finite_number(value) {
                out.insert(path, number);
            }
        }
    }
}

pub fn flatten_quota(data: &Value) -> RawMetrics {
    let mut flat = RawMetrics::new();
    flatten_object(data, "", &mut flat);
    let mut aliases = RawMetrics::new();
    for (key, value) in &flat {
        let mut parts = key.rsplitn(3, '.');
        if let (Some(last), Some(second), Some(_)) = (parts.next(), parts.next(), parts.next()) {
            aliases.insert(format!("{second}.{last}"), *value);
        }
    }
    for (key, value) in aliases {
        flat.entry(key).or_insert(value);
    }
    flat
}
