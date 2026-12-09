use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{env, io::Read, time::Duration};

type R<T> = Result<T, &'static str>;
const MAX_RESPONSE: u64 = 1024 * 1024;

// No Debug implementation: these values contain credentials.
pub struct Config {
    host: String,
    account: String,
    password: String,
    area: String,
    pub sn: String,
}
pub struct Credentials {
    pub broker: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub user_id: String,
}

pub fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn host_for(area: &str, explicit: Option<&str>) -> R<String> {
    let host = explicit.filter(|s| !s.trim().is_empty()).map(str::trim)
        .unwrap_or(if area.trim_start_matches('+').starts_with("86") { "api-cn.ecoflow.com" } else { "api.ecoflow.com" });
    if !matches!(host, "api-cn.ecoflow.com" | "api.ecoflow.com" | "api-e.ecoflow.com" | "api-a.ecoflow.com") {
        return Err("unsupported EcoFlow region host");
    }
    Ok(host.to_owned())
}
impl Config {
    pub fn from_env() -> R<Self> {
        let account = env::var("RIVER3_APP_ACCOUNT").map_err(|_| "missing RIVER3_APP_ACCOUNT")?.trim().to_owned();
        let password = env::var("RIVER3_APP_PASSWORD").map_err(|_| "missing RIVER3_APP_PASSWORD")?;
        let sn = env::var("RIVER3_DEVICE_SN").map_err(|_| "missing RIVER3_DEVICE_SN")?.trim().to_owned();
        let area = env::var("RIVER3_APP_AREA_CODE").unwrap_or_else(|_| "86".into());
        let host = host_for(&area, env::var("RIVER3_APP_HOST").ok().as_deref())?;
        if account.is_empty() || account.len() > 512 || password.is_empty() || password.len() > 4096 || !identifier(&sn) {
            return Err("invalid account, password or serial");
        }
        Ok(Self { host, account, password, area, sn })
    }

    pub fn acquire(&self) -> R<Credentials> {
        let client = Client::builder().timeout(Duration::from_secs(20)).https_only(true)
            .redirect(reqwest::redirect::Policy::none()).user_agent("ecoflow-ups-monitor/2.0")
            .build().map_err(|_| "HTTP client initialization failed")?;
        let body = login_body(&self.account, &self.password, &self.area)?;
        let login = request(client.post(format!("https://{}/auth/login", self.host)).json(&body))?;
        let token = string(&login["token"]).filter(|s| !s.is_empty() && s.len() <= 8192).ok_or("login returned no token")?;
        let uid = string(&login["user"]["userId"]).filter(|s| identifier(s)).ok_or("invalid user ID")?;
        // Preserve the V2 App API's GET body rather than inventing a new API.
        let cert = request(client.get(format!("https://{}/iot-auth/app/certification", self.host))
            .bearer_auth(token).header("Content-Type", "application/json").body(format!("userId={uid}")))?;
        certificate(&cert, uid)
    }
}

