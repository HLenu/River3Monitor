use std::{
    cmp::Reverse,
    fs,
    future::Future,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use btleplug::{
    api::{Central, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType},
    platform::{Adapter, Manager, Peripheral},
};
use futures_util::StreamExt;
use river3_core::monitor::Source;
use river3_protocol::{
    app_auth::valid_identifier,
    ble_crypto::{BleHandshake, BleSession, HandshakeAction, OutgoingPacket},
    decode_ble_payload,
    frame::{Frame, FrameBuffer, FRAME_TYPE_PROTOCOL, NOTIFY_UUID, SERVICE_UUID, WRITE_UUID},
    RawMetrics,
};
use river3_storage::config::{BleConfig, EcoflowConfig};
use tokio::{sync::watch, time};
use uuid::Uuid;

use crate::{
    app_mqtt::fetch_user_id, cancelled, io_error, lock, monotonic_ms, unix_secs, Cache,
    LiveHistory, Provenance, SourceReading, TransportError, Worker,
};

const SCAN_TIME: Duration = Duration::from_secs(4);
const SETUP_TIMEOUT: Duration = Duration::from_secs(20);
const TELEMETRY_TIMEOUT: Duration = Duration::from_secs(35);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(120);
const LOGIN_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_NAME: &str = "EF-R3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedBleDevice {
    pub name: String,
    pub address: String,
    pub rssi: Option<i16>,
    pub is_ecoflow: bool,
}

