use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use reqwest::{header::RETRY_AFTER, Client, StatusCode, Url};
use river3_core::monitor::{Channel, Source};
use river3_protocol::{
    app_auth::valid_identifier,
    openapi::{flatten_quota, parse_openapi_envelope, sign_request},
    TelemetryCache,
};
use river3_storage::config::EcoflowConfig;
use serde_json::Value;

use crate::{http_client, lock, millis, unix_time, Provenance, SourceReading, TransportError};

const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);

pub struct OpenApiSource {
    client: Client,
    base_url: Url,
    access_key: String,
    secret_key: String,
    serial: String,
    preferred_name: String,
    timeout: Duration,
    cooldown: Mutex<Option<(Instant, Duration)>>,
}

pub(crate) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        && Url::parse(&format!("https://{host}/iot-open/sign/")).is_ok()
}

impl OpenApiSource {
    pub fn new(cfg: &EcoflowConfig, timeout: Duration) -> Result<Self, TransportError> {
        let host = cfg.host.trim();
        if !valid_host(host) {
            return Err(TransportError::Config("invalid OpenAPI host"));
        }
        let base_url = Url::parse(&format!("https://{host}/iot-open/sign/"))
            .map_err(|_| TransportError::Config("invalid OpenAPI host"))?;
        let access_key = cfg.access_key.trim();
        let secret_key = cfg.secret_key.trim();
        if access_key.is_empty() || secret_key.is_empty() {
            return Err(TransportError::Config("OpenAPI credentials are required"));
        }
        let serial = cfg.device_sn.trim();
        if !serial.is_empty() && !valid_identifier(serial) {
            return Err(TransportError::Config("invalid OpenAPI device serial"));
        }
        Ok(Self {
            client: http_client()?,
            base_url,
            access_key: access_key.to_owned(),
            secret_key: secret_key.to_owned(),
            serial: serial.to_owned(),
            preferred_name: cfg.device_name_match.trim().to_owned(),
            timeout,
            cooldown: Mutex::new(None),
        })
    }

    async fn request(
        &self,
        path: &str,
        params: BTreeMap<String, String>,
    ) -> Result<Value, TransportError> {
        if let Some((since, delay)) = *lock(&self.cooldown) {
            let remaining = delay.saturating_sub(since.elapsed());
            if !remaining.is_zero() {
                return Err(TransportError::RateLimited(remaining));
            }
        }

        let headers = sign_request(
            &self.access_key,
            &self.secret_key,
            &params,
            nonce()?,
            millis(unix_time()),
        );
        let mut url = self
            .base_url
            .join(path)
            .map_err(|_| TransportError::Config("invalid OpenAPI endpoint"))?;
        if !headers.query.is_empty() {
            url.set_query(Some(&headers.query));
        }
        let response = self
            .client
            .get(url)
            .timeout(self.timeout)
            .header("Accept", "application/json")
            .header("User-Agent", "ecoflow-ups-monitor/3.0")
            .header("accessKey", headers.access_key)
            .header("nonce", headers.nonce)
            .header("timestamp", headers.timestamp_ms)
            .header("sign", headers.sign)
            .send()
            .await
            .map_err(|_| TransportError::Network("OpenAPI"))?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let delay = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(retry_after)
                .unwrap_or(DEFAULT_COOLDOWN);
            let mut cooldown = lock(&self.cooldown);
            if cooldown
                .is_none_or(|(since, existing)| delay >= existing.saturating_sub(since.elapsed()))
            {
                *cooldown = Some((Instant::now(), delay));
            }
            return Err(TransportError::RateLimited(delay));
        }
        if !status.is_success() {
            return Err(TransportError::Http("OpenAPI", status.as_u16()));
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| TransportError::Network("OpenAPI"))?;
        parse_openapi_envelope(&body).map_err(|_| TransportError::Protocol("OpenAPI"))
    }

    /// Returns (serial, device name) pairs.
    pub async fn list_devices(&self) -> Result<Vec<(String, String)>, TransportError> {
        let response = self.request("device/list", BTreeMap::new()).await?;
        let devices = response["data"]
            .as_array()
            .ok_or(TransportError::Protocol("OpenAPI device list"))?;
        Ok(devices
            .iter()
            .filter_map(|entry| {
                let serial = entry["sn"]
                    .as_str()
                    .filter(|serial| valid_identifier(serial))?;
                let name = entry["deviceName"].as_str().unwrap_or_default();
                Some((serial.to_owned(), name.to_owned()))
            })
            .collect())
    }

    pub async fn poll(&mut self, at_ms: u64) -> Result<SourceReading, TransportError> {
        if self.serial.is_empty() {
            let devices = self.list_devices().await?;
            let selected = devices
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(&self.preferred_name))
                .or_else(|| devices.first())
                .ok_or(TransportError::Protocol("OpenAPI device list"))?;
            self.serial.clone_from(&selected.0);
        }
        let response = self
            .request(
                "device/quota/all",
                BTreeMap::from([("sn".into(), self.serial.clone())]),
            )
            .await?;
        let raw = flatten_quota(&response["data"]);
        let mut telemetry = TelemetryCache::default();
        telemetry.merge(raw.clone(), at_ms);
        let metrics = telemetry.snapshot(at_ms, 0);
        if metrics.latest().is_none() {
            return Err(TransportError::Protocol("OpenAPI quota"));
        }
        Ok(SourceReading {
            channel: Channel {
                source: Source::Public,
                generation: 1,
            },
            metrics,
            raw,
            intervening: Vec::new(),
            received_at_ms: at_ms,
            provenance: Provenance::QuotaReply,
        })
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    value
        .trim()
        .parse()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            let deadline = httpdate::parse_http_date(value).ok()?;
            Some(
                deadline
                    .duration_since(SystemTime::now())
                    .unwrap_or_default(),
            )
        })
}

fn nonce() -> Result<u32, TransportError> {
    const RANGE: u32 = 1_000_000 - 10_000 + 1;
    let mut bytes = [0; 4];
    loop {
        getrandom::getrandom(&mut bytes).map_err(|_| TransportError::Random)?;
        let value = u32::from_le_bytes(bytes);
        if value < u32::MAX - (u32::MAX % RANGE) {
            return Ok(10_000 + value % RANGE);
        }
    }
}
