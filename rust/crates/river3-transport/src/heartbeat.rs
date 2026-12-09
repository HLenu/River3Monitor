use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use river3_core::grid::{Datum, Metrics};
use subtle::ConstantTimeEq;
use tokio::{net::UdpSocket, sync::watch, task::JoinHandle, time};

use crate::{cancelled, io_error, lock, monotonic_ms, unix_time, TransportError};

const MAX_PACKET: usize = 512;

#[derive(Default)]
struct HeartbeatState {
    last_seen: Option<Instant>,
    last_packet_ms: Option<u64>,
    rejected: u64,
    received: u64,
    error: Option<TransportError>,
    allowed_senders: Vec<IpAddr>,
    token: Option<String>,
}

impl HeartbeatState {
    fn accepts(&self, bytes: &[u8], sender: IpAddr) -> bool {
        if !self.allowed_senders.is_empty() && !self.allowed_senders.contains(&sender) {
            return false;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return false;
        };
        let mut fields = text.split_whitespace();
        fields.next() == Some("hb")
            && self.token.as_ref().map_or(true, |token| {
                fields
                    .next()
                    .is_some_and(|field| bool::from(token.as_bytes().ct_eq(field.as_bytes())))
            })
    }
}

pub struct HeartbeatListener {
    address: SocketAddr,
    timeout: Duration,
    state: Arc<Mutex<HeartbeatState>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    /// Compatibility snapshots updated by poll.
    pub last_seen: Option<Instant>,
    pub last_packet_ms: Option<u64>,
    pub rejected: u64,
    pub received: u64,
}

impl HeartbeatListener {
    pub async fn bind(
        port: u16,
        timeout: Duration,
        allowed_senders: Option<Vec<IpAddr>>,
        token: Option<String>,
    ) -> Result<Self, TransportError> {
        Self::bind_addr(
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)),
            timeout,
            allowed_senders,
            token,
        )
        .await
    }

    pub async fn bind_addr(
        address: SocketAddr,
        timeout: Duration,
        allowed_senders: Option<Vec<IpAddr>>,
        token: Option<String>,
    ) -> Result<Self, TransportError> {
        Self::bind_with_origin(
            address,
            timeout,
            allowed_senders.unwrap_or_default(),
            token,
            Instant::now(),
        )
        .await
    }

    pub(crate) async fn bind_with_origin(
        address: SocketAddr,
        timeout: Duration,
        allowed_senders: Vec<IpAddr>,
        token: Option<String>,
        origin: Instant,
    ) -> Result<Self, TransportError> {
        let socket = UdpSocket::bind(address)
            .await
            .map_err(|e| io_error("heartbeat bind", e))?;
        let address = socket
            .local_addr()
            .map_err(|e| io_error("heartbeat local address", e))?;
        let state = Arc::new(Mutex::new(HeartbeatState {
            allowed_senders,
            token: token.filter(|value| !value.is_empty()),
            ..HeartbeatState::default()
        }));
        let receiver = Arc::clone(&state);
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut bytes = [0; MAX_PACKET + 1];
            loop {
                let packet = tokio::select! {
                    biased;
                    () = cancelled(&mut stopping) => break,
                    packet = socket.recv_from(&mut bytes) => packet,
                };
                let now = Instant::now();
                let at_ms = monotonic_ms(origin);
                let mut state = lock(&receiver);
                match packet {
                    Ok((len, sender))
                        if len <= MAX_PACKET && state.accepts(&bytes[..len], sender.ip()) =>
                    {
                        state.last_seen = Some(now);
                        state.last_packet_ms = Some(at_ms);
                        state.received = state.received.saturating_add(1);
                    }
                    Ok(_) => state.rejected = state.rejected.saturating_add(1),
                    #[cfg(windows)]
                    Err(e) if e.raw_os_error() == Some(10040) => {
                        state.rejected = state.rejected.saturating_add(1);
                    }
                    Err(e) => {
                        state.error = Some(io_error("heartbeat receive", e));
                        state.last_seen = None;
                        state.last_packet_ms = None;
                        break;
                    }
                }
            }
        });
        Ok(Self {
            address,
            timeout,
            state,
            stop,
            task,
            last_seen: None,
            last_packet_ms: None,
            rejected: 0,
            received: 0,
        })
    }

    pub(crate) fn update_settings(
        &mut self,
        timeout: Duration,
        senders: Vec<IpAddr>,
        token: Option<String>,
    ) {
        let mut state = lock(&self.state);
        if state.allowed_senders != senders || state.token != token {
            state.last_seen = None;
            state.last_packet_ms = None;
            state.allowed_senders = senders;
            state.token = token;
        }
        self.timeout = timeout;
    }

    pub(crate) async fn stop(mut self) {
        let _ = self.stop.send(true);
        let _ = (&mut self.task).await;
    }

    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        Ok(self.address)
    }

    pub fn poll(&mut self, _now: Instant, _at_ms: u64) -> Result<(), TransportError> {
        let state = lock(&self.state);
        self.last_seen = state.last_seen;
        self.last_packet_ms = state.last_packet_ms;
        self.rejected = state.rejected;
        self.received = state.received;
        state.error.clone().map_or(Ok(()), Err)
    }

    pub fn received(&self) -> u64 {
        lock(&self.state).received
    }

    pub fn rejected(&self) -> u64 {
        lock(&self.state).rejected
    }

    pub fn online(&self, now: Instant) -> Option<bool> {
        lock(&self.state)
            .last_seen
            .map(|seen| now.saturating_duration_since(seen) <= self.timeout)
    }

    pub fn is_auxiliary_online(&self, now: Instant) -> bool {
        self.online(now) == Some(true)
    }

    pub fn standalone_metrics(&self, now: Instant, at_ms: u64) -> Metrics {
        let state = lock(&self.state);
        Metrics {
            ac_line: state
                .last_seen
                .zip(state.last_packet_ms)
                .map(|(seen, packet_ms)| {
                    let value = now.saturating_duration_since(seen) <= self.timeout;
                    Datum {
                        value,
                        at_ms: if value { packet_ms } else { at_ms },
                    }
                }),
            ..Metrics::default()
        }
    }
}