pub fn is_ecoflow_ble_name(name: &str) -> bool {
    let name = name.trim().to_ascii_uppercase();
    ["EF-", "ECOFLOW", "RIVER", "DELTA"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

pub fn sort_scanned_devices(devices: &mut [ScannedBleDevice]) {
    devices.sort_by_key(|device| (Reverse(device.is_ecoflow), Reverse(device.rssi)));
}

async fn adapter() -> Result<Adapter, TransportError> {
    Manager::new()
        .await
        .map_err(|error| io_error("BLE manager", error))?
        .adapters()
        .await
        .map_err(|error| io_error("BLE adapters", error))?
        .into_iter()
        .next()
        .ok_or(TransportError::Unsupported("no BLE adapter available"))
}

async fn scan(
    adapter: &Adapter,
    duration: Duration,
    stop: impl Future<Output = ()>,
) -> Result<Vec<Peripheral>, TransportError> {
    // Once scanning starts, keep control here until stop_scan has been attempted.
    let started = time::timeout(SETUP_TIMEOUT, adapter.start_scan(ScanFilter::default())).await;
    if !matches!(&started, Ok(Ok(()))) {
        let _ = time::timeout(CLEANUP_TIMEOUT, adapter.stop_scan()).await;
    }
    started
        .map_err(|_| TransportError::Timeout("BLE start scan"))?
        .map_err(|error| io_error("BLE start scan", error))?;
    tokio::select! {
        biased;
        () = stop => {}
        () = time::sleep(duration) => {}
    }
    time::timeout(CLEANUP_TIMEOUT, adapter.stop_scan())
        .await
        .map_err(|_| TransportError::Timeout("BLE stop scan"))?
        .map_err(|error| io_error("BLE stop scan", error))?;
    time::timeout(CLEANUP_TIMEOUT, adapter.peripherals())
        .await
        .map_err(|_| TransportError::Timeout("BLE peripherals"))?
        .map_err(|error| io_error("BLE peripherals", error))
}

async fn describe(peripheral: &Peripheral) -> Result<ScannedBleDevice, TransportError> {
    let properties = peripheral
        .properties()
        .await
        .map_err(|error| io_error("BLE properties", error))?;
    let (name, rssi) = properties.map_or_else(
        || (String::new(), None),
        |props| (props.local_name.unwrap_or_default(), props.rssi),
    );
    Ok(ScannedBleDevice {
        is_ecoflow: is_ecoflow_ble_name(&name),
        name,
        address: peripheral.address().to_string(),
        rssi,
    })
}

pub async fn scan_ble_devices(timeout: Duration) -> Result<Vec<ScannedBleDevice>, TransportError> {
    let adapter = adapter().await?;
    let mut devices = Vec::new();
    for peripheral in scan(&adapter, timeout, std::future::pending()).await? {
        devices.push(describe(&peripheral).await?);
    }
    sort_scanned_devices(&mut devices);
    Ok(devices)
}

async fn scan_address_fast(
    adapter: &Adapter,
    address: &str,
    duration: Duration,
    stopping: &mut watch::Receiver<bool>,
    deadline: time::Instant,
) -> Result<Option<Peripheral>, TransportError> {
    let scan_deadline = (time::Instant::now() + duration).min(deadline);
    let started = time::timeout(SETUP_TIMEOUT, adapter.start_scan(ScanFilter::default())).await;
    if !matches!(&started, Ok(Ok(()))) {
        let _ = time::timeout(CLEANUP_TIMEOUT, adapter.stop_scan()).await;
    }
    started
        .map_err(|_| TransportError::Timeout("BLE start scan"))?
        .map_err(|error| io_error("BLE start scan", error))?;

    let mut found = None;
    loop {
        if let Ok(Ok(peripherals)) = time::timeout(CLEANUP_TIMEOUT, adapter.peripherals()).await {
            if let Some(device) = peripherals.into_iter().find(|peripheral| {
                peripheral
                    .address()
                    .to_string()
                    .eq_ignore_ascii_case(address)
            }) {
                found = Some(device);
                break;
            }
        }
        if *stopping.borrow()
            || stopping.has_changed().is_err()
            || time::Instant::now() >= scan_deadline
        {
            break;
        }
        let next = (time::Instant::now() + Duration::from_millis(200)).min(scan_deadline);
        tokio::select! {
            biased;
            () = cancelled(stopping) => break,
            () = time::sleep_until(next) => {}
        }
    }

    let _ = time::timeout(CLEANUP_TIMEOUT, adapter.stop_scan()).await;
    Ok(found)
}

async fn scan_target(
    adapter: &Adapter,
    address: Option<&str>,
    name_prefix: &str,
    deadline: time::Instant,
    stopping: &mut watch::Receiver<bool>,
) -> Result<Peripheral, TransportError> {
    if let Some(address) = address {
        if let Some(device) =
            scan_address_fast(adapter, address, SCAN_TIME, stopping, deadline).await?
        {
            return Ok(device);
        }
    }
    if *stopping.borrow() || stopping.has_changed().is_err() || time::Instant::now() >= deadline {
        return Err(TransportError::Timeout("BLE discovery"));
    }
    let peripherals = scan(adapter, SCAN_TIME, session_end(stopping, deadline)).await?;
    let prefix = name_prefix.to_ascii_uppercase();
    let mut closest = None;
    for peripheral in peripherals {
        let info = tokio::select! {
            biased;
            () = session_end(stopping, deadline) => {
                return Err(TransportError::Timeout("BLE discovery"));
            }
            result = describe(&peripheral) => result?,
        };
        if info.name.to_ascii_uppercase().starts_with(&prefix)
            && closest.as_ref().is_none_or(|(rssi, _)| info.rssi > *rssi)
        {
            closest = Some((info.rssi, peripheral));
        }
    }
    closest
        .map(|(_, peripheral)| peripheral)
        .ok_or(TransportError::Protocol("BLE device discovery"))
}

async fn session_end(stop: &mut watch::Receiver<bool>, deadline: time::Instant) {
    tokio::select! {
        () = cancelled(stop) => {}
        () = time::sleep_until(deadline) => {}
    }
}

async fn write_packet(
    peripheral: &Peripheral,
    characteristic: &Characteristic,
    packet: OutgoingPacket,
) -> Result<(), TransportError> {
    let kind = if packet.write_with_response {
        WriteType::WithResponse
    } else {
        WriteType::WithoutResponse
    };
    peripheral
        .write(characteristic, &packet.data, kind)
        .await
        .map_err(|error| io_error("BLE write", error))
}

enum SessionEvent {
    Connected,
    Authenticated,
    Telemetry(RawMetrics),
}

async fn run_session(
    peripheral: &Peripheral,
    user_id: &str,
    serial: &str,
    mut observe: impl FnMut(SessionEvent) -> bool,
) -> Result<(), TransportError> {
    let setup_deadline = time::Instant::now() + SETUP_TIMEOUT;
    let (write, notify_uuid, mut notifications, mut handshake) =
        time::timeout_at(setup_deadline, async {
            peripheral
                .connect()
                .await
                .map_err(|error| io_error("BLE connect", error))?;
            observe(SessionEvent::Connected);
            peripheral
                .discover_services()
                .await
                .map_err(|error| io_error("BLE discover GATT", error))?;

            let parse = |value| Uuid::parse_str(value).expect("protocol UUID constant");
            let service_uuid = parse(SERVICE_UUID);
            let write_uuid = parse(WRITE_UUID);
            let notify_uuid = parse(NOTIFY_UUID);
            let characteristics = peripheral.characteristics();
            let find = |uuid| {
                characteristics
                    .iter()
                    .find(|entry| entry.service_uuid == service_uuid && entry.uuid == uuid)
                    .ok_or(TransportError::Protocol("BLE GATT characteristic"))
            };
            let write = find(write_uuid)?.clone();
            let notify = find(notify_uuid)?;
            let notifications = peripheral
                .notifications()
                .await
                .map_err(|error| io_error("BLE notifications", error))?;
            peripheral
                .subscribe(notify)
                .await
                .map_err(|error| io_error("BLE subscribe", error))?;
            let (handshake, packet) = BleHandshake::start(user_id, serial)
                .map_err(|_| TransportError::Protocol("BLE handshake initialization"))?;
            write_packet(peripheral, &write, packet).await?;
            Ok((write, notify_uuid, notifications, handshake))
        })
        .await
        .map_err(|_| TransportError::Timeout("BLE GATT setup"))??;

    let mut frames = FrameBuffer::default();
    let mut session: Option<BleSession> = None;
    let mut deadline = setup_deadline;

    loop {
        let operation = if session.is_some() {
            "BLE telemetry"
        } else {
            "BLE authentication"
        };
        if time::Instant::now() >= deadline {
            return Err(TransportError::Timeout(operation));
        }
        let notification = time::timeout_at(deadline, notifications.next())
            .await
            .map_err(|_| TransportError::Timeout(operation))?
            .ok_or(TransportError::Network("BLE notification stream"))?;
        if notification.uuid != notify_uuid {
            continue;
        }

        for frame in frames.feed(&notification.value) {
            let Frame::Encrypted {
                frame_type,
                payload,
            } = frame
            else {
                continue;
            };
            if let Some(session) = &session {
                if frame_type != FRAME_TYPE_PROTOCOL {
                    continue;
                }
                let Some(inner) = session.decrypt_telemetry_frame(&payload) else {
                    continue;
                };
                let raw = decode_ble_payload(inner.command.0, inner.command.1, &inner.payload)
                    .unwrap_or_default();
                if raw.is_empty() {
                    continue;
                }
                deadline = time::Instant::now() + TELEMETRY_TIMEOUT;
                if observe(SessionEvent::Telemetry(raw)) {
                    return Ok(());
                }
            } else {
                let action = handshake
                    .on_outer_frame(frame_type, &payload, unix_secs())
                    .map_err(|_| TransportError::Protocol("BLE handshake"))?;
                let packet = match action {
                    HandshakeAction::Send(packet) => packet,
                    HandshakeAction::Authenticated {
                        session: established,
                        time_sync_packet,
                    } => {
                        observe(SessionEvent::Authenticated);
                        deadline = time::Instant::now() + TELEMETRY_TIMEOUT;
                        session = Some(established);
                        time_sync_packet
                    }
                };
                time::timeout_at(deadline, write_packet(peripheral, &write, packet))
                    .await
                    .map_err(|_| TransportError::Timeout("BLE handshake write"))??;
            }
        }
    }
}

async fn disconnect(peripheral: &Peripheral) {
    match time::timeout(CLEANUP_TIMEOUT, peripheral.disconnect()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "BLE disconnect failed"),
        Err(_) => tracing::debug!("BLE disconnect timed out"),
    }
}

fn target<'a>(
    address: Option<&'a str>,
    name_prefix: &'a str,
    serial: &str,
) -> Result<(Option<&'a str>, &'a str), TransportError> {
    if !valid_identifier(serial.trim()) {
        return Err(TransportError::Config("invalid BLE device serial"));
    }
    let address = address.map(str::trim).filter(|value| !value.is_empty());
    let prefix = name_prefix.trim();
    let prefix = if prefix.is_empty() {
        DEFAULT_NAME
    } else {
        prefix
    };
    Ok((address, prefix))
}

