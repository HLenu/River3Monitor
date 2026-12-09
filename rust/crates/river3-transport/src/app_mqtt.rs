use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use reqwest::{Client, RequestBuilder};
use river3_core::monitor::Source;
use river3_protocol::{
    app_auth::{
        build_login_body, parse_envelope, parse_mqtt_credentials, resolve_app_host,
        valid_identifier, AppTopics, MqttCredentials,
    },
    decode_json_quota, decode_mqtt, RawMetrics,
};
use river3_storage::config::EcoflowConfig;
use rumqttc::{
    AsyncClient, ConnectReturnCode, ConnectionError, Event, MqttOptions, Outgoing, Packet, QoS,
    SubscribeFilter, SubscribeReasonCode, Transport,
};
use serde_json::Value;
use tokio::{sync::watch, time};
use uuid::Uuid;

use crate::{
    cancelled, http_client, lock, monotonic_ms, Cache, LiveHistory, Provenance, SourceReading,
    TransportError, Worker,
};

const APP_LOGIN: &str = "App login";
const APP_CERTIFICATION: &str = "App MQTT certification";
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
const RENEW_INTERVAL: Duration = Duration::from_secs(60);
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const MAX_PACKET_SIZE: usize = 1024 * 1024;
const QUOTA_REQUEST: &[u8] =
    br#"{"version":"1.1","moduleType":0,"operateType":"latestQuotas","params":{}}"#;

async fn request(
    make_request: impl Fn() -> RequestBuilder,
    operation: &'static str,
) -> Result<Value, TransportError> {
    for delay in [2, 4, 0] {
        let error = match make_request().send().await {
            Ok(response) if response.status().is_success() => match response.bytes().await {
                Ok(body) => {
                    return parse_envelope(&body).map_err(|_| TransportError::Protocol(operation));
                }
                Err(_) => TransportError::Network(operation),
            },
            Ok(response) => {
                let status = response.status().as_u16();
                if status < 500 {
                    return Err(TransportError::Http(operation, status));
                }
                TransportError::Http(operation, status)
            }
            Err(error) if error.is_builder() || error.is_redirect() => {
                return Err(TransportError::Network(operation));
            }
            Err(_) => TransportError::Network(operation),
        };
        if delay == 0 {
            return Err(error);
        }
        time::sleep(Duration::from_secs(delay)).await;
    }
    unreachable!("the final HTTP attempt returns")
}

async fn login(
    client: &Client,
    cfg: &EcoflowConfig,
    timeout: Duration,
) -> Result<(&'static str, Value, String), TransportError> {
    let host = resolve_app_host(&cfg.app_area_code, Some(&cfg.app_host))
        .map_err(|_| TransportError::Config("unsupported App API host"))?;
    let body = build_login_body(&cfg.app_email, &cfg.app_password, &cfg.app_area_code)
        .map_err(|_| TransportError::Config("invalid App login credentials"))?;
    let url = format!("https://{host}/auth/login");
    let data = request(
        || {
            client
                .post(&url)
                .timeout(timeout)
                .header("lang", "en_US")
                .header("User-Agent", "ecoflow-ups-monitor/3.0")
                .json(&body)
        },
        APP_LOGIN,
    )
    .await?;
    let user_id = match &data["user"]["userId"] {
        Value::String(id) => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => return Err(TransportError::Protocol(APP_LOGIN)),
    };
    if !valid_identifier(&user_id) {
        return Err(TransportError::Protocol(APP_LOGIN));
    }
    Ok((host, data, user_id))
}

