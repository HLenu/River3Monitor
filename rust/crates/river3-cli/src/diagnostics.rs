use std::{hint::black_box, time::Instant};

use anyhow::{ensure, Result};
use river3_core::grid::{evaluate, Charge, Datum, Grid, Metrics, Rule};
use river3_protocol::{
    ble_crypto::{decrypt_aes_cbc, encrypt_aes_cbc},
    decode_mqtt,
    secp160r1::KeyPair,
    TelemetryCache,
};
use river3_storage::{HistoryStore, SampleRow};
use serde_json::json;

use crate::{print_json, replay::fixture_packet};

fn datum<T>(value: T) -> Option<Datum<T>> {
    Some(Datum { value, at_ms: 1 })
}

pub(crate) fn selftest() -> Result<()> {
    let grid_cases = [
        (
            "grid auto",
            Rule::Auto,
            Metrics {
                ac_line: datum(true),
                voltage: datum(0.0),
                ..Metrics::default()
            },
            Grid::Online,
        ),
        (
            "grid voltage",
            Rule::Voltage,
            Metrics {
                voltage: datum(0.0),
                ..Metrics::default()
            },
            Grid::Offline,
        ),
        (
            "grid power",
            Rule::Power,
            Metrics {
                ac_power: datum(25.0),
                ..Metrics::default()
            },
            Grid::Online,
        ),
        (
            "grid charge",
            Rule::Charge,
            Metrics {
                charge: datum(Charge::Discharging),
                ..Metrics::default()
            },
            Grid::Offline,
        ),
        (
            "grid solar",
            Rule::Auto,
            Metrics {
                total_power: datum(100.0),
                solar: datum(100.0),
                charge: datum(Charge::Discharging),
                ..Metrics::default()
            },
            Grid::Offline,
        ),
        (
            "grid charge ceiling",
            Rule::Auto,
            Metrics {
                ac_power: datum(0.0),
                charge: datum(Charge::Discharging),
                soc: datum(95.0),
                ceiling: datum(80.0),
                ..Metrics::default()
            },
            Grid::Unknown,
        ),
    ];
    let mut failures = 0;
    for (name, rule, metrics, expected) in grid_cases {
        let actual = evaluate(&metrics, rule, 100.0, 5.0).grid;
        let result = (|| {
            ensure!(actual == expected, "expected {expected:?}, got {actual:?}");
            Ok(())
        })();
        failures += report(name, result);
    }
    for (name, test) in [
        ("MQTT protobuf", check_mqtt as fn() -> Result<()>),
        ("SECP160r1 ECDH", check_ecdh),
        ("AES-CBC", check_aes),
        ("SQLite history", check_history),
        #[cfg(windows)]
        ("Windows DPAPI", check_dpapi),
    ] {
        failures += report(name, test());
    }
    ensure!(failures == 0, "{failures} selftest checks failed");
    Ok(())
}

fn report(name: &str, result: Result<()>) -> usize {
    match result {
        Ok(()) => {
            println!("PASS  {name}");
            0
        }
        Err(error) => {
            println!("FAIL  {name}  {error:#}");
            1
        }
    }
}

fn check_mqtt() -> Result<()> {
    let raw = decode_mqtt(&fixture_packet()?)?;
    let mut cache = TelemetryCache::default();
    cache.merge(raw, 1);
    let metrics = cache.snapshot(1, 1);
    ensure!(metrics.soc == datum(88.0), "fixture SOC mismatch");
    ensure!(
        metrics.ac_power == datum(305.5),
        "fixture AC input mismatch"
    );
    Ok(())
}

fn keypair(scalar: u8) -> Result<KeyPair> {
    // Fixed full-width scalars keep benchmark work reproducible.
    Ok(KeyPair::from_private_bytes(&[scalar; 20])?)
}

fn check_ecdh() -> Result<()> {
    let alice = keypair(0x23)?;
    let bob = keypair(0x78)?;
    let secret = alice.shared_secret(bob.public_bytes())?;
    ensure!(
        secret != [0; 20] && secret == bob.shared_secret(alice.public_bytes())?,
        "ECDH secret mismatch"
    );
    Ok(())
}

fn check_aes() -> Result<()> {
    let plaintext = b"River3Monitor BLE";
    let key = [0x42; 16];
    let iv = [0x17; 16];
    let ciphertext = encrypt_aes_cbc(plaintext, &key, &iv);
    ensure!(
        ciphertext.len() == 32 && decrypt_aes_cbc(&ciphertext, &key, &iv) == plaintext,
        "AES-CBC roundtrip mismatch"
    );
    Ok(())
}

