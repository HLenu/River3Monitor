mod native;
use river3_monitor::{grid::Metrics, monitor::{Channel, Monitor, Policy, Snapshot, Source}, protocol::{decode_mqtt, decode_ble_payload, frame, TelemetryCache}, replay, source::Heartbeat};
use std::{io::{self, BufRead, Write}, net::{IpAddr, SocketAddr}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, message.into()) }
fn engine(simulate: bool) -> Result<Monitor> {
    Ok(Monitor::new(Policy { simulate_shutdown: simulate, ..Policy::default() }).map_err(invalid)?)
}
fn emit(m: &mut Monitor, s: Snapshot, out: &mut impl Write, epoch: f64) -> Result<()> {
    if let Some(event) = s.event { eprintln!("event: {event:?}"); }
    if let Some(intent) = s.intent { eprintln!("simulation: {intent:?}"); m.acknowledge_simulation(intent); }
    writeln!(out, "{}", replay::status_epoch(&s, epoch))?;
    out.flush()?;
    Ok(())
}
fn replay_trace(simulate: bool) -> Result<()> {
    let mut m = engine(simulate)?;
    let mut out = io::stdout().lock();
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') { continue; }
        let (now, channel, hb, raw) = replay::parse(&line)
            .map_err(|e| io::Error::new(e.kind(), format!("line {}: {e}", i + 1)))?;
        let s = m.tick(channel, raw, now, hb).map_err(invalid)?;
        emit(&mut m, s, &mut out, now as f64 / 1000.0)?;
    }
    Ok(())
}
fn unhex(text: &str) -> Result<Vec<u8>> {
    if !text.is_ascii() || text.len() % 2 != 0 || text.len() > 2 * 1024 * 1024 {
        return Err(invalid("invalid hex length").into());
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i+2], 16).map_err(|_| invalid("invalid hex").into())).collect()
}
/// A raw transport recording, not a live device connection.
fn replay_frames() -> Result<()> {
    let mut m = engine(false)?;
    let mut out = io::stdout().lock();
    let mut cache = TelemetryCache::default();
    let mut previous = None;
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') { continue; }
        let mut fields = line.split_whitespace();
        let missing = || invalid(format!("line {}: expected time generation format payload", i + 1));
        let now: u64 = fields.next().ok_or_else(missing)?.parse()?;
        let generation: u64 = fields.next().ok_or_else(missing)?.parse()?;
        let format = fields.next().ok_or_else(missing)?;
        let payload = fields.next().ok_or_else(missing)?;
        if fields.next().is_some() { return Err(invalid("extra columns").into()); }
        let (source, raw) = match format {
            "mqtt-base64" => (Source::App, decode_mqtt(payload.as_bytes())?),
            "mqtt-hex" => (Source::App, decode_mqtt(&unhex(payload)?)?),
            "ble-inner-hex" => {
                let inner = frame::parse_inner(&unhex(payload)?).ok_or_else(|| invalid("bad inner CRC or framing"))?;
                (Source::Ble, decode_ble_payload(inner.command.0, inner.command.1, &inner.payload)?)
            }
            _ => return Err(invalid("unknown frame format").into()),
        };
        let ch = Channel { source, generation };
        if previous != Some(ch) { cache.clear(); previous = Some(ch); }
        cache.merge(raw, now);
        let s = m.tick(ch, cache.snapshot(now, Policy::default().max_age_ms), now, false).map_err(invalid)?;
        emit(&mut m, s, &mut out, now as f64 / 1000.0)?;
    }
    Ok(())
}

fn live(source: Source, mut read: impl FnMut(u64) -> io::Result<Metrics>, ticks: Option<u64>) -> Result<()> {
    let mut monitor = engine(false)?;
    let mut out = io::stdout().lock();
    let start = Instant::now();
    let mut failures = 0u64;
    for tick in 0u64.. {
        let now = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let metrics = match read(now) {
            Ok(m) => { if failures > 0 { eprintln!("source read recovered"); } failures = 0; m }
            Err(e) => {
                if failures == 0 || failures % 60 == 0 { eprintln!("source read failed: {e}"); }
                failures = failures.saturating_add(1);
                Metrics::default()
            }
        };
        let s = monitor.tick(Channel { source, generation: 1 }, metrics, now, false).map_err(invalid)?;
        let epoch = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
        emit(&mut monitor, s, &mut out, epoch)?;
        if ticks.is_some_and(|limit| tick + 1 >= limit) { return Ok(()); }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}
fn heartbeat(args: &[String]) -> Result<()> {
    if args.len() < 2 || args.len() > 3 { return Err(invalid("expected heartbeat BIND_ADDR TIMEOUT_SECONDS [SENDER_IP]").into()); }
    let addr: SocketAddr = args[0].parse()?;
    let timeout: u64 = args[1].parse()?;
    let allowed: Option<IpAddr> = args.get(2).map(|s| s.parse()).transpose()?;
    let token = std::env::var("RIVER3_HEARTBEAT_TOKEN").ok();
    let mut source = Heartbeat::bind(addr, Duration::from_secs(timeout), allowed, token)?;
    eprintln!("heartbeat listening on {}", source.local_addr()?);
    live(Source::Heartbeat, |stamp| { source.drain()?; Ok(source.metrics(Instant::now(), stamp)) }, None)
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => help(),
        [a] if a == "--help" || a == "-h" => help(),
        [a] if a == "replay" => replay_trace(false),
        [a, b] if a == "replay" && b == "--simulate-shutdown" => replay_trace(true),
        [a] if a == "replay-frames" => replay_frames(),
        [a] if a == "local" => {
            if !cfg!(windows) { return Err(invalid("local source requires Windows").into()); }
            live(Source::Local, native::read, None)
        }
        [a, b] if a == "local" && b == "--once" => {
            let metrics = native::read(0)?;
            live(Source::Local, |_| Ok(metrics), Some(1))
        }
        [a, rest @ ..] if a == "heartbeat" => heartbeat(rest),
        _ => Err(invalid("unknown command; see --help").into()),
    }
}
fn help() -> Result<()> {
    println!("river3-monitor\n  replay [--simulate-shutdown]\n  replay-frames\n  local [--once] (Windows)\n  heartbeat BIND_ADDR TIMEOUT_SECONDS [SENDER_IP]\nNo real OS shutdown commands are invoked.");
    Ok(())
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); std::process::ExitCode::FAILURE }
    }
}