/// The HTTP client must use HTTPS and disable redirects.
pub async fn acquire_credentials(
    client: &Client,
    cfg: &EcoflowConfig,
    timeout: Duration,
) -> Result<MqttCredentials, TransportError> {
    let (host, data, user_id) = login(client, cfg, timeout).await?;
    let token = data["token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or(TransportError::Protocol(APP_LOGIN))?;
    let url = format!("https://{host}/iot-auth/app/certification");
    let cert = request(
        || {
            client
                .get(&url)
                .timeout(timeout)
                .header("lang", "en_US")
                .header("User-Agent", "ecoflow-ups-monitor/3.0")
                .bearer_auth(token)
                .form(&[("userId", &user_id)])
        },
        APP_CERTIFICATION,
    )
    .await?;
    parse_mqtt_credentials(&cert, user_id).map_err(|_| TransportError::Protocol(APP_CERTIFICATION))
}

pub async fn fetch_user_id(
    cfg: &EcoflowConfig,
    timeout: Duration,
) -> Result<String, TransportError> {
    let (_, _, user_id) = login(&http_client()?, cfg, timeout).await?;
    Ok(user_id)
}

#[derive(Default)]
struct State {
    extra_latest: Option<Arc<Mutex<Option<SourceReading>>>>,
    general: Cache,
    live: Cache,
    history: LiveHistory,
    generation: u64,
}

impl State {
    fn reset(&mut self, connected: bool) {
        let extra_latest = self.extra_latest.take();
        if let Some(latest) = &extra_latest {
            *lock(latest) = None;
        }
        *self = Self {
            extra_latest,
            generation: self.generation.saturating_add(u64::from(connected)),
            ..Self::default()
        };
    }
}

pub struct AppMqttSource {
    state: Arc<Mutex<State>>,
    worker: Worker,
}

impl AppMqttSource {
    pub async fn start(
        cfg: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
    ) -> Result<Self, TransportError> {
        Self::start_with_cache(cfg, timeout, origin, None).await
    }

    pub(crate) async fn start_with_cache(
        cfg: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
        extra_latest: Option<Arc<Mutex<Option<SourceReading>>>>,
    ) -> Result<Self, TransportError> {
        if !valid_identifier(cfg.device_sn.trim()) {
            return Err(TransportError::Config("invalid App device serial"));
        }
        let http = http_client()?;
        let login_at = time::Instant::now();
        let credentials = acquire_credentials(&http, cfg, timeout).await?;
        let state = Arc::new(Mutex::new(State {
            extra_latest,
            ..State::default()
        }));
        let worker_state = Arc::clone(&state);
        let cfg = cfg.clone();
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let worker = AppWorker {
                http,
                cfg,
                timeout,
                origin,
                state: worker_state,
            };
            tokio::select! {
                biased;
                () = cancelled(&mut stopping) => {}
                () = worker.run(credentials, login_at) => {}
            }
            lock(&worker.state).reset(false);
        });
        Ok(Self {
            state,
            worker: Worker { stop, task },
        })
    }

    pub fn read_latest(
        &self,
        now_ms: u64,
        max_age_ms: u64,
        live_only: bool,
    ) -> Option<SourceReading> {
        let mut state = lock(&self.state);
        let generation = state.generation;
        let cache = if live_only {
            &mut state.live
        } else {
            &mut state.general
        };
        let mut reading = cache.reading(Source::App, generation, now_ms, max_age_ms)?;
        state.history.drain_into(&mut reading, now_ms, max_age_ms);
        Some(reading)
    }

    pub async fn stop(self) {
        self.worker.stop().await;
    }
}

struct AppWorker {
    http: Client,
    cfg: EcoflowConfig,
    timeout: Duration,
    origin: Instant,
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Eq, PartialEq)]
enum Disconnect {
    Network,
    Authentication,
    Subscription,
}

impl AppWorker {
    async fn run(&self, mut credentials: MqttCredentials, mut login_at: time::Instant) {
        let mut backoff = RETRY_MIN;
        loop {
            let mut connected_at = None;
            let failure = self.session(&credentials, &mut connected_at).await;
            lock(&self.state).reset(false);
            if connected_at.is_some_and(|at| at.elapsed() >= RETRY_MAX) {
                backoff = RETRY_MIN;
            }
            tracing::warn!(
                ?failure,
                retry_secs = backoff.as_secs(),
                "App MQTT disconnected; scheduling reconnect"
            );
            time::sleep(backoff).await;
            backoff = (backoff * 2).min(RETRY_MAX);

            if failure == Disconnect::Authentication {
                loop {
                    time::sleep_until(login_at + RENEW_INTERVAL).await;
                    login_at = time::Instant::now();
                    match acquire_credentials(&self.http, &self.cfg, self.timeout).await {
                        Ok(renewed) => {
                            credentials = renewed;
                            break;
                        }
                        Err(error) => tracing::warn!(%error, "App MQTT credential renewal failed"),
                    }
                }
            }
        }
    }

