use std::io::{self, BufRead, Write};

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use river3_core::{
    grid::Metrics,
    monitor::{Channel, MonitorEngine, Policy, ShutdownIntent, Source},
    replay,
};
use river3_protocol::{decode_ble_payload, decode_mqtt, frame, TelemetryCache};

#[derive(Default)]
struct FrameReplay {
    channel: Option<Channel>,
    cache: TelemetryCache,
}

impl FrameReplay {
    fn parse(&mut self, line: &str, max_age_ms: u64) -> Result<(u64, Channel, bool, Metrics)> {
        let (now, generation, encoding, payload) = frame_columns(line)?;
        let now = now.parse()?;
        let generation = generation.parse()?;
        let (source, raw) = match encoding {
            "mqtt-base64" => (Source::App, decode_mqtt(&STANDARD.decode(payload)?)?),
            "mqtt-hex" => (Source::App, decode_mqtt(&decode_hex(payload)?)?),
            "ble-inner-hex" => {
                let inner =
                    frame::parse_inner(&decode_hex(payload)?).context("invalid BLE inner frame")?;
                (
                    Source::Ble,
                    decode_ble_payload(inner.command.0, inner.command.1, &inner.payload)?,
                )
            }
            _ => bail!("unknown frame encoding {encoding}"),
        };
        let channel = Channel { source, generation };
        if self.channel != Some(channel) {
            self.cache.clear();
            self.channel = Some(channel);
        }
        self.cache.merge(raw, now);
        Ok((now, channel, false, self.cache.snapshot(now, max_age_ms)))
    }
}

fn frame_columns(line: &str) -> Result<(&str, &str, &str, &str)> {
    let mut fields = line.split_ascii_whitespace();
    match (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) {
        (Some(a), Some(b), Some(c), Some(d), None) => Ok((a, b, c, d)),
        _ => bail!("expected now_ms generation encoding payload"),
    }
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        bail!("hex payload has an odd number of digits");
    }
    pairs
        .iter()
        .map(|pair| {
            let high = hex_digit(pair[0])?;
            let low = hex_digit(pair[1])?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn hex_digit(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => bail!("invalid hex digit"),
    }
}

pub(crate) fn fixture_packet() -> Result<Vec<u8>> {
    let fixture = include_str!("../../../examples/mqtt.frames");
    let line = fixture
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .context("missing MQTT fixture line")?;
    let (_, _, encoding, payload) = frame_columns(line)?;
    anyhow::ensure!(encoding == "mqtt-base64", "expected a base64 MQTT fixture");
    Ok(STANDARD.decode(payload)?)
}

pub(crate) fn run(frames: bool, simulate_shutdown: bool) -> Result<()> {
    let policy = Policy {
        auto_shutdown: simulate_shutdown,
        dry_run: true,
        ..Policy::default()
    };
    let max_age_ms = policy.max_age_ms;
    let mut monitor = MonitorEngine::new(policy)?;
    let mut frame_replay = FrameReplay::default();
    let mut out = io::BufWriter::new(io::stdout().lock());

    for (index, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || (!frames && line.starts_with("now_ms,")) {
            continue;
        }
        let sample = if frames {
            frame_replay.parse(line, max_age_ms)
        } else {
            replay::parse(line).map_err(Into::into)
        };
        let (now, channel, heartbeat, metrics) =
            sample.with_context(|| format!("stdin line {}", index + 1))?;
        let tick = monitor
            .tick(channel, metrics, now, heartbeat, None)
            .with_context(|| format!("stdin line {}", index + 1))?;
        if let Some(intent) = tick.shutdown_intent {
            monitor.set_shutdown_latched(intent == ShutdownIntent::Start);
            let action = match intent {
                ShutdownIntent::Start => "shutdown",
                ShutdownIntent::Cancel => "shutdown cancellation",
            };
            eprintln!("Simulated {action} at {now} ms");
        }
        writeln!(out, "{}", replay::status(&tick, now))?;
    }
    out.flush()?;
    Ok(())
}