fn request(builder: RequestBuilder) -> R<Value> {
    // Errors and server messages can contain account details, so never print
    // a full response or reqwest error.
    let response = builder.header("lang", "en_US").send().map_err(|_| "EcoFlow HTTPS request failed")?;
    if !response.status().is_success() { return Err("EcoFlow HTTPS status rejected"); }
    let mut bytes = Vec::new();
    response.take(MAX_RESPONSE + 1).read_to_end(&mut bytes).map_err(|_| "EcoFlow response read failed")?;
    if bytes.len() as u64 > MAX_RESPONSE { return Err("EcoFlow response too large"); }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid EcoFlow JSON response")?;
    envelope(body)
}
fn envelope(body: Value) -> R<Value> {
    let code = body.get("code");
    let ok_code = code.is_none() || code.is_some_and(Value::is_null) || code.and_then(string).is_some_and(|c| c == "0" || c == "200");
    let msg = body.get("message").and_then(string).unwrap_or_default();
    if !ok_code || !(msg.is_empty() || msg.eq_ignore_ascii_case("success")) { return Err("EcoFlow API rejected request"); }
    body.get("data").cloned().filter(|v| v.is_object()).ok_or("EcoFlow API missing data")
}
fn string(v: &Value) -> Option<String> {
    match v { Value::String(s) => Some(s.clone()), Value::Number(n) => Some(n.to_string()), _ => None }
}
fn certificate(v: &Value, user_id: String) -> R<Credentials> {
    let broker = string(&v["url"]).ok_or("certificate missing broker")?;
    // Broker is returned by the authenticated HTTPS endpoint. Enforce host
    // shape and use TLS regardless of port; never transmit a password in plain MQTT.
    if broker.is_empty() || broker.len() > 253 || !broker.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return Err("invalid MQTT broker");
    }
    let port: u16 = string(&v["port"]).and_then(|s| s.parse().ok()).filter(|p| *p != 0 && *p != 1883).ok_or("MQTT TLS port unavailable")?;
    let username = string(&v["certificateAccount"]).filter(|s| !s.is_empty() && s.len() <= 4096).ok_or("certificate missing username")?;
    let password = string(&v["certificatePassword"]).filter(|s| !s.is_empty() && s.len() <= 4096).ok_or("certificate missing password")?;
    Ok(Credentials { broker, port, username, password, user_id })
}

fn digits(s: &str) -> String { s.chars().filter(char::is_ascii_digit).collect() }
fn login_body(account: &str, password: &str, area: &str) -> R<Value> {
    let account = account.trim();
    let mut area = digits(area);
    if area.is_empty() { area = "86".into(); }
    let mut body = json!({"password":STANDARD.encode(password.as_bytes()), "scene":"IOT_APP", "userType":"ECOFLOW"});
    if account.contains('@') {
        body["email"] = json!(account);
    } else {
        if area.len() > 3 { return Err("set a valid 1-3 digit phone area code"); }
        let mut phone = digits(account);
        if phone.starts_with(&area) && phone.len() > area.len() + 9 { phone = phone[area.len()..].to_owned(); }
        if !(6..=15).contains(&phone.len()) { return Err("invalid phone number"); }
        body["phone"] = json!(phone);
        body["areaCode"] = json!(area);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v2_email_and_phone_payloads() {
        let mail = login_body("sample@example.invalid", "test", "86").unwrap();
        assert_eq!(mail["password"], "dGVzdA==");
        assert_eq!(mail["email"], "sample@example.invalid");
        assert!(mail.get("phone").is_none());
        let phone = login_body("+86 13800000000", "test", "+86").unwrap();
        assert_eq!(phone["phone"], "13800000000");
        assert_eq!(phone["areaCode"], "86");
    }
    #[test]
    fn region_is_explicit_and_bounded() {
        assert_eq!(host_for("86", None).unwrap(), "api-cn.ecoflow.com");
        assert_eq!(host_for("1", None).unwrap(), "api.ecoflow.com");
        assert_eq!(host_for("86", Some("api-e.ecoflow.com")).unwrap(), "api-e.ecoflow.com");
        assert!(host_for("86", Some("example.invalid")).is_err());
        assert!(!identifier("device/#"));
    }
    #[test]
    fn credential_response_requires_tls() {
        let mut v = json!({"url":"mqtt.example.invalid","port":"8883","certificateAccount":"dummy","certificatePassword":"dummy"});
        assert_eq!(certificate(&v, "123".into()).ok().unwrap().port, 8883);
        v["port"] = json!(1883);
        assert!(certificate(&v, "123".into()).is_err());
    }
    #[test]
    fn api_failure_cannot_be_mistaken_for_data() {
        assert!(envelope(json!({"code":0,"message":"success","data":{}})).is_ok());
        assert!(envelope(json!({"code":200,"message":"","data":{}})).is_ok());
        assert!(envelope(json!({"code":8513,"data":{}})).is_err());
        assert!(envelope(json!({"code":0,"data":null})).is_err());
        assert!(envelope(json!({"code":0,"message":"failed","data":{}})).is_err());
    }
}