    async fn session(
        &self,
        credentials: &MqttCredentials,
        connected_at: &mut Option<time::Instant>,
    ) -> Disconnect {
        let topics = AppTopics::new(&credentials.user_id, self.cfg.device_sn.trim());
        let uuid = Uuid::new_v4().simple().to_string().to_ascii_uppercase();
        let client_id = format!("ANDROID_{uuid}_{}", credentials.user_id);
        let mut options = MqttOptions::new(client_id, &credentials.broker, credentials.port);
        options
            .set_transport(Transport::tls_with_default_config())
            .set_credentials(&credentials.username, &credentials.password)
            .set_keep_alive(Duration::from_secs(20))
            .set_clean_session(true)
            .set_max_packet_size(MAX_PACKET_SIZE, MAX_PACKET_SIZE);
        let (client, mut event_loop) = AsyncClient::new(options, 8);
        let mut subscription = None;
        let mut subscribed = false;
        let mut refresh_at = time::Instant::now();

        loop {
            let event = {
                // Keep polling the same future while scheduling a quota request.
                let poll = event_loop.poll();
                tokio::pin!(poll);
                loop {
                    tokio::select! {
                        event = &mut poll => break event,
                        () = time::sleep_until(refresh_at), if connected_at.is_some() => {
                            if !subscribed {
                                return Disconnect::Subscription;
                            }
                            if !refresh_quotas(&client, &topics) {
                                return Disconnect::Network;
                            }
                            refresh_at = time::Instant::now() + REFRESH_INTERVAL;
                        }
                    }
                }
            };
            match event {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    let now = time::Instant::now();
                    *connected_at = Some(now);
                    refresh_at = now + self.timeout;
                    lock(&self.state).reset(true);
                    let filters = [&topics.property, &topics.reply]
                        .map(|topic| SubscribeFilter::new(topic.clone(), QoS::AtMostOnce));
                    if client.try_subscribe_many(filters).is_err() {
                        return Disconnect::Subscription;
                    }
                }
                Ok(Event::Outgoing(Outgoing::Subscribe(id))) => subscription = Some(id),
                Ok(Event::Incoming(Packet::SubAck(ack))) => {
                    if subscription.take() != Some(ack.pkid)
                        || ack.return_codes.len() != 2
                        || ack.return_codes.contains(&SubscribeReasonCode::Failure)
                    {
                        return Disconnect::Subscription;
                    }
                    if !refresh_quotas(&client, &topics) {
                        return Disconnect::Network;
                    }
                    subscribed = true;
                    tracing::info!(
                        broker = %credentials.broker,
                        port = credentials.port,
                        "App MQTT subscribed; awaiting device telemetry"
                    );
                    refresh_at = time::Instant::now() + REFRESH_INTERVAL;
                }
                Ok(Event::Incoming(Packet::Publish(packet))) if subscribed && !packet.retain => {
                    let Some((raw, provenance)) =
                        decode_app_publish(&topics, &packet.topic, &packet.payload)
                    else {
                        continue;
                    };
                    let at_ms = monotonic_ms(self.origin);
                    let mut state = lock(&self.state);
                    if provenance == Provenance::LiveDevice {
                        state.live.merge(raw.clone(), at_ms, provenance);
                        let sample = state.live.telemetry.snapshot(at_ms, 0);
                        state.history.push(sample);
                    }
                    state.general.merge(raw, at_ms, provenance);
                    if let Some(latest) = state.extra_latest.clone() {
                        let generation = state.generation;
                        let mut reading =
                            state
                                .general
                                .reading(Source::App, generation, at_ms, u64::MAX);
                        if let Some(reading) = &mut reading {
                            state.history.clone().drain_into(reading, at_ms, u64::MAX);
                        }
                        *lock(&latest) = reading;
                    }
                    refresh_at = time::Instant::now() + REFRESH_INTERVAL;
                }
                Ok(_) => {}
                Err(ConnectionError::ConnectionRefused(
                    ConnectReturnCode::BadUserNamePassword | ConnectReturnCode::NotAuthorized,
                )) => {
                    tracing::warn!("App MQTT rejected credentials; will renew");
                    return Disconnect::Authentication;
                }
                Err(error) => {
                    tracing::warn!(%error, "App MQTT connection error");
                    return Disconnect::Network;
                }
            }
        }
    }
}

/// Decodes an App publish and identifies which cache it can update.
pub fn decode_app_publish(
    topics: &AppTopics,
    topic: &str,
    payload: &[u8],
) -> Option<(RawMetrics, Provenance)> {
    let (raw, provenance) = if topic == topics.property {
        let binary = decode_mqtt(payload).unwrap_or_default();
        let raw = if binary.is_empty() {
            decode_json_quota(payload)
        } else {
            binary
        };
        (raw, Provenance::LiveDevice)
    } else if topic == topics.reply {
        let quota = decode_json_quota(payload);
        let raw = if quota.is_empty() {
            decode_mqtt(payload).unwrap_or_default()
        } else {
            quota
        };
        (raw, Provenance::QuotaReply)
    } else {
        return None;
    };
    (!raw.is_empty()).then_some((raw, provenance))
}

fn refresh_quotas(client: &AsyncClient, topics: &AppTopics) -> bool {
    client
        .try_publish(&topics.get, QoS::AtMostOnce, false, QUOTA_REQUEST)
        .is_ok()
}
