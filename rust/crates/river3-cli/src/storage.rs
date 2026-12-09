use std::{fs, path::Path};

use anyhow::{ensure, Context, Result};
use chrono::{Local, Utc};
use river3_storage::{
    active_deadline, dpapi_available, lease_path_for, load_lease, Config, HistoryStore,
    LoadedConfig, DPAPI_PREFIX, SECRET_PATHS,
};
use serde_json::json;
use toml_edit::{DocumentMut, Item};

use crate::{print_json, quantity};

pub(crate) fn now_epoch() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

fn import_history(store: &HistoryStore, loaded: &LoadedConfig) -> Result<usize> {
    let configured_csv = loaded.resolve_path(&loaded.config.monitor.history_file);
    let csv = if configured_csv.try_exists()? {
        configured_csv
    } else {
        loaded.resolve_path("logs/history.csv")
    };
    if csv.try_exists()? {
        store
            .import_v2_csv(&csv)
            .with_context(|| format!("importing {}", csv.display()))
    } else {
        Ok(0)
    }
}

pub(crate) fn offline_status(loaded: &LoadedConfig, json: bool) -> Result<()> {
    let current = now_epoch();
    let db = loaded.resolve_path(&loaded.config.monitor.db_file);
    let sample = if db.try_exists()? {
        HistoryStore::open(&db)?
            .query_history(None, 0.0, 1, current)?
            .points
            .pop()
    } else {
        None
    };
    let state = loaded.resolve_path(&loaded.config.monitor.state_file);
    let deadline = load_lease(&state)
        .with_context(|| format!("reading {}", lease_path_for(&state).display()))?
        .and_then(|lease| active_deadline(&lease, loaded.config.safety.grace_seconds, current));
    if json {
        return print_json(&json!({
            "daemon_running": false,
            "latest_sample": sample,
            "shutdown_deadline_epoch": deadline,
        }));
    }
    println!("Offline history  [daemon stopped]");
    if let Some(point) = sample {
        let time =
            chrono::DateTime::from_timestamp_millis((point.ts_epoch * 1000.0).round() as i64)
                .map_or_else(
                    || "—".into(),
                    |time| time.with_timezone(&Local).format("%F %T").to_string(),
                );
        println!(
            "{time}  Grid {}  SOC {}  In {}  Out {}",
            point.grid.as_str(),
            quantity(point.soc, "%"),
            quantity(point.in_w, " W"),
            quantity(point.out_w, " W")
        );
    } else {
        println!("No recorded samples");
    }
    if let Some(deadline) = deadline {
        println!("Shutdown in {:.0}s", deadline - current);
    }
    Ok(())
}

pub(crate) fn history(
    loaded: &LoadedConfig,
    hours: f64,
    device: Option<&str>,
    export: Option<&Path>,
    json: bool,
) -> Result<()> {
    ensure!(
        hours.is_finite() && hours >= 0.0,
        "--hours must be finite and nonnegative"
    );
    let store = HistoryStore::open(&loaded.resolve_path(&loaded.config.monitor.db_file))?;
    if store.get_meta("v2_csv_imported")?.is_none() {
        import_history(&store, loaded)?;
    }
    if let Some(path) = export {
        let rows = store.export_csv(path, device, Some(hours))?;
        println!("Exported {rows} samples to {}", path.display());
        return Ok(());
    }

    let history = store.query_history(device, hours, 0, now_epoch())?;
    let summary = history.summary;
    if json {
        let mut output = serde_json::to_value(&summary)?;
        output["uptime_pct"] = json!(history.uptime_pct);
        return print_json(&output);
    }
    println!(
        "Samples {:>8}   Outages {:>5}   Outage time {:.1} min",
        summary.rows, summary.outages, summary.outage_minutes
    );
    println!(
        "SOC min {:>8}   Uptime {:>6}",
        quantity(summary.soc_min, "%"),
        quantity(history.uptime_pct, "%")
    );
    println!(
        "Output avg {:>8}   Max {:>8}   Energy {:>8}",
        quantity(summary.out_w_avg, " W"),
        quantity(summary.out_w_max, " W"),
        quantity(summary.est_wh, " Wh")
    );
    Ok(())
}

pub(crate) fn migrate(loaded: &LoadedConfig) -> Result<()> {
    let path = &loaded.path;
    let before: DocumentMut = fs::read_to_string(path)?.parse()?;
    let keys = [
        ("ecoflow.device_name", "ecoflow.device_name_match"),
        ("monitor.battery_wh", "monitor.capacity_wh"),
        ("quiet_hours.time_range", "monitor.quiet_hours"),
        ("quiet_hours.min_soc", "monitor.quiet_hours_min_soc"),
    ];
    let migrated = keys
        .iter()
        .filter(|(old, new)| {
            config_item(&before, old).is_some() && config_item(&before, new).is_none()
        })
        .map(|(_, new)| *new)
        .collect::<Vec<_>>();
    let encrypt = dpapi_available();
    if encrypt {
        ensure!(
            loaded.secret_warnings.is_empty(),
            "configuration has unreadable protected secrets"
        );
    }
    Config::save_atomic(path, &loaded.config, encrypt, false)?;
    let after: DocumentMut = fs::read_to_string(path)?.parse()?;
    let protected = protected_count(&after).saturating_sub(protected_count(&before));
    let store = HistoryStore::open(&loaded.resolve_path(&loaded.config.monitor.db_file))?;
    let imported = import_history(&store, loaded)?;
    println!("Migrated configuration keys  {}", migrated.len());
    for key in migrated {
        println!("  {key}");
    }
    println!("Secrets protected            {protected}");
    println!("History rows imported        {imported}");
    Ok(())
}

fn config_item<'a>(doc: &'a DocumentMut, path: &str) -> Option<&'a Item> {
    path.split('.').try_fold(doc.as_item(), Item::get)
}

fn protected_count(doc: &DocumentMut) -> usize {
    SECRET_PATHS
        .iter()
        .filter_map(|path| config_item(doc, path))
        .map(|item| {
            if let Some(values) = item.as_array() {
                values
                    .iter()
                    .filter_map(toml_edit::Value::as_str)
                    .filter(|secret| secret.starts_with(DPAPI_PREFIX))
                    .count()
            } else {
                usize::from(
                    item.as_str()
                        .is_some_and(|secret| secret.starts_with(DPAPI_PREFIX)),
                )
            }
        })
        .sum()
}
