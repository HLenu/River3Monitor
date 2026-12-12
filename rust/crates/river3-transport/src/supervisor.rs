use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use river3_core::monitor::{Channel, Source};
use river3_protocol::RawMetrics;
use river3_storage::config::{Config, EcoflowConfig, ExtraDeviceConfig, HeartbeatConfig};
use tokio::{sync::watch, task::JoinHandle, time};

use crate::{
    app_mqtt::AppMqttSource, ble::BleSource, cancelled, heartbeat::HeartbeatListener,
    local_ups::read_local_ups, lock, monotonic_ms, openapi::OpenApiSource, Provenance,
    SourceReading, TransportError, Worker,
};

const FALLBACK_GRACE: Duration = Duration::from_secs(60);
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(120);

pub fn resolve_source(cfg: &Config) -> Result<Source, TransportError> {
    resolve_selection(cfg, &cfg.ecoflow.source)
}

fn has_app_credentials(cfg: &EcoflowConfig) -> bool {
    !cfg.app_email.trim().is_empty() && !cfg.app_password.is_empty()
}

fn has_openapi_credentials(cfg: &EcoflowConfig) -> bool {
    !cfg.access_key.trim().is_empty() && !cfg.secret_key.trim().is_empty()
}

fn resolve_selection(cfg: &Config, selection: &str) -> Result<Source, TransportError> {
    match selection.trim().to_ascii_lowercase().as_str() {
        "auto" if cfg.ble.enabled && !cfg.ble.address.trim().is_empty() => Ok(Source::Ble),
        "auto" if has_app_credentials(&cfg.ecoflow) => Ok(Source::App),
        "auto" if has_openapi_credentials(&cfg.ecoflow) => Ok(Source::Public),
        "auto" => Err(TransportError::Config(
            "auto has no configured telemetry source",
        )),
        "ble" => Ok(Source::Ble),
        "app" => Ok(Source::App),
        "public" => Ok(Source::Public),
        "local" => Ok(Source::Local),
        "heartbeat" => Ok(Source::Heartbeat),
        _ => Err(TransportError::Config("unknown telemetry source")),
    }
}

fn heartbeat_senders(cfg: &HeartbeatConfig) -> Result<Vec<IpAddr>, TransportError> {
    cfg.allowed_senders
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::parse::<IpAddr>)
        .collect::<Result<_, _>>()
        .map_err(|_| TransportError::Config("invalid heartbeat sender IP"))
}

fn heartbeat_token(cfg: &HeartbeatConfig) -> Option<String> {
    let token = cfg.token.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

async fn bind_heartbeat(
    cfg: &HeartbeatConfig,
    origin: Instant,
) -> Result<HeartbeatListener, TransportError> {
    HeartbeatListener::bind_with_origin(
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, cfg.port)),
        Duration::from_secs(cfg.timeout_seconds),
        heartbeat_senders(cfg)?,
        heartbeat_token(cfg),
        origin,
    )
    .await
}

enum Primary {
    Ble(BleSource),
    App(AppMqttSource),
    Public(Box<OpenApiSource>),
    Local,
    Heartbeat,
}

impl Primary {
    async fn start(
        cfg: &Config,
        source: Source,
        origin: Instant,
        base_dir: &Path,
    ) -> Result<Self, TransportError> {
        let timeout = Duration::from_secs(cfg.monitor.http_timeout);
        match source {
            Source::Ble => Ok(Self::Ble(BleSource::start_with_cache_dir(
                &cfg.ble,
                &cfg.ecoflow,
                timeout,
                origin,
                base_dir,
            )?)),
            Source::App => Ok(Self::App(
                AppMqttSource::start(&cfg.ecoflow, timeout, origin).await?,
            )),
            Source::Public => Ok(Self::Public(Box::new(OpenApiSource::new(
                &cfg.ecoflow,
                timeout,
            )?))),
            Source::Local => Ok(Self::Local),
            Source::Heartbeat => Ok(Self::Heartbeat),
        }
    }

