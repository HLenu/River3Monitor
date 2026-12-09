#![forbid(unsafe_code)]
mod auth;
use auth::{Config, Credentials};
use river3_monitor::{monitor::{Channel, Monitor, Policy, Source}, protocol::{decode_mqtt, recognized_key, RawMetrics, TelemetryCache}, replay};
use rumqttc::{Client, Event, MqttOptions, Packet, QoS, Transport, SubscribeReasonCode};
use serde_json::{json, Value};
use std::{io::{self, Write}, sync::mpsc::{self, SyncSender}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use uuid::Uuid;

const MAX_PACKET: usize = 1024 * 1024;
type R<T> = Result<T, &'static str>;
enum Message {
    Connected(u64),
    Data { generation: u64, at_ms: u64, raw: RawMetrics },
    Lost(u64),
}
struct Topics { property: String, get: String, reply: String }
impl Topics {
    fn new(user: &str, sn: &str) -> Self {
        let get = format!("/app/{user}/{sn}/thing/property/get");
        Self { property: format!("/app/device/property/{sn}"), reply: format!("{get}_reply"), get }
    }
    fn accepts(&self, topic: &str) -> bool { topic == self.property || topic == self.reply }
}
fn millis(start: Instant) -> u64 { start.elapsed().as_millis().min(u64::MAX as u128) as u64 }
fn decode(payload: &[u8]) -> RawMetrics {
    if payload.len() > MAX_PACKET { return RawMetrics::new(); }
    if let Ok(raw) = decode_mqtt(payload) {
        if !raw.is_empty() { return raw; }
    }
    let Ok(v) = serde_json::from_slice::<Value>(payload) else { return RawMetrics::new(); };
    let Some(q) = v.get("quotaMap").or_else(|| v.get("data").and_then(|d| d.get("quotaMap"))).and_then(Value::as_object) else { return RawMetrics::new(); };
    q.iter().filter(|(k, _)| recognized_key(k)).filter_map(|(k,v)| {
        let val = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))?;
        Some((k.clone(), val))
    }).collect()
}
fn refresh(client: &Client, topics: &Topics) -> R<()> {
    let payload = json!({"version":"1.1","moduleType":0,"operateType":"latestQuotas","params":{}}).to_string();
    client.try_publish(topics.get.clone(), QoS::AtMostOnce, false, payload).map_err(|_| "MQTT refresh queue failed")
}
fn connection(cfg: &Config, cert: Credentials, generation: u64, start: Instant, tx: &SyncSender<Message>) -> R<()> {
    let topics = Topics::new(&cert.user_id, &cfg.sn);
    let id = format!("ANDROID_{}_{}", Uuid::new_v4().simple().to_string().to_uppercase(), cert.user_id);
    let mut options = MqttOptions::new(id, cert.broker, cert.port);
    options.set_credentials(cert.username, cert.password)
        .set_clean_session(true).set_keep_alive(Duration::from_secs(20))
        .set_max_packet_size(MAX_PACKET, MAX_PACKET)
        .set_transport(Transport::tls_with_default_config());
    let (client, mut conn) = Client::new(options, 16);
    let mut subscribed = 0;
    let mut last_refresh = Instant::now();
    for event in conn.iter() {
        let event = event.map_err(|_| "MQTT transport disconnected")?;
        match event {
            Event::Incoming(Packet::ConnAck(_)) => {
                // A fresh connection resets all cached evidence.
                tx.send(Message::Connected(generation)).map_err(|_| "monitor stopped")?;
                client.try_subscribe(topics.property.clone(), QoS::AtMostOnce).map_err(|_| "MQTT property subscription failed")?;
                client.try_subscribe(topics.reply.clone(), QoS::AtMostOnce).map_err(|_| "MQTT reply subscription failed")?;
            }
            Event::Incoming(Packet::SubAck(ack)) => {
                if ack.return_codes.is_empty() || ack.return_codes.iter().any(|c| matches!(c, SubscribeReasonCode::Failure)) {
                    return Err("MQTT subscription rejected");
                }
                subscribed += 1;
                if subscribed == 2 { refresh(&client, &topics)?; last_refresh = Instant::now(); }
            }
            Event::Incoming(Packet::Publish(p)) if topics.accepts(&p.topic) && !p.retain => {
                let raw = decode(&p.payload);
                if !raw.is_empty() {
                    tx.send(Message::Data { generation, at_ms: millis(start), raw }).map_err(|_| "monitor stopped")?;
                }
            }
            _ => {}
        }
        if subscribed >= 2 && last_refresh.elapsed() >= Duration::from_secs(30) {
            refresh(&client, &topics)?;
            last_refresh = Instant::now();
        }
    }
    Err("MQTT event loop stopped")
}
fn worker(cfg: Config, start: Instant, tx: SyncSender<Message>) {
    let mut generation = 0u64;
    let mut backoff = 5u64;
    loop {
        generation = generation.saturating_add(1);
        let started = Instant::now();
        let result = cfg.acquire().and_then(|cert| connection(&cfg, cert, generation, start, &tx));
        if matches!(result, Err("monitor stopped")) { return; }
        if tx.send(Message::Lost(generation)).is_err() { return; }
        if let Err(msg) = result { eprintln!("cloud: {msg}"); }
        if started.elapsed() >= Duration::from_secs(60) { backoff = 5; }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(60);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--help"] {
        println!("river3-cloud: read-only EcoFlow App MQTT monitor\nSet RIVER3_APP_ACCOUNT, RIVER3_APP_PASSWORD, RIVER3_DEVICE_SN and optional RIVER3_APP_AREA_CODE / RIVER3_APP_HOST locally.");
        return Ok(());
    }
    if !args.is_empty() { return Err("expected no arguments or --help".into()); }
    let cfg = Config::from_env()?;
    let start = Instant::now();
    let (tx, rx) = mpsc::sync_channel(64);
    std::thread::spawn(move || worker(cfg, start, tx));
    let mut cache = TelemetryCache::default();
    let policy = Policy::default();
    let mut monitor = Monitor::new(policy)?;
    let mut generation = 0;
    let mut out = io::stdout().lock();
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Message::Connected(g)) => {
                generation = g; cache.clear();
                eprintln!("cloud: connected");
            }
            Ok(Message::Lost(g)) => { generation = generation.max(g); cache.clear(); }
            Ok(Message::Data { generation: g, at_ms, raw }) if g == generation => cache.merge(raw, at_ms),
            Ok(Message::Data { .. }) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("cloud worker exited".into()),
        }
        let now = millis(start);
        let snapshot = monitor.tick(Channel { source: Source::App, generation }, cache.snapshot(now, policy.max_age_ms), now, false)?;
        if let Some(event) = snapshot.event { eprintln!("event: {event:?}"); }
        writeln!(out, "{}", replay::status_epoch(&snapshot, SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64()))?;
        out.flush()?;
    }
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); std::process::ExitCode::FAILURE }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn topics_are_exactly_scoped() {
        let t = Topics::new("123","TEST");
        assert_eq!(t.property, "/app/device/property/TEST");
        assert_eq!(t.get, "/app/123/TEST/thing/property/get");
        assert_eq!(t.reply, "/app/123/TEST/thing/property/get_reply");
        assert!(!t.accepts(&t.get));
        assert!(!t.accepts("/app/device/property/OTHER"));
    }
    #[test]
    fn json_quota_fallback_has_bounded_known_keys() {
        let raw = decode(br#"{"data":{"quotaMap":{"bms_batt_soc":"88","pow_get_ac_in":23,"unknown":99,"cms_batt_soc":true}}}"#);
        assert_eq!(raw.len(), 2);
        assert_eq!(raw["bms_batt_soc"],88.0);
        assert_eq!(raw["pow_get_ac_in"],23.0);
        assert!(decode(b"bad bytes").is_empty());
    }
    #[test]
    fn old_raw_fixture_routes_to_native_decoder() {
        let line = include_str!("../../examples/mqtt.frames").lines().nth(1).unwrap();
        let raw = decode(line.split_whitespace().nth(3).unwrap().as_bytes());
        assert_eq!(raw["bms_batt_soc"], 88.0);
    }
}
