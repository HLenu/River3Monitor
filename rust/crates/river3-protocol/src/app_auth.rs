//! EcoFlow App login and MQTT certification payloads.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

pub use crate::ProtocolError;
use crate::{json_envelope, successful_message};

pub fn resolve_app_host(area: &str, explicit: Option<&str>) -> Result<&'static str, ProtocolError> {
    match explicit.map(str::trim).filter(|host| !host.is_empty()) {
        Some("api-cn.ecoflow.com") => Ok("api-cn.ecoflow.com"),
        Some("api.ecoflow.com") => Ok("api.ecoflow.com"),
        Some("api-e.ecoflow.com") => Ok("api-e.ecoflow.com"),
        Some("api-a.ecoflow.com") => Ok("api-a.ecoflow.com"),
        Some(_) => Err(ProtocolError::UnsupportedHost),
        None if area.trim().trim_start_matches('+').starts_with("86") => Ok("api-cn.ecoflow.com"),
        None => Ok("api.ecoflow.com"),
    }
}

pub fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn build_login_body(account: &str, password: &str, area: &str) -> Result<Value, ProtocolError> {
    let account = account.trim();
    if account.is_empty() || account.len() > 512 || password.is_empty() || password.len() > 4096 {
        return Err(ProtocolError::InvalidLogin);
    }
    let mut body = json!({
        "password": STANDARD.encode(password),
        "scene": "IOT_APP",
        "userType": "ECOFLOW"
    });
    if account.contains('@') {
        body["email"] = json!(account);
    } else {
        let area: String = area.chars().filter(char::is_ascii_digit).collect();
        let area = if area.is_empty() { "86" } else { &area };
        if area.len() > 3 {
            return Err(ProtocolError::InvalidPhone);
        }
        let phone: String = account.chars().filter(char::is_ascii_digit).collect();
        let phone = if phone.len() > area.len() + 9 {
            phone.strip_prefix(area).unwrap_or(&phone)
        } else {
            &phone
        };
        if !(6..=15).contains(&phone.len()) {
            return Err(ProtocolError::InvalidPhone);
        }
        body["phone"] = json!(phone);
        body["areaCode"] = json!(area);
    }
    Ok(body)
}

/// Returns the App's data object.
pub fn parse_envelope(body: &[u8]) -> Result<Value, ProtocolError> {
    let mut body = json_envelope(body)?;
    let ok_code = match body.get("code") {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => matches!(n.as_i64(), Some(0 | 200)),
        Some(Value::String(s)) => matches!(s.as_str(), "0" | "200"),
        _ => false,
    };
    if !ok_code || !successful_message(&body) {
        return Err(ProtocolError::Rejected);
    }
    let data = body["data"].take();
    if data.is_object() {
        Ok(data)
    } else {
        Err(ProtocolError::MissingData)
    }
}

pub struct MqttCredentials {
    pub broker: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub user_id: String,
}

fn string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn valid_broker(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub fn parse_mqtt_credentials(
    cert_data: &Value,
    user_id: String,
) -> Result<MqttCredentials, ProtocolError> {
    if !valid_identifier(&user_id) {
        return Err(ProtocolError::InvalidCredentials);
    }
    let broker = cert_data["url"]
        .as_str()
        .filter(|host| valid_broker(host))
        .ok_or(ProtocolError::InvalidBroker)?
        .to_owned();
    let port = string(&cert_data["port"])
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|&port| port != 0 && port != 1883)
        .ok_or(ProtocolError::InvalidTlsPort)?;
    let credential = |key: &str| {
        string(&cert_data[key])
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or(ProtocolError::InvalidCredentials)
    };
    Ok(MqttCredentials {
        broker,
        port,
        username: credential("certificateAccount")?,
        password: credential("certificatePassword")?,
        user_id,
    })
}

pub struct AppTopics {
    pub property: String,
    pub get: String,
    pub reply: String,
}

impl AppTopics {
    pub fn new(user_id: &str, sn: &str) -> Self {
        let get = format!("/app/{user_id}/{sn}/thing/property/get");
        Self {
            property: format!("/app/device/property/{sn}"),
            reply: format!("{get}_reply"),
            get,
        }
    }

    pub fn accepts(&self, topic: &str) -> bool {
        topic == self.property || topic == self.reply
    }
}