    async fn stop(self) {
        match self {
            Self::Ble(ble) => ble.stop().await,
            Self::App(app) => app.stop().await,
            Self::Public(_) | Self::Local | Self::Heartbeat => {}
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum BleRoute {
    Ble,
    Wait,
    StartApp,
    ReadApp,
}

fn ble_route(ble_fresh: bool, app_started: bool, ready_to_start: bool) -> BleRoute {
    if ble_fresh {
        BleRoute::Ble
    } else if app_started {
        BleRoute::ReadApp
    } else if ready_to_start {
        BleRoute::StartApp
    } else {
        BleRoute::Wait
    }
}

struct Fallback {
    retry_at: Instant,
    backoff: Duration,
    starting: Option<JoinHandle<Result<AppMqttSource, TransportError>>>,
    app: Option<AppMqttSource>,
}

impl Fallback {
    fn new(now: Instant) -> Self {
        Self {
            retry_at: now + FALLBACK_GRACE,
            backoff: RETRY_MIN,
            starting: None,
            app: None,
        }
    }

    fn route(&self, now: Instant, ble_fresh: bool) -> BleRoute {
        ble_route(
            ble_fresh,
            self.app.is_some(),
            self.starting.is_none() && now >= self.retry_at,
        )
    }

    fn retry(&mut self, now: Instant) {
        self.retry_at = now + self.backoff;
        self.backoff = (self.backoff * 2).min(RETRY_MAX);
    }

    async fn collect_start(&mut self) {
        if self.starting.as_ref().is_some_and(JoinHandle::is_finished) {
            let task = self.starting.take().expect("finished fallback task");
            match task.await {
                Ok(Ok(app)) => self.app = Some(app),
                Ok(Err(error)) => {
                    tracing::warn!(%error, "App fallback failed to start");
                    self.retry(Instant::now());
                }
                Err(error) => {
                    tracing::warn!(%error, "App fallback startup task failed");
                    self.retry(Instant::now());
                }
            }
        }
    }

    async fn stop(mut self) {
        if let Some(task) = self.starting.take() {
            task.abort();
            if let Ok(Ok(app)) = task.await {
                app.stop().await;
            }
        }
        if let Some(app) = self.app.take() {
            app.stop().await;
        }
    }
}

impl Drop for Fallback {
    fn drop(&mut self) {
        if let Some(task) = &self.starting {
            task.abort();
        }
    }
}

pub struct SourceSupervisor {
    cfg: Config,
    base_dir: PathBuf,
    origin: Instant,
    primary: Option<Primary>,
    source: Source,
    heartbeat: Option<HeartbeatListener>,
    fallback: Option<Fallback>,
    extras: Vec<ExtraDeviceWorker>,
    last_channel: Option<(Channel, bool)>,
    generation: u64,
}

impl SourceSupervisor {
    pub async fn start(cfg: &Config, origin: Instant) -> Result<Self, TransportError> {
        Self::start_in(cfg, origin, Path::new(".")).await
    }

    /// A login task and a desktop launch may have different working directories.
    /// Keep the BLE identity cache relative to the loaded configuration on reload too.
    pub async fn start_in(
        cfg: &Config,
        origin: Instant,
        base_dir: &Path,
    ) -> Result<Self, TransportError> {
        let source = resolve_source(cfg)?;
        let heartbeat = if cfg.heartbeat.enabled || source == Source::Heartbeat {
            Some(bind_heartbeat(&cfg.heartbeat, origin).await?)
        } else {
            None
        };
        let primary = Primary::start(cfg, source, origin, base_dir).await?;
        let extras = Self::start_extras(cfg, origin);
        Ok(Self {
            cfg: cfg.clone(),
            base_dir: base_dir.to_owned(),
            origin,
            primary: Some(primary),
            source,
            heartbeat,
            fallback: Self::fallback(cfg, source, &cfg.ecoflow.source),
            extras,
            last_channel: None,
            generation: 0,
        })
    }

    fn start_extras(cfg: &Config, origin: Instant) -> Vec<ExtraDeviceWorker> {
        let timeout = Duration::from_secs(cfg.monitor.http_timeout);
        let interval = Duration::from_secs(cfg.monitor.poll_seconds.max(1));
        cfg.devices
            .iter()
            .filter_map(|device| {
                match ExtraDeviceWorker::start(device, &cfg.ecoflow, timeout, origin, interval) {
                    Ok(worker) => Some(worker),
                    Err(error) => {
                        tracing::warn!(%error, "Extra device configuration rejected");
                        None
                    }
                }
            })
            .collect()
    }

    fn fallback(cfg: &Config, source: Source, selection: &str) -> Option<Fallback> {
        (source == Source::Ble
            && selection.trim().eq_ignore_ascii_case("auto")
            && has_app_credentials(&cfg.ecoflow))
        .then(|| Fallback::new(Instant::now()))
    }

    pub fn primary_source(&self) -> Source {
        self.source
    }

    pub fn extra_devices(&mut self) -> &mut [ExtraDeviceWorker] {
        &mut self.extras
    }

    pub fn heartbeat_online(&self, now: Instant) -> bool {
        self.source != Source::Heartbeat
            && self
                .heartbeat
                .as_ref()
                .is_some_and(|heartbeat| heartbeat.is_auxiliary_online(now))
    }

    pub async fn switch_source(&mut self, selection: &str) -> Result<(), TransportError> {
        if self.primary.is_some()
            && self
                .cfg
                .ecoflow
                .source
                .eq_ignore_ascii_case(selection.trim())
        {
            return Ok(());
        }
        let mut cfg = self.cfg.clone();
        cfg.ecoflow.source = selection.trim().to_ascii_lowercase();
        self.reconfigure(&cfg).await.map(|_| ())
    }

    pub async fn reconfigure(&mut self, new_cfg: &Config) -> Result<bool, TransportError> {
        let changed = self.primary.is_none()
            || self.cfg.ecoflow != new_cfg.ecoflow
            || self.cfg.ble != new_cfg.ble
            || self.cfg.heartbeat != new_cfg.heartbeat
            || self.cfg.monitor.http_timeout != new_cfg.monitor.http_timeout;
        let refresh_extras = changed
            || self.cfg.devices != new_cfg.devices
            || self.cfg.monitor.poll_seconds != new_cfg.monitor.poll_seconds;
        let mut old_primary = None;
        let mut old_fallback = None;
        let mut old_heartbeat = None;
        if changed {
            let source = resolve_source(new_cfg)?;
            let cfg = &new_cfg.heartbeat;
            let needs_listener = cfg.enabled || source == Source::Heartbeat;
            let reuse =
                needs_listener && self.heartbeat.is_some() && cfg.port == self.cfg.heartbeat.port;
            let settings = if reuse {
                Some((heartbeat_senders(cfg)?, heartbeat_token(cfg)))
            } else {
                None
            };
            let replacement = if needs_listener && !reuse {
                Some(bind_heartbeat(cfg, self.origin).await?)
            } else {
                None
            };
            let primary = match Primary::start(new_cfg, source, self.origin, &self.base_dir).await {
                Ok(primary) => primary,
                Err(error) => {
                    if let Some(listener) = replacement {
                        listener.stop().await;
                    }
                    return Err(error);
                }
            };

            if let (Some(listener), Some((senders, token))) = (&mut self.heartbeat, settings) {
                listener.update_settings(Duration::from_secs(cfg.timeout_seconds), senders, token);
            } else {
                old_heartbeat = std::mem::replace(&mut self.heartbeat, replacement);
            }
            old_primary = self.primary.replace(primary);
            old_fallback = std::mem::replace(
                &mut self.fallback,
                Self::fallback(new_cfg, source, &new_cfg.ecoflow.source),
            );
            self.source = source;
            self.generation = self.generation.saturating_add(1);
            self.last_channel = None;
        }
        self.cfg.clone_from(new_cfg);
        let mut old_extras = if refresh_extras {
            std::mem::replace(&mut self.extras, Self::start_extras(new_cfg, self.origin))
        } else {
            Vec::new()
        };
        if let Some(listener) = old_heartbeat {
            listener.stop().await;
        }
        if let Some(primary) = old_primary {
            primary.stop().await;
        }
        if let Some(fallback) = old_fallback {
            fallback.stop().await;
        }
        for extra in &mut old_extras {
            extra.stop().await;
        }
        Ok(changed)
    }

    pub async fn read_primary(
        &mut self,
        now_ms: u64,
        max_age_ms: u64,
        shutdown_armed: bool,
    ) -> Result<(Option<SourceReading>, bool), TransportError> {
        let now = Instant::now();
        if let Some(heartbeat) = &mut self.heartbeat {
            heartbeat.poll(now, now_ms)?;
        }
        let mut reading = match &mut self.primary {
            Some(Primary::Ble(ble)) => {
                let live = ble.read_latest(now_ms, max_age_ms);
                if let Some(fallback) = &mut self.fallback {
                    match fallback.route(now, live.is_some()) {
                        BleRoute::Ble => live,
                        BleRoute::StartApp => {
                            let cfg = self.cfg.ecoflow.clone();
                            let timeout = Duration::from_secs(self.cfg.monitor.http_timeout);
                            let origin = self.origin;
                            fallback.starting = Some(tokio::spawn(async move {
                                AppMqttSource::start(&cfg, timeout, origin).await
                            }));
                            None
                        }
                        BleRoute::Wait | BleRoute::ReadApp => {
                            fallback.collect_start().await;
                            fallback
                                .app
                                .as_ref()
                                .and_then(|app| app.read_latest(now_ms, max_age_ms, shutdown_armed))
                        }
                    }
                } else {
                    live
                }
            }
            Some(Primary::App(app)) => app.read_latest(now_ms, max_age_ms, shutdown_armed),
            Some(Primary::Public(api)) => Some(api.poll(now_ms).await?),
            Some(Primary::Local) => {
                let (metrics, raw) = read_local_ups(now_ms)?;
                metrics.latest().map(|_| SourceReading {
                    channel: Channel {
                        source: Source::Local,
                        generation: 1,
                    },
                    metrics,
                    raw,
                    intervening: Vec::new(),
                    received_at_ms: now_ms,
                    provenance: Provenance::LocalUps,
                })
            }
            Some(Primary::Heartbeat) => self.heartbeat.as_ref().and_then(|heartbeat| {
                let metrics = heartbeat.standalone_metrics(now, now_ms);
                let ac_line = metrics.ac_line?;
                Some(SourceReading {
                    channel: Channel {
                        source: Source::Heartbeat,
                        generation: 1,
                    },
                    metrics,
                    raw: RawMetrics::from([(
                        "local_ac_line".into(),
                        f64::from(u8::from(ac_line.value)),
                    )]),
                    intervening: Vec::new(),
                    received_at_ms: ac_line.at_ms,
                    provenance: Provenance::Heartbeat,
                })
            }),
            None => None,
        };

        if let Some(reading) = &mut reading {
            let channel = (
                reading.channel,
                reading.channel.source == Source::App && shutdown_armed,
            );
            if self.last_channel != Some(channel) {
                if self.last_channel.is_some() || self.generation == 0 {
                    self.generation = self.generation.saturating_add(1);
                }
                self.last_channel = Some(channel);
            }
            reading.channel.generation = self.generation;
        }
        Ok((reading, self.heartbeat_online(Instant::now())))
    }

    pub async fn stop_all(&mut self) {
        if let Some(heartbeat) = self.heartbeat.take() {
            heartbeat.stop().await;
        }
        self.last_channel = None;
        if let Some(fallback) = self.fallback.take() {
            fallback.stop().await;
        }
        if let Some(primary) = self.primary.take() {
            primary.stop().await;
        }
        for extra in &mut self.extras {
            extra.stop().await;
        }
    }
}

pub struct ExtraDeviceWorker {
    name: String,
    worker: Option<Worker>,
    latest: Arc<Mutex<Option<SourceReading>>>,
    last_polled: Option<(Channel, u64)>,
}

impl ExtraDeviceWorker {
    pub fn new(
        device: &ExtraDeviceConfig,
        cfg: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
    ) -> Result<Self, TransportError> {
        Self::start(device, cfg, timeout, origin, Duration::from_secs(10))
    }

    fn start(
        device: &ExtraDeviceConfig,
        cfg: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
        interval: Duration,
    ) -> Result<Self, TransportError> {
        let mut cfg = cfg.clone();
        cfg.device_sn = device.sn.trim().to_owned();
        if !river3_protocol::app_auth::valid_identifier(&cfg.device_sn) {
            return Err(TransportError::Config("invalid extra device serial"));
        }
        let latest = Arc::new(Mutex::new(None));
        let cache = Arc::clone(&latest);
        let (stop, mut stopping) = watch::channel(false);
        let task = match device.source.trim().to_ascii_lowercase().as_str() {
            "app" => tokio::spawn(async move {
                loop {
                    let start = AppMqttSource::start_with_cache(
                        &cfg,
                        timeout,
                        origin,
                        Some(Arc::clone(&cache)),
                    );
                    let result = tokio::select! {
                        biased;
                        () = cancelled(&mut stopping) => break,
                        result = start => result,
                    };
                    match result {
                        Ok(app) => {
                            cancelled(&mut stopping).await;
                            app.stop().await;
                            break;
                        }
                        Err(error) => {
                            *lock(&cache) = None;
                            tracing::debug!(%error, "Extra App source failed to start");
                        }
                    }
                    tokio::select! {
                        () = cancelled(&mut stopping) => break,
                        () = time::sleep(interval) => {}
                    }
                }
            }),
            "public" => {
                let mut api = OpenApiSource::new(&cfg, timeout)?;
                tokio::spawn(async move {
                    let poll = async {
                        loop {
                            let result = api.poll(monotonic_ms(origin)).await;
                            *lock(&cache) = result.ok();
                            time::sleep(interval).await;
                        }
                    };
                    tokio::select! {
                        biased;
                        () = cancelled(&mut stopping) => {}
                        () = poll => {}
                    }
                })
            }
            _ => {
                return Err(TransportError::Config(
                    "extra device source must be app or public",
                ))
            }
        };
        Ok(Self {
            name: device.name.clone(),
            worker: Some(Worker { stop, task }),
            latest,
            last_polled: None,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn read_cached(&self, now_ms: u64, max_age_ms: u64) -> Option<SourceReading> {
        let mut reading = lock(&self.latest)
            .as_ref()
            .filter(|reading| {
                now_ms
                    .checked_sub(reading.received_at_ms)
                    .is_some_and(|age| age <= max_age_ms)
            })
            .cloned()?;
        reading.metrics = reading.metrics.current(now_ms, max_age_ms);
        reading.metrics.latest()?;
        reading.intervening.retain_mut(|sample| {
            *sample = sample.current(now_ms, max_age_ms);
            sample.latest().is_some()
        });
        Some(reading)
    }

    pub fn read_latest(&self, now_ms: u64, max_age_ms: u64) -> Option<SourceReading> {
        self.read_cached(now_ms, max_age_ms)
    }

    pub async fn poll(
        &mut self,
        now_ms: u64,
        max_age_ms: u64,
    ) -> Result<Option<SourceReading>, TransportError> {
        let Some(mut reading) = self.read_cached(now_ms, max_age_ms) else {
            return Ok(None);
        };
        if let Some((channel, at_ms)) = self.last_polled {
            if channel == reading.channel {
                reading
                    .intervening
                    .retain(|m| m.latest().is_some_and(|at| at > at_ms));
            }
        }
        self.last_polled = Some((reading.channel, reading.received_at_ms));
        Ok(Some(reading))
    }

    pub async fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop().await;
        }
        *lock(&self.latest) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_waits_for_startup_grace_and_prefers_ble_on_recovery() {
        let start = Instant::now();
        let mut fallback = Fallback::new(start);
        let due = start + FALLBACK_GRACE;
        assert_eq!(
            fallback.route(due - Duration::from_millis(1), false),
            BleRoute::Wait
        );
        assert_eq!(fallback.route(due, false), BleRoute::StartApp);
        assert_eq!(fallback.route(due, true), BleRoute::Ble);
        assert_eq!(ble_route(false, true, false), BleRoute::ReadApp);
        assert_eq!(ble_route(true, true, false), BleRoute::Ble);

        let mut now = due;
        for seconds in [5, 10, 20, 40, 80, 120, 120] {
            fallback.retry(now);
            let next = now + Duration::from_secs(seconds);
            assert_eq!(
                fallback.route(next - Duration::from_millis(1), false),
                BleRoute::Wait
            );
            assert_eq!(fallback.route(now, true), BleRoute::Ble);
            assert_eq!(fallback.route(next, false), BleRoute::StartApp);
            now = next;
        }
    }
}
