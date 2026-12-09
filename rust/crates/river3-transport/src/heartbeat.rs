use std::{
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

use river3_core::grid::{Datum, Metrics};
use subtle::ConstantTimeEq;
use tokio::{net::UdpSocket, sync::watch, time};

use crate::{cancelled, io_error, unix_time, TransportError};

const MAX_PACKET: usize = 512;
const MAX_DRAIN: usize = 64;

pub struct HeartbeatListener {
    socket: UdpSocket,
    timeout: Duration,
    allowed_senders: Vec<IpAddr>,
    token: Option<String>,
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
        let socket = UdpSocket::bind(address)
            .await
            .map_err(|error| io_error("heartbeat bind", error))?;
        Ok(Self {
            socket,
            timeout,
            allowed_senders: allowed_senders.unwrap_or_default(),
            token: token.filter(|value| !value.is_empty()),
            last_seen: None,
            last_packet_ms: None,
            rejected: 0,
            received: 0,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        self.socket
            .local_addr()
            .map_err(|error| io_error("heartbeat local address", error))
    }

    /// Drains ready datagrams, using the caller's monotonic timestamps for their observations.
    pub fn poll(&mut self, now: Instant, at_ms: u64) -> Result<(), TransportError> {
        // The extra byte detects truncation on platforms that return a successful short read.
        let mut bytes = [0; MAX_PACKET + 1];
        for _ in 0..MAX_DRAIN {
            let (len, sender) = match self.socket.try_recv_from(&mut bytes) {
                Ok(packet) => packet,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                #[cfg(windows)]
                Err(error) if error.raw_os_error() == Some(10040) => {
                    // WSAEMSGSIZE discards the oversized datagram.
                    self.rejected = self.rejected.saturating_add(1);
                    continue;
                }
                Err(error) => return Err(io_error("heartbeat receive", error)),
            };
            if len <= MAX_PACKET && self.accepts(&bytes[..len], sender.ip()) {
                self.last_seen = Some(now);
                self.last_packet_ms = Some(at_ms);
                self.received = self.received.saturating_add(1);
            } else {
                self.rejected = self.rejected.saturating_add(1);
            }
        }
        Ok(())
    }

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
                fields.next().is_some_and(|field| {
                    bool::from(token.as_bytes().ct_eq(field.as_bytes()))
                })
            })
    }

    pub fn online(&self, now: Instant) -> Option<bool> {
        self.last_seen
            .map(|seen| now.saturating_duration_since(seen) <= self.timeout)
    }

    pub fn is_auxiliary_online(&self, now: Instant) -> bool {
        self.online(now) == Some(true)
    }

    pub fn standalone_metrics(&self, now: Instant, at_ms: u64) -> Metrics {
        Metrics {
            ac_line: self.online(now).map(|value| Datum {
                value,
                at_ms: if value { self.last_packet_ms.unwrap_or(at_ms) } else { at_ms },
            }),
            ..Metrics::default()
        }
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
        return Err(TransportError::Config("heartbeat interval must be positive"));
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
        let packet = format!("hb {token_prefix}{}.{:03}", stamp.as_secs(), stamp.subsec_millis());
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