fn sample() -> SampleRow {
    SampleRow {
        ts_ms: 0,
        device_id: "river3-test".into(),
        device_name: "RIVER 3".into(),
        source: "app".into(),
        grid: Grid::Online,
        soc: Some(88.0),
        out_w: Some(50.0),
        in_w: Some(100.0),
        ac_in_w: Some(100.0),
        pv_w: None,
        voltage: Some(120.0),
        remain_min: None,
        temp_c: None,
    }
}

fn check_history() -> Result<()> {
    let store = HistoryStore::open_in_memory()?;
    let mut sample = sample();
    for (index, grid) in [Grid::Online, Grid::Offline, Grid::Offline, Grid::Online]
        .into_iter()
        .enumerate()
    {
        sample.ts_ms = index as i64 * 30_000;
        sample.grid = grid;
        store.insert_sample_row(&sample)?;
    }
    let history = store.query_history(Some(&sample.device_id), 1.0, 0, 90.0)?;
    ensure!(
        history.summary.rows == 4
            && history.summary.outages == 1
            && history.summary.outage_minutes == 1.0
            && history.summary.soc_min == Some(88.0)
            && history.summary.out_w_avg == Some(50.0),
        "history summary mismatch"
    );
    Ok(())
}

#[cfg(windows)]
fn check_dpapi() -> Result<()> {
    let plaintext = "River3Monitor DPAPI selftest";
    ensure!(river3_storage::dpapi_available(), "DPAPI unavailable");
    let protected = river3_storage::protect(plaintext)?;
    ensure!(
        protected.starts_with(river3_storage::DPAPI_PREFIX)
            && river3_storage::unprotect(&protected)? == plaintext,
        "DPAPI roundtrip mismatch"
    );
    Ok(())
}

pub(crate) fn bench(iterations: u64, json: bool) -> Result<()> {
    let metrics = Metrics {
        voltage: datum(120.0),
        ac_power: datum(40.0),
        charge: datum(Charge::Charging),
        ..Metrics::default()
    };
    let packet = fixture_packet()?;
    let alice = keypair(0x23)?;
    let bob = keypair(0x78)?;
    let history = HistoryStore::open_in_memory()?;
    let mut sample = sample();
    const SAMPLE_COUNT: i64 = 8_640;
    for index in 0..SAMPLE_COUNT {
        sample.ts_ms = index * 10_000;
        history.insert_sample_row(&sample)?;
    }
    let grid_seconds = measure(iterations, || {
        black_box(evaluate(black_box(&metrics), Rule::Auto, 100.0, 5.0));
        Ok(())
    })?;
    let mqtt_seconds = measure(iterations, || {
        black_box(decode_mqtt(black_box(&packet))?);
        Ok(())
    })?;
    let ecdh_seconds = measure(iterations, || {
        black_box(alice.shared_secret(black_box(bob.public_bytes()))?);
        Ok(())
    })?;
    let history_iterations = iterations.min(100);
    let history_seconds = measure(history_iterations, || {
        black_box(history.query_history(
            Some(black_box(&sample.device_id)),
            24.0,
            240,
            86_400.0,
        )?);
        Ok(())
    })?;

    let count = iterations as f64;
    let grid_rate = count / grid_seconds;
    let grid_ns = grid_seconds * 1e9 / count;
    let mqtt_rate = count / mqtt_seconds;
    let mqtt_us = mqtt_seconds * 1e6 / count;
    let ecdh_us = ecdh_seconds * 1e6 / count;
    let history_ms = history_seconds * 1e3 / history_iterations as f64;
    if json {
        return print_json(&json!({
            "iterations": iterations,
            "grid": { "evals_per_sec": grid_rate, "ns_per_op": grid_ns },
            "mqtt": { "packets_per_sec": mqtt_rate, "us_per_op": mqtt_us },
            "ecdh": { "us_per_op": ecdh_us },
            "history": { "iterations": history_iterations, "samples": SAMPLE_COUNT, "ms_per_query": history_ms },
        }));
    }

    println!("Grid          {grid_rate:>12.0} evals/s    {grid_ns:>10.2} ns/op");
    println!("MQTT          {mqtt_rate:>12.0} packets/s  {mqtt_us:>10.2} µs/op");
    println!("SECP160r1     {ecdh_us:>12.2} µs/op");
    println!("History 24h   {history_ms:>12.2} ms/query   {SAMPLE_COUNT} samples, {history_iterations} queries");
    Ok(())
}

fn measure(iterations: u64, mut operation: impl FnMut() -> Result<()>) -> Result<f64> {
    let start = Instant::now();
    for _ in 0..iterations {
        operation()?;
    }
    Ok(start.elapsed().as_secs_f64().max(f64::EPSILON))
}
