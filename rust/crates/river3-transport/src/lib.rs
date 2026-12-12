//! Native telemetry sources and source selection.

pub mod app_mqtt;
pub mod ble;
pub mod heartbeat;
pub mod local_ups;
pub mod openapi;
pub mod setup;
pub mod supervisor;

use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use river3_core::{
    grid::Metrics,
    monitor::{Channel, Source},
};
use river3_protocol::{RawMetrics, TelemetryCache};
use tokio::{sync::watch, task::JoinHandle};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provenance {
    LiveDevice,
    QuotaReply,
    LocalUps,
    Heartbeat,
}

#[derive(Clone, Debug)]
pub struct SourceReading {
    pub channel: Channel,
    pub metrics: Metrics,
    pub raw: RawMetrics,
    pub intervening: Vec<Metrics>,
    pub received_at_ms: u64,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum TransportError {
    #[error("{0}")]
    Unsupported(&'static str),
    #[error("configuration: {0}")]
    Config(&'static str),
    #[error("{0} I/O failed: {1}")]
    Io(&'static str, String),
    #[error("{0} request failed")]
    Network(&'static str),
    #[error("{0} returned HTTP {1}")]
    Http(&'static str, u16),
    #[error("{0} returned invalid or rejected data")]
    Protocol(&'static str),
    #[error("{0} timed out")]
    Timeout(&'static str),
    #[error("OpenAPI rate limited for {0:?}")]
    RateLimited(Duration),
    #[error("could not generate an OpenAPI nonce")]
    Random,
}

pub fn monotonic_ms(origin: Instant) -> u64 {
    millis(origin.elapsed())
}

pub fn unix_secs() -> u64 {
    unix_time().as_secs()
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn unix_time() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn http_client() -> Result<reqwest::Client, TransportError> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| TransportError::Network("HTTPS client"))
}

fn io_error(operation: &'static str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Io(operation, error.to_string())
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Worker {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Worker {
    async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

async fn cancelled(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await;
}

#[derive(Default)]
struct Cache {
    telemetry: TelemetryCache,
    last: Option<(RawMetrics, u64, Provenance)>,
}

impl Cache {
    fn merge(&mut self, raw: RawMetrics, at_ms: u64, provenance: Provenance) {
        self.telemetry.merge(raw.clone(), at_ms);
        self.last = Some((raw, at_ms, provenance));
    }

    fn reading(
        &mut self,
        source: Source,
        generation: u64,
        now_ms: u64,
        max_age_ms: u64,
    ) -> Option<SourceReading> {
        let (raw, at_ms, provenance) = self.last.as_ref()?;
        if now_ms.checked_sub(*at_ms)? > max_age_ms {
            return None;
        }
        let metrics = self.telemetry.snapshot(now_ms, max_age_ms);
        metrics.latest()?;
        Some(SourceReading {
            channel: Channel { source, generation },
            metrics,
            raw: raw.clone(),
            intervening: Vec::new(),
            received_at_ms: *at_ms,
            provenance: *provenance,
        })
    }
}

#[derive(Clone, Default)]
struct LiveHistory {
    samples: VecDeque<Metrics>,
}

impl LiveHistory {
    fn push(&mut self, metrics: Metrics) {
        if metrics.latest().is_some() {
            // Reserve one entry for the frame that will become the next reading.
            if self.samples.len() == 65 {
                self.samples.pop_front();
            }
            self.samples.push_back(metrics);
        }
    }

    fn drain_into(&mut self, reading: &mut SourceReading, now_ms: u64, max_age_ms: u64) {
        if reading.provenance == Provenance::LiveDevice {
            self.samples.pop_back();
        }
        if self.samples.len() > 64 {
            self.samples.pop_front();
        }
        reading.intervening = self
            .samples
            .drain(..)
            .map(|metrics| metrics.current(now_ms, max_age_ms))
            .filter(|metrics| metrics.latest().is_some())
            .collect();
    }
}