pub async fn ble_read_once(
    address: Option<&str>,
    name_prefix: &str,
    user_id: &str,
    serial: &str,
    timeout: Duration,
) -> Result<RawMetrics, TransportError> {
    let (address, prefix) = target(address, name_prefix, serial)?;
    if !valid_identifier(user_id.trim()) || user_id.trim().eq_ignore_ascii_case("auto") {
        return Err(TransportError::Config("resolved BLE user ID is required"));
    }
    let deadline = time::Instant::now() + timeout;
    let adapter = time::timeout_at(deadline, adapter())
        .await
        .map_err(|_| TransportError::Timeout("BLE read"))??;
    let (_keepalive, mut stopping) = watch::channel(false);
    let peripheral = scan_target(&adapter, address, prefix, deadline, &mut stopping).await;
    if time::Instant::now() >= deadline {
        return Err(TransportError::Timeout("BLE read"));
    }
    let peripheral = peripheral?;
    let mut sample = None;
    let result = time::timeout_at(
        deadline,
        run_session(&peripheral, user_id.trim(), serial.trim(), |event| {
            if let SessionEvent::Telemetry(raw) = event {
                sample = Some(raw);
                true
            } else {
                false
            }
        }),
    )
    .await;
    disconnect(&peripheral).await;
    result.map_err(|_| TransportError::Timeout("BLE read"))??;
    sample.ok_or(TransportError::Protocol("BLE telemetry"))
}

