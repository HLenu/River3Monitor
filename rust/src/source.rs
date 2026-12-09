//! Concrete sources available without external runtime dependencies.
use crate::grid::{Datum, Metrics};
use std::{io, net::{IpAddr, SocketAddr, UdpSocket}, time::{Duration, Instant}};

pub struct Heartbeat {
    socket: UdpSocket,
    timeout: Duration,
    allowed: Option<IpAddr>,
    token: Option<String>,
    last_seen: Option<Instant>,
    pub rejected: u64,
}
impl Heartbeat {
    pub fn bind(addr: SocketAddr, timeout: Duration, allowed: Option<IpAddr>, token: Option<String>) -> io::Result<Self> {
        if timeout < Duration::from_secs(1) || token.as_ref().is_some_and(|s| s.is_empty() || s.chars().any(char::is_whitespace)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid heartbeat timeout or token"));
        }
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, timeout, allowed, token, last_seen: None, rejected: 0 })
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> { self.socket.local_addr() }
    pub fn drain(&mut self) -> io::Result<()> {
        // A bounded per-tick budget prevents an input flood from starving the engine.
        let mut buf = [0; 513];
        for _ in 0..64 {
            match self.socket.recv_from(&mut buf) {
                Ok((n, addr)) => {
                    if n <= 512 && self.allowed.map_or(true, |ip| ip == addr.ip()) && valid_packet(&buf[..n], self.token.as_deref()) {
                        self.last_seen = Some(Instant::now());
                    } else { self.rejected = self.rejected.saturating_add(1); }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    pub fn online(&self, now: Instant) -> Option<bool> {
        self.last_seen.map(|seen| now.saturating_duration_since(seen) <= self.timeout)
    }
    pub fn metrics(&self, now: Instant, at_ms: u64) -> Metrics {
        Metrics { ac_line: self.online(now).map(|value| Datum { value, at_ms }), ..Metrics::default() }
    }
}
fn valid_packet(bytes: &[u8], token: Option<&str>) -> bool {
    let Ok(s) = std::str::from_utf8(bytes) else { return false };
    let mut parts = s.split_whitespace();
    if parts.next() != Some("hb") { return false; }
    let Some(expected) = token else { return true };
    let Some(actual) = parts.next() else { return false };
    if actual.len() != expected.len() { return false; }
    actual.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Windows GetSystemPowerStatus projection kept pure for fixture tests.
/// It reports the system battery, not a model-specific River3 identity.
pub fn local_metrics(ac_line: u8, battery_flag: u8, battery_percent: u8, at_ms: u64) -> Metrics {
    if battery_flag == 255 || battery_flag & 0x80 != 0 || ac_line > 1 { return Metrics::default(); }
    Metrics { ac_line: Some(Datum { value: ac_line == 1, at_ms }),
        soc: (battery_percent <= 100).then_some(Datum { value: battery_percent as f64, at_ms }),
        ..Metrics::default() }
}