impl Drop for HeartbeatListener {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

pub async fn send_heartbeat_loop(
    target: SocketAddr,
    token: Option<&str>,
    interval: Duration,
    duration: Duration,
    mut stop: watch::Receiver<bool>,
) -> Result<u64, TransportError> {
    if interval.is_zero() {
        return Err(TransportError::Config(
            "heartbeat interval must be positive",
        ));
    }
    let token_prefix = match token.filter(|value| !value.is_empty()) {
        Some(value) if value.chars().any(char::is_whitespace) || value.len() > MAX_PACKET - 30 => {
            return Err(TransportError::Config("invalid heartbeat token"));
        }
        Some(value) => format!("{value} "),
        None => String::new(),
    };
    let local = if target.is_ipv4() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    };
    let socket = UdpSocket::bind((local, 0))
        .await
        .map_err(|error| io_error("heartbeat sender bind", error))?;
    let mut ticks = time::interval(interval);
    ticks.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let deadline = time::sleep(duration);
    tokio::pin!(deadline);
    let mut sent = 0u64;
    loop {
        tokio::select! {
            biased;
            () = cancelled(&mut stop) => return Ok(sent),
            () = &mut deadline => return Ok(sent),
            _ = ticks.tick() => {}
        }
        let stamp = unix_time();
        let packet = format!(
            "hb {token_prefix}{}.{:03}",
            stamp.as_secs(),
            stamp.subsec_millis()
        );
        tokio::select! {
            biased;
            () = cancelled(&mut stop) => return Ok(sent),
            () = &mut deadline => return Ok(sent),
            result = socket.send_to(packet.as_bytes(), target) => {
                result.map_err(|error| io_error("heartbeat send", error))?;
                sent = sent.saturating_add(1);
            }
        }
    }
}