#[derive(Default)]
struct State {
    cache: Cache,
    history: LiveHistory,
    generation: u64,
}

impl State {
    fn reset(&mut self) {
        *self = Self {
            generation: self.generation.saturating_add(1),
            ..Self::default()
        };
    }
}

pub(crate) fn cached_user_id(path: &Path) -> Result<Option<String>, TransportError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let id = text.trim();
            Ok((valid_identifier(id) && !id.eq_ignore_ascii_case("auto")).then(|| id.to_owned()))
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(io_error("read BLE user ID cache", e)),
    }
}

fn cache_user_id(path: &Path, id: &str) -> io::Result<()> {
    let dir = path
        .parent()
        .expect("BLE user ID cache has a state directory");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".ble_user_id.{}.tmp", Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let written = file.write_all(id.as_bytes()).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub struct BleSource {
    state: Arc<Mutex<State>>,
    worker: Worker,
}

impl BleSource {
    pub fn start(
        config: &BleConfig,
        ecoflow: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
    ) -> Result<Self, TransportError> {
        Self::start_with_cache_dir(config, ecoflow, timeout, origin, Path::new("."))
    }

    pub fn start_with_cache_dir(
        config: &BleConfig,
        ecoflow: &EcoflowConfig,
        timeout: Duration,
        origin: Instant,
        base_dir: &Path,
    ) -> Result<Self, TransportError> {
        let cache_path = base_dir.join("state/ble_user_id.txt");
        let (address, prefix) = target(Some(&config.address), &config.name, &ecoflow.device_sn)?;
        let user_id = config.user_id.trim();
        let user_id = if user_id.is_empty() || user_id.eq_ignore_ascii_case("auto") {
            let cached = cached_user_id(&cache_path)?;
            if cached.is_none()
                && (ecoflow.app_email.trim().is_empty() || ecoflow.app_password.is_empty())
            {
                return Err(TransportError::Config(
                    "App credentials are required for BLE user ID",
                ));
            }
            cached
        } else if valid_identifier(user_id) {
            Some(user_id.to_owned())
        } else {
            return Err(TransportError::Config("invalid BLE user ID"));
        };
        let state = Arc::new(Mutex::new(State::default()));
        let worker = BleWorker {
            address: address.map(str::to_owned),
            prefix: prefix.to_owned(),
            user_id,
            cache_path,
            ecoflow: ecoflow.clone(),
            timeout,
            origin,
            state: Arc::clone(&state),
        };
        let (stop, stopping) = watch::channel(false);
        let task = tokio::spawn(worker.run(stopping));
        Ok(Self {
            state,
            worker: Worker { stop, task },
        })
    }

    pub fn read_latest(&self, now_ms: u64, max_age_ms: u64) -> Option<SourceReading> {
        let mut state = lock(&self.state);
        let generation = state.generation;
        let mut reading = state
            .cache
            .reading(Source::Ble, generation, now_ms, max_age_ms)?;
        state.history.drain_into(&mut reading, now_ms, max_age_ms);
        Some(reading)
    }

    pub async fn stop(self) {
        self.worker.stop().await;
    }
}

struct BleWorker {
    address: Option<String>,
    prefix: String,
    user_id: Option<String>,
    cache_path: PathBuf,
    ecoflow: EcoflowConfig,
    timeout: Duration,
    origin: Instant,
    state: Arc<Mutex<State>>,
}

impl BleWorker {
    async fn run(mut self, mut stopping: watch::Receiver<bool>) {
        while self.user_id.is_none() {
            let started = time::Instant::now();
            tokio::select! {
                biased;
                () = cancelled(&mut stopping) => return,
                result = fetch_user_id(&self.ecoflow, self.timeout) => match result {
                    Ok(user_id) => {
                        if let Err(error) = cache_user_id(&self.cache_path, &user_id) {
                            tracing::warn!(%error, "Could not persist BLE user ID");
                        }
                        self.user_id = Some(user_id);
                    }
                    Err(error) => tracing::warn!(%error, "BLE user ID lookup failed"),
                }
            }
            if self.user_id.is_none() {
                tokio::select! {
                    () = cancelled(&mut stopping) => return,
                    () = time::sleep_until(started + LOGIN_INTERVAL) => {}
                }
            }
        }
        let user_id = self.user_id.as_deref().expect("resolved BLE user ID");
        let mut backoff = RETRY_MIN;
        loop {
            let mut authenticated = false;
            let result = self
                .attempt(user_id, &mut authenticated, &mut stopping)
                .await;
            if let Err(error) = result {
                tracing::warn!(
                    %error,
                    retry_secs = backoff.as_secs(),
                    "BLE session ended; scheduling reconnect"
                );
            }
            if authenticated {
                backoff = RETRY_MIN;
            }
            tokio::select! {
                biased;
                () = cancelled(&mut stopping) => return,
                () = time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(RETRY_MAX);
        }
    }

    async fn attempt(
        &self,
        user_id: &str,
        authenticated: &mut bool,
        stopping: &mut watch::Receiver<bool>,
    ) -> Result<(), TransportError> {
        let deadline = time::Instant::now() + SETUP_TIMEOUT;
        let adapter = tokio::select! {
            biased;
            () = cancelled(stopping) => return Ok(()),
            result = time::timeout_at(deadline, adapter()) => {
                result.map_err(|_| TransportError::Timeout("BLE adapter"))??
            }
        };
        let peripheral = scan_target(
            &adapter,
            self.address.as_deref(),
            &self.prefix,
            deadline,
            stopping,
        )
        .await?;
        let result = tokio::select! {
            biased;
            () = cancelled(stopping) => Ok(()),
            result = run_session(&peripheral, user_id, self.ecoflow.device_sn.trim(), |event| {
                let mut state = lock(&self.state);
                match event {
                    SessionEvent::Connected => state.reset(),
                    SessionEvent::Authenticated => {
                        *authenticated = true;
                        tracing::info!(
                            generation = state.generation,
                            "BLE session authenticated; streaming telemetry"
                        );
                    }
                    SessionEvent::Telemetry(raw) => {
                        *authenticated = true;
                        let at_ms = monotonic_ms(self.origin);
                        state.cache.merge(raw, at_ms, Provenance::LiveDevice);
                        let sample = state.cache.telemetry.snapshot(at_ms, 0);
                        state.history.push(sample);
                    }
                }
                false
            }) => result,
        };
        lock(&self.state).reset();
        disconnect(&peripheral).await;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_user_id_replaces_invalid_cache() {
        let dir = std::env::temp_dir().join(format!("river3-id-{}", Uuid::new_v4()));
        let path = dir.join("state/ble_user_id.txt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [0xff]).unwrap();
        assert_eq!(cached_user_id(&path).unwrap(), None);
        cache_user_id(&path, "user-123").unwrap();
        assert_eq!(cached_user_id(&path).unwrap().as_deref(), Some("user-123"));
        assert_eq!(fs::read_dir(dir.join("state")).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
