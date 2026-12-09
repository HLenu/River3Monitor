use std::{fs, path::Path, time::Instant};

use anyhow::{bail, ensure, Result};
use river3_core::{
    grid::{evaluate, Metrics},
    monitor::Source,
    runtime::{estimate_remain_minutes, fmt_minutes},
};
use river3_ipc::BleDeviceInfo;
use river3_notify::send_test_notify;
use river3_protocol::TelemetryCache;
use river3_storage::LoadedConfig;
use river3_transport::{
    app_mqtt::fetch_user_id,
    ble::{ble_read_once, scan_ble_devices},
    local_ups::read_local_ups,
    monotonic_ms,
    supervisor::{resolve_source, SourceSupervisor},
};
use tokio::time::{self, Duration};

use crate::{print_json, quantity};

pub(crate) async fn scan(seconds: u64, json: bool, cache_path: Option<&Path>) -> Result<()> {
    let devices = scan_ble_devices(Duration::from_secs(seconds))
        .await?
        .into_iter()
        .map(|device| BleDeviceInfo {
            name: device.name,
            address: device.address,
            rssi: device.rssi,
            is_ecoflow: device.is_ecoflow,
        })
        .collect::<Vec<_>>();
    if let Some(path) = cache_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_vec_pretty(&devices)?)?;
    }
    if json {
        return print_json(&serde_json::to_value(&devices)?);
    }
    println!("Name                     Address                   RSSI  EcoFlow");
    for device in devices {
        let rssi = device
            .rssi
            .map_or_else(|| "—".into(), |rssi| format!("{rssi} dBm"));
        let ecoflow = if device.is_ecoflow { "yes" } else { "no" };
        println!(
            "{:<24} {:<20} {:>9}  {ecoflow}",
            device.name, device.address, rssi
        );
    }
    Ok(())
}

async fn ble_metrics(
    loaded: &LoadedConfig,
    sn: Option<&str>,
    address: Option<&str>,
    name: Option<&str>,
    seconds: u64,
) -> Result<Metrics> {
    let cfg = &loaded.config;
    let sn = sn.unwrap_or(&cfg.ecoflow.device_sn).trim();
    ensure!(
        river3_protocol::app_auth::valid_identifier(sn),
        "a valid BLE serial is required"
    );
    let user_id = cfg.ble.user_id.trim();
    let resolved;
    let user_id = if user_id.is_empty() || user_id.eq_ignore_ascii_case("auto") {
        resolved =
            fetch_user_id(&cfg.ecoflow, Duration::from_secs(cfg.monitor.http_timeout)).await?;
        &resolved
    } else {
        user_id
    };
    let address = address.unwrap_or(&cfg.ble.address).trim();
    let name = name.unwrap_or(&cfg.ble.name).trim();
    let raw = ble_read_once(
        (!address.is_empty()).then_some(address),
        if name.is_empty() { "EF-R3" } else { name },
        user_id,
        sn,
        Duration::from_secs(seconds),
    )
    .await?;
    let mut cache = TelemetryCache::default();
    cache.merge(raw, 0);
    Ok(cache.snapshot(0, 30_000))
}

pub(crate) async fn read_ble(
    loaded: &LoadedConfig,
    sn: Option<&str>,
    address: Option<&str>,
    name: Option<&str>,
    seconds: u64,
) -> Result<()> {
    let metrics = ble_metrics(loaded, sn, address, name, seconds).await?;
    print_metrics(loaded, Source::Ble, &metrics)
}

pub(crate) async fn probe(loaded: &LoadedConfig, no_notify: bool) -> Result<()> {
    let source = resolve_source(&loaded.config)?;
    let metrics = match source {
        Source::Local => read_local_ups(0)?.0,
        Source::Ble => ble_metrics(loaded, None, None, None, 30).await?,
        Source::App | Source::Public | Source::Heartbeat => probe_source(loaded, source).await?,
    };
    print_metrics(loaded, source, &metrics)?;
    if !no_notify {
        notify(
            loaded,
            None,
            "River3Monitor probe",
            &format!("Telemetry source: {}", source.label()),
        )
        .await;
    }
    Ok(())
}

async fn probe_source(loaded: &LoadedConfig, source: Source) -> Result<Metrics> {
    let mut config = loaded.config.clone();
    config.heartbeat.enabled = false;
    config.devices.clear();
    let origin = Instant::now();
    let mut supervisor = SourceSupervisor::start(&config, origin).await?;
    let wait = match source {
        Source::Heartbeat => 10,
        Source::App => 75,
        _ => 30,
    };
    if source == Source::App {
        eprintln!("Connected to App MQTT; waiting for device telemetry (up to {wait}s)...");
    }
    let result = time::timeout(Duration::from_secs(wait), async {
        loop {
            let (reading, _) = supervisor
                .read_primary(monotonic_ms(origin), 30_000, false)
                .await?;
            if let Some(reading) = reading {
                return Ok::<_, river3_transport::TransportError>(reading.metrics);
            }
            time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    supervisor.stop_all().await;
    match result {
        Ok(reading) => Ok(reading?),
        Err(_) => bail!("no {} telemetry received within {wait}s", source.label()),
    }
}

fn print_metrics(loaded: &LoadedConfig, source: Source, metrics: &Metrics) -> Result<()> {
    let policy = loaded.to_core_policy()?;
    let verdict = evaluate(
        metrics,
        policy.rule,
        policy.voltage_threshold,
        policy.power_threshold,
    );
    let remain = estimate_remain_minutes(metrics, policy.capacity_wh)
        .or_else(|| metrics.remain_min.map(|m| m.value));
    println!(
        "{}  Grid {}  SOC {}  In {}  Out {}  Runtime {}",
        source.label(),
        verdict.grid.as_str(),
        quantity(metrics.soc.map(|m| m.value), "%"),
        quantity(metrics.input_power(), " W"),
        quantity(metrics.output.map(|m| m.value), " W"),
        fmt_minutes(remain)
    );
    println!(
        "AC {}  Solar {}  Voltage {}  Temperature {}",
        quantity(metrics.ac_power.map(|m| m.value), " W"),
        quantity(metrics.solar.map(|m| m.value), " W"),
        quantity(metrics.voltage.map(|m| m.value), " V"),
        quantity(metrics.temp_c.map(|m| m.value), " °C")
    );
    Ok(())
}

pub(crate) async fn notify(
    loaded: &LoadedConfig,
    channel: Option<&str>,
    title: &str,
    body: &str,
) -> bool {
    let channels = loaded.effective_channels();
    let report = send_test_notify(&loaded.config.push, &channels, channel, title, body).await;
    if report.results.is_empty() {
        println!("No notification channels configured");
    }
    for result in report.results {
        println!(
            "{:<16} {:<10} {}",
            result.channel, result.status, result.detail
        );
    }
    report.success
}
