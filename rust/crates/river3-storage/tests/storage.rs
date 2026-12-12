use river3_core::alerts::QuietHours;
use river3_core::grid::{Charge, Grid, Rule};
use river3_core::monitor::{LiveSnapshot, Source};
use river3_ipc::{ChannelDelivery, NotifyAuditRecord};
use river3_storage::{
    active_deadline, clear_lease, lease_path_for, load_lease, load_monitor_state, protect,
    save_lease, save_monitor_state, unprotect, Config, HistoryStore, LeaseState, MonitorStateJson,
    RotatingFileWriter, SampleRow, ShutdownLease, SECRET_PATHS,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "river3_storage_test_{prefix}_{}_{}_{}",
            std::process::id(),
            nanos,
            seq
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_snapshot(
    device_id: &str,
    device_name: &str,
    ts_epoch: f64,
    grid: Grid,
    soc: Option<f64>,
    out_w: Option<f64>,
    in_w: Option<f64>,
) -> LiveSnapshot {
    LiveSnapshot {
        device_id: device_id.to_string(),
        device_name: device_name.to_string(),
        ts_epoch,
        sample_at_ms: Some((ts_epoch * 1000.0) as u64),
        source: Source::Ble,
        source_generation: 1,
        grid,
        observed_grid: grid,
        grid_text: grid.zh_text().to_string(),
        fresh: true,
        offline: false,
        outage_confirmed: grid == Grid::Offline,
        soc,
        in_w,
        ac_in_w: in_w,
        pv_w: Some(0.0),
        out_w,
        voltage: Some(if grid == Grid::Online { 225.0 } else { 0.0 }),
        temp_c: Some(28.0),
        batt_vol: Some(25.6),
        charge: Some(if grid == Grid::Offline {
            Charge::Discharging
        } else {
            Charge::Idle
        }),
        remain_min: Some(120.0),
        remain_text: "2h00m".to_string(),
        updated_local: "2026-12-09 12:00:00".to_string(),
        shutdown_deadline_epoch: None,
    }
}

#[test]
fn legacy_config_migrates_before_defaults_and_respects_explicit_new() {
    let dir = TempDir::new("migration");
    let path = dir.join("config.toml");
    fs::write(
        &path,
        r#"
[ecoflow]
device_name = "MY-RIVER"

[monitor]
battery_wh = 600

[quiet_hours]
time_range = "23:00-07:00"
min_soc = 20
"#,
    )
    .unwrap();

    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.config.ecoflow.device_name_match, "MY-RIVER");
    assert_eq!(loaded.config.monitor.capacity_wh, 600.0);
    assert_eq!(loaded.config.monitor.quiet_hours, "23:00-07:00");
    assert_eq!(loaded.config.monitor.quiet_hours_min_soc, 20.0);
    assert_eq!(loaded.config.monitor.db_file, "state/river3.db");
    assert_eq!(loaded.config.monitor.retention_days, 90);

    let policy = loaded.to_core_policy().unwrap();
    assert_eq!(policy.capacity_wh, 600.0);
    assert_eq!(policy.quiet_hours, QuietHours::parse("23:00-07:00"));
    assert_eq!(policy.quiet_hours_min_soc, 20.0);
    assert_eq!(policy.device_name, "MY-RIVER");
    assert_eq!(policy.rule, Rule::Auto);

    // Explicit new keys (even empty strings) must take precedence over legacy keys.
    let path2 = dir.join("config_explicit.toml");
    fs::write(
        &path2,
        r#"
[ecoflow]
device_name = "LEGACY"
device_name_match = ""

[monitor]
battery_wh = 600
capacity_wh = 245
quiet_hours = ""
quiet_hours_min_soc = 10

[quiet_hours]
time_range = "23:00-07:00"
min_soc = 20
"#,
    )
    .unwrap();

    let loaded2 = Config::load(&path2).unwrap();
    assert_eq!(loaded2.config.ecoflow.device_name_match, "");
    assert_eq!(loaded2.config.monitor.capacity_wh, 245.0);
    assert_eq!(loaded2.config.monitor.quiet_hours, "");
    assert_eq!(loaded2.config.monitor.quiet_hours_min_soc, 10.0);
}

#[test]
fn effective_channels_and_resolve_path() {
    let dir = TempDir::new("channels");
    let path = dir.join("config.toml");
    fs::write(
        &path,
        r#"
[push]
channels = ["Console", "wecom", "CONSOLE", " "]

[push.windows_toast]
enabled = true
"#,
    )
    .unwrap();

    let loaded = Config::load(&path).unwrap();
    assert_eq!(
        loaded.effective_channels(),
        vec!["console", "wecom", "windows_toast"]
    );
    assert_eq!(
        loaded.resolve_path("state/river3.db"),
        loaded.base_dir.join("state/river3.db")
    );
}

#[test]
fn save_atomic_preserves_comments_skips_bak_on_plaintext_and_caps_at_three() {
    let dir = TempDir::new("save_atomic");
    let cfg_path = dir.join("config.toml");

    // 1) File with comments AND plaintext secret -> must NOT write .bak!
    let with_plaintext = r#"# Top file comment
[ecoflow]
# source comment
source = "auto"
app_password = "plaintext-secret-value" # inline secret comment

[monitor]
poll_seconds = 10 # polling interval
"#;
    fs::write(&cfg_path, with_plaintext).unwrap();
    let mut loaded = Config::load(&cfg_path).unwrap();
    loaded.config.monitor.poll_seconds = 15;
    Config::save_atomic(&cfg_path, &loaded.config, false, true).unwrap();

    let saved_text = fs::read_to_string(&cfg_path).unwrap();
    assert!(saved_text.contains("# Top file comment"));
    assert!(saved_text.contains("# source comment"));
    assert!(saved_text.contains("# inline secret comment"));
    assert!(saved_text.contains("poll_seconds = 15 # polling interval"));

    let baks_after_plaintext: Vec<_> = fs::read_dir(&dir.path)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
        .collect();
    assert!(
        baks_after_plaintext.is_empty(),
        "must not create .bak when disk file has plaintext secrets"
    );

    // 2) File with NO plaintext secrets (encrypted or empty) -> creates .bak, capped at 3.
    let no_plaintext = r#"# Clean file comment
[ecoflow]
source = "ble" # bluetooth source
app_password = ""

[monitor]
poll_seconds = 10 # interval
"#;
    fs::write(&cfg_path, no_plaintext).unwrap();
    let mut cfg = Config::load(&cfg_path).unwrap().config;
    for i in 1..=5u64 {
        cfg.monitor.poll_seconds = 10 + i;
        Config::save_atomic(&cfg_path, &cfg, false, true).unwrap();
    }

    let baks: Vec<_> = fs::read_dir(&dir.path)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("config.toml.") && n.ends_with(".bak")
        })
        .collect();
    assert_eq!(baks.len(), 3, "backup rotation must keep at most 3 files");

    let final_text = fs::read_to_string(&cfg_path).unwrap();
    assert!(final_text.contains("# Clean file comment"));
    assert!(final_text.contains("poll_seconds = 15 # interval"));
}

#[test]
fn secrets_passthrough_and_corrupt_dpapi_ciphertext_preserved() {
    assert_eq!(SECRET_PATHS.len(), 16);
    assert_eq!(protect("").unwrap(), "");
    assert_eq!(protect("dpapi:already").unwrap(), "dpapi:already");
    assert_eq!(unprotect("plain-secret").unwrap(), "plain-secret");

    let dir = TempDir::new("corrupt_dpapi");
    let cfg_path = dir.join("config.toml");
    fs::write(
        &cfg_path,
        r#"
[ecoflow]
app_password = "dpapi:!!!corrupt-base64!!!"

[push.apprise]
urls = ["dpapi:YWJj", "https://ntfy.sh/topic"]
"#,
    )
    .unwrap();

    let loaded = Config::load(&cfg_path).unwrap();
    assert!(
        !loaded.secret_warnings.is_empty(),
        "corrupt dpapi blob must emit secret warning"
    );
    assert!(loaded.secret_failed("ecoflow.app_password"));
    assert!(loaded.secret_failed("push.apprise.urls"));
    assert!(loaded.secret_failed("push.apprise.urls[0]"));
    assert!(!loaded.secret_failed("web.token"));
    assert_eq!(
        loaded.config.ecoflow.app_password, "dpapi:!!!corrupt-base64!!!",
        "corrupt dpapi ciphertext must be preserved instead of wiped to empty"
    );
    assert_eq!(
        loaded.config.push.apprise.urls,
        vec!["dpapi:YWJj", "https://ntfy.sh/topic"]
    );
}

#[cfg(windows)]
#[test]
fn windows_dpapi_roundtrip_and_array_secrets() {
    use river3_storage::{encrypt_config_file, DPAPI_PREFIX};
    assert!(river3_storage::dpapi_available());
    let sample = "p@ssw0rd-测试-123";
    let enc = protect(sample).unwrap();
    assert!(enc.starts_with(DPAPI_PREFIX));
    assert_ne!(enc, sample);
    assert_eq!(unprotect(&enc).unwrap(), sample);

    let dir = TempDir::new("win_dpapi");
    let cfg_path = dir.join("config.toml");
    fs::write(
        &cfg_path,
        r#"# comment preserved
[ecoflow]
app_password = "my-app-password"

[push.apprise]
urls = ["ntfy://private", "", "mail://private"]
"#,
    )
    .unwrap();

    let modified = encrypt_config_file(&cfg_path, false).unwrap();
    assert_eq!(modified, 3);
    let raw_after_enc = fs::read_to_string(&cfg_path).unwrap();
    assert!(raw_after_enc.contains("# comment preserved"));
    assert!(raw_after_enc.contains("dpapi:"));

    let loaded = Config::load(&cfg_path).unwrap();
    assert!(loaded.secret_warnings.is_empty());
    assert_eq!(loaded.config.ecoflow.app_password, "my-app-password");
    assert_eq!(
        loaded.config.push.apprise.urls,
        vec!["ntfy://private", "", "mail://private"]
    );

    let decrypted_count = encrypt_config_file(&cfg_path, true).unwrap();
    assert_eq!(decrypted_count, 3);
    let raw_after_dec = fs::read_to_string(&cfg_path).unwrap();
    assert!(!raw_after_dec.contains("dpapi:"));
    assert!(raw_after_dec.contains("my-app-password"));
}

#[test]
fn sqlite_history_summary_est_wh_gap_and_uptime_slots() {
    let dir = TempDir::new("sqlite_hist");
    let db_path = dir.join("state/river3.db");
    let store = HistoryStore::open(&db_path).unwrap();

    // Verify est_wh gap cap at 3600s (mirrors V2 test_history_integrates_power_over_two_hours).
    for ts in (1..=7201).step_by(10) {
        let snap = make_snapshot(
            "DEV-1",
            "RIVER 3",
            ts as f64,
            Grid::Online,
            Some(95.0),
            Some(100.0),
            Some(100.0),
        );
        store.insert_sample(&snap).unwrap();
    }
    store
        .insert_sample(&make_snapshot(
            "DEV-1",
            "RIVER 3",
            86400.0,
            Grid::Offline,
            Some(90.0),
            Some(900.0),
            Some(0.0),
        ))
        .unwrap();
    // Insert a second device to verify device_id scoping.
    store
        .insert_sample(&make_snapshot(
            "DEV-2",
            "DELTA 3",
            100.0,
            Grid::Offline,
            Some(10.0),
            Some(500.0),
            Some(0.0),
        ))
        .unwrap();

    let resp = store
        .query_history(Some("DEV-1"), 0.0, 50, 86400.0)
        .unwrap();
    assert_eq!(resp.summary.rows, 722);
    assert_eq!(resp.summary.est_wh, Some(200.0));
    assert_eq!(resp.summary.outages, 1);
    assert_eq!(resp.summary.soc_min, Some(90.0));
    assert_eq!(resp.summary.soc_last, Some(90.0));
    assert_eq!(resp.summary.out_w_max, Some(900.0));
    assert_eq!(resp.points.len(), 50);
    assert_eq!(resp.points.first().unwrap().ts_epoch, 1.0);
    assert_eq!(resp.points.last().unwrap().ts_epoch, 86400.0);
    assert_eq!(resp.uptime_slots.len(), 48);
    assert_eq!(resp.uptime_slots.last().unwrap().state, Grid::Offline);
    assert!(resp.uptime_pct.unwrap() > 99.0);
}

#[test]
fn sqlite_uptime_slots_48_and_outage_minutes() {
    let store = HistoryStore::open_in_memory().unwrap();
    let now = 1_700_000_000.0;
    let start = now - 24.0 * 3600.0;

    // 10 samples across window: 8 online, 2 offline (forming 1 outage of 10 minutes).
    let samples = [
        (start + 100.0, Grid::Online, Some(100.0), Some(50.0)),
        (start + 1000.0, Grid::Offline, Some(98.0), Some(80.0)),
        (start + 1600.0, Grid::Offline, Some(92.0), Some(80.0)),
        (start + 1600.0 + 10.0, Grid::Online, Some(92.0), Some(50.0)),
    ];
    for (ts, grid, soc, out_w) in samples {
        store
            .insert_sample_row(&SampleRow {
                ts_ms: (ts * 1000.0) as i64,
                device_id: "R3".into(),
                device_name: "R3".into(),
                source: "ble".into(),
                grid,
                soc,
                out_w,
                in_w: Some(0.0),
                ac_in_w: None,
                pv_w: None,
                voltage: None,
                remain_min: None,
                temp_c: None,
            })
            .unwrap();
    }

    let resp = store.query_history(Some("R3"), 24.0, 240, now).unwrap();
    assert_eq!(resp.summary.rows, 4);
    assert_eq!(resp.summary.outages, 1);
    assert_eq!(resp.summary.outage_minutes, 10.2);
    assert_eq!(resp.uptime_slots.len(), 48);
    assert_eq!(resp.uptime_pct, Some(50.0));
    // Slot 0 has Online (start + 100s < slot_dur=1800s? wait: +1000s and +1600s are also in slot 0!)
    // Since Offline is present in slot 0, slot 0 must report Grid::Offline.
    assert_eq!(resp.uptime_slots[0].state, Grid::Offline);
    assert_eq!(resp.uptime_slots[0].sample_count, 4);
    assert_eq!(resp.uptime_slots[1].state, Grid::Unknown);
    assert_eq!(resp.uptime_slots[1].sample_count, 0);

    let digest = store.digest_text(Some("R3"), 24.0, now).unwrap();
    assert!(digest.contains("市电中断：1 次"));
}

#[test]
fn sqlite_v2_csv_import_idempotent_and_export_roundtrip() {
    let dir = TempDir::new("csv_io");
    let csv_in = dir.join("history.csv");
    fs::write(
        &csv_in,
        "\u{feff}ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp\r\n\
         1700000000,2023-11-14 22:13:20,\"睿3, 备用\",ble,正常,95.5,50,60,180,28\r\n\
         1700000060,2023-11-14 22:14:20,\"睿3, 备用\",ble,中断,90.0,80,0,120,30\r\n\
         1700000120,2023-11-14 22:15:20,\"睿3, 备用\",ble,,89.5,80,0,115,30\r\n",
    )
    .unwrap();

    let store = HistoryStore::open_in_memory().unwrap();
    let inserted1 = store.import_v2_csv(&csv_in).unwrap();
    assert_eq!(inserted1, 3);
    assert!(store.get_meta("v2_csv_imported").unwrap().is_some());

    // Idempotent second import inserts 0 rows.
    let inserted2 = store.import_v2_csv(&csv_in).unwrap();
    assert_eq!(inserted2, 0);

    let hist = store.query_history(None, 0.0, 100, 1700001000.0).unwrap();
    assert_eq!(hist.summary.rows, 3);
    assert_eq!(hist.summary.outages, 1);
    assert_eq!(hist.points[0].grid, Grid::Online);
    assert_eq!(hist.points[1].grid, Grid::Offline);
    assert_eq!(hist.points[2].grid, Grid::Unknown);

    let csv_out = dir.join("exported.csv");
    let exported = store.export_csv(&csv_out, None, None).unwrap();
    assert_eq!(exported, 3);

    let store2 = HistoryStore::open_in_memory().unwrap();
    let reimported = store2.import_v2_csv(&csv_out).unwrap();
    assert_eq!(reimported, 3);
}

#[test]
fn sqlite_upgrade_only_accepts_unambiguous_v2_padding() {
    let dir = TempDir::new("csv_padding");
    let path = dir.join("history.csv");
    let header = "ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp\r\n";
    let row = "1700000000,2023-11-14 22:13:20,R3,ble,1,90,80,0,120,30\r\n";
    let padded = format!(
        "{header}{}{row}{}{}",
        "\0".repeat(96),
        "\0".repeat(95),
        row.replace("1700000000", "1700000060")
    );
    fs::write(&path, &padded).unwrap();
    let store = HistoryStore::open_in_memory().unwrap();
    for n in [2, 0] {
        let report = store.import_v2_csv_for_upgrade(&path).unwrap();
        assert_eq!(report.inserted, n);
        assert_eq!(report.padded_timestamps, 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), padded);
    }
    let fresh = HistoryStore::open_in_memory().unwrap();
    for malformed in [
        row.replace("1700000000", "\x00000000000"),
        row.replace("1700000000", "1700\x00000000"),
        row.replace("R3", "R\x003"),
        format!("\0{}", row.replace(",30\r\n", "\r\n")),
    ] {
        fs::write(&path, format!("{header}{row}{malformed}")).unwrap();
        assert!(fresh.import_v2_csv_for_upgrade(&path).is_err());
        assert!(fresh.get_meta("v2_csv_imported").unwrap().is_none());
        assert_eq!(
            fresh
                .query_history(None, 0.0, 100, 1700001000.0)
                .unwrap()
                .summary
                .rows,
            0
        );
    }
}

#[test]
fn sqlite_events_notify_audit_and_retention_pruning() {
    let store = HistoryStore::open_in_memory().unwrap();
    let old_ms = 1_000_000_000_000i64;
    let now_ms = old_ms + 100 * 86_400_000i64;

    store
        .insert_sample_row(&SampleRow {
            ts_ms: old_ms,
            device_id: "R3".into(),
            device_name: "R3".into(),
            source: "ble".into(),
            grid: Grid::Online,
            soc: Some(90.0),
            out_w: None,
            in_w: None,
            ac_in_w: None,
            pv_w: None,
            voltage: None,
            remain_min: None,
            temp_c: None,
        })
        .unwrap();
    store
        .insert_sample_row(&SampleRow {
            ts_ms: now_ms,
            device_id: "R3".into(),
            device_name: "R3".into(),
            source: "ble".into(),
            grid: Grid::Online,
            soc: Some(91.0),
            out_w: None,
            in_w: None,
            ac_in_w: None,
            pv_w: None,
            voltage: None,
            remain_min: None,
            temp_c: None,
        })
        .unwrap();

    let ev1 = store
        .insert_event("R3", "outage", "error", "停电", "市电中断", old_ms)
        .unwrap();
    assert!(ev1.id > 0);
    store
        .insert_event("R3", "recovery", "success", "恢复", "市电恢复", now_ms)
        .unwrap();
    store
        .insert_event("OTHER", "outage", "error", "停电", "其它", now_ms)
        .unwrap();

    let r3_events = store.query_events(Some("R3"), 10).unwrap();
    assert_eq!(r3_events.len(), 2);
    assert_eq!(r3_events[0].kind, "recovery");

    store
        .insert_notify_audit(&NotifyAuditRecord {
            id: 0,
            ts_epoch: old_ms as f64 / 1000.0,
            time_local: String::new(),
            event_type: "outage".into(),
            title: "old".into(),
            body: "body".into(),
            level: "error".into(),
            success: false,
            results: vec![ChannelDelivery {
                channel: "wecom".into(),
                status: "err".into(),
                detail: "timeout".into(),
            }],
        })
        .unwrap();
    let audit_id = store
        .insert_notify_audit(&NotifyAuditRecord {
            id: 0,
            ts_epoch: now_ms as f64 / 1000.0,
            time_local: String::new(),
            event_type: "recovery".into(),
            title: "new".into(),
            body: "ok".into(),
            level: "success".into(),
            success: true,
            results: vec![ChannelDelivery {
                channel: "wecom".into(),
                status: "ok".into(),
                detail: "200".into(),
            }],
        })
        .unwrap();
    assert!(audit_id > 0);

    let audits = store.query_notify_audit(10).unwrap();
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].event_type, "recovery");
    assert!(audits[0].success);

    let deleted = store.prune_older_than(90, now_ms).unwrap();
    assert_eq!(deleted, 3); // 1 old sample + 1 old event + 1 old notify_audit
    assert_eq!(store.query_events(None, 10).unwrap().len(), 2);
    assert_eq!(store.query_notify_audit(10).unwrap().len(), 1);
}

#[test]
fn sqlite_samples_ts_index_query_plans_and_batched_pruning() {
    let dir = TempDir::new("sqlite_index_batch");
    let db_path = dir.join("state/river3.db");
    let store = HistoryStore::open(&db_path).unwrap();

    let now_ms = 1_765_000_000_000i64;
    let old_base = now_ms - 100 * 86_400_000;
    let mut rows = Vec::with_capacity(260);
    for i in 0..250i64 {
        rows.push(SampleRow {
            ts_ms: old_base + i * 1_000,
            device_id: if i % 2 == 0 { "DEV-A" } else { "DEV-B" }.into(),
            device_name: "R3".into(),
            source: "ble".into(),
            grid: Grid::Online,
            soc: Some(90.0),
            out_w: Some(120.0),
            in_w: Some(120.0),
            ac_in_w: Some(120.0),
            pv_w: Some(0.0),
            voltage: Some(220.0),
            remain_min: Some(100.0),
            temp_c: Some(30.0),
        });
    }
    for i in 0..10i64 {
        rows.push(SampleRow {
            ts_ms: now_ms - (10 - i) * 1_000,
            device_id: if i % 2 == 0 { "DEV-A" } else { "DEV-B" }.into(),
            device_name: "R3".into(),
            source: "ble".into(),
            grid: Grid::Online,
            soc: Some(95.0),
            out_w: Some(110.0),
            in_w: Some(110.0),
            ac_in_w: Some(110.0),
            pv_w: Some(0.0),
            voltage: Some(220.0),
            remain_min: Some(110.0),
            temp_c: Some(31.0),
        });
    }
    assert_eq!(store.insert_sample_rows(&rows).unwrap(), 260);

    // Cross-device time-range query MUST use idx_samples_ts without table scan or temp B-tree sort
    let cross_dev_plan = store
        .explain_query_plan(
            "SELECT ts_ms, grid, soc, out_w, in_w FROM samples WHERE ts_ms >= 1000 ORDER BY ts_ms ASC, id ASC",
        )
        .unwrap()
        .join(" | ");
    assert!(
        cross_dev_plan.contains("idx_samples_ts"),
        "expected idx_samples_ts in plan, got: {cross_dev_plan}"
    );
    assert!(
        !cross_dev_plan.contains("SCAN samples"),
        "unexpected full table scan: {cross_dev_plan}"
    );
    assert!(
        !cross_dev_plan.contains("USE TEMP B-TREE"),
        "unexpected temp B-tree sort: {cross_dev_plan}"
    );

    // Batched prune DELETE query MUST use idx_samples_ts
    let prune_plan = store
        .explain_query_plan(
            "DELETE FROM samples WHERE id IN (SELECT id FROM samples WHERE ts_ms < 1000 ORDER BY ts_ms ASC LIMIT 100)",
        )
        .unwrap()
        .join(" | ");
    assert!(
        prune_plan.contains("idx_samples_ts"),
        "expected idx_samples_ts in prune plan, got: {prune_plan}"
    );

    // Notify audit DESC query MUST use idx_notify_audit_ts without temp B-tree sort
    let audit_plan = store
        .explain_query_plan(
            "SELECT id, ts_ms, event_type, title, body, level, success, results_json FROM notify_audit ORDER BY ts_ms DESC, id DESC LIMIT 10",
        )
        .unwrap()
        .join(" | ");
    assert!(
        audit_plan.contains("idx_notify_audit_ts"),
        "expected idx_notify_audit_ts in plan, got: {audit_plan}"
    );
    assert!(
        !audit_plan.contains("USE TEMP B-TREE"),
        "unexpected temp B-tree sort in notify_audit plan: {audit_plan}"
    );

    // Prune 250 expired rows in batches of 100 -> 100, 100, 50, 0
    assert_eq!(store.prune_older_than_batch(90, now_ms, 100).unwrap(), 100);
    assert_eq!(store.prune_older_than_batch(90, now_ms, 100).unwrap(), 100);
    assert_eq!(store.prune_older_than_batch(90, now_ms, 100).unwrap(), 50);
    assert_eq!(store.prune_older_than_batch(90, now_ms, 100).unwrap(), 0);

    let remaining = store
        .query_history(None, 0.0, 0, now_ms as f64 / 1000.0)
        .unwrap();
    assert_eq!(remaining.summary.rows, 10);
}

#[test]
fn shutdown_lease_and_monitor_state_roundtrip() {
    let dir = TempDir::new("lease");
    let state_file = dir.join("state/monitor_state.json");
    assert_eq!(
        lease_path_for(Path::new("state/monitor_state.json")),
        Path::new("state/monitor_state.json.shutdown.lease.json")
    );

    let now = 1_700_000_000.0;
    let lease = ShutdownLease {
        deadline_epoch: now + 55.0,
        command: r#"shutdown /s /t 60 /c "low""#.into(),
        cancel_command: "shutdown /a".into(),
        grace: 60,
        cancel_shell: false,
        state: LeaseState::Active,
    };

    save_lease(&state_file, &lease).unwrap();
    let loaded = load_lease(&state_file).unwrap().unwrap();
    assert_eq!(loaded, lease);
    assert_eq!(active_deadline(&loaded, 60, now), Some(now + 55.0));
    assert_eq!(active_deadline(&loaded, 60, now + 60.0), None);

    let too_far = ShutdownLease {
        deadline_epoch: now + 5000.0,
        ..lease.clone()
    };
    assert_eq!(active_deadline(&too_far, 60, now), None);

    clear_lease(&state_file).unwrap();
    assert_eq!(load_lease(&state_file).unwrap(), None);

    let st = MonitorStateJson {
        grid_on: Some(true),
        offline: Some(false),
        updated_at: Some("2026-12-09 12:00:00".into()),
        updated_ts: Some(now),
        grid_observed_at: Some(now),
        device: Some("RIVER 3".into()),
        sn: Some("R3SN001".into()),
        source: Some("ble".into()),
    };
    save_monitor_state(&state_file, &st).unwrap();
    assert_eq!(load_monitor_state(&state_file).unwrap(), Some(st));
}

#[test]
fn rotating_file_writer_rolls_over_at_max_bytes() {
    let dir = TempDir::new("log_rotate");
    let log_path = dir.join("logs/monitor.log");
    let mut writer = RotatingFileWriter::open(&log_path, 32).unwrap();

    writer.write_all(b"01234567890123456789").unwrap();
    writer.write_all(b"abcdefghijklmnopqrst").unwrap();
    writer.flush().unwrap();

    let backup = RotatingFileWriter::backup_path(&log_path);
    assert!(backup.exists(), "expected .1 rotated log file");
    assert_eq!(fs::read(&backup).unwrap(), b"01234567890123456789");
    assert_eq!(fs::read(&log_path).unwrap(), b"abcdefghijklmnopqrst");

    // Simulate interrupted rotation where active file vanished right before rotation.
    fs::remove_file(&log_path).unwrap();
    writer.write_all(b"12345678901234567890").unwrap();
    writer.flush().unwrap();
    assert_eq!(fs::read(&log_path).unwrap(), b"12345678901234567890");
}

#[test]
fn inline_toml_table_edits_and_reader_connection() {
    let dir = TempDir::new("inline_table");
    let cfg_path = dir.join("config.toml");
    fs::write(
        &cfg_path,
        r#"# header comment
web = { enabled = true, port = 8765, token = "inline-secret" }
monitor = { poll_seconds = 10 }
"#,
    )
    .unwrap();

    let mut loaded = Config::load(&cfg_path).unwrap();
    assert_eq!(loaded.config.web.token, "inline-secret");
    assert_eq!(loaded.to_core_policy().unwrap().shutdown_max_age_ms, 30_000);

    loaded.config.web.port = 9001;
    loaded.config.web.token = "updated-secret".to_string();
    loaded.config.monitor.poll_seconds = 20;
    Config::save_atomic(&cfg_path, &loaded.config, false, false).unwrap();

    let reloaded = Config::load(&cfg_path).unwrap();
    assert_eq!(reloaded.config.web.port, 9001);
    assert_eq!(reloaded.config.web.token, "updated-secret");
    assert_eq!(reloaded.config.monitor.poll_seconds, 20);
    let raw = fs::read_to_string(&cfg_path).unwrap();
    assert!(raw.contains("# header comment"));

    #[cfg(windows)]
    {
        let enc_count = river3_storage::encrypt_config_file(&cfg_path, false).unwrap();
        assert_eq!(enc_count, 1);
        let after_enc = Config::load(&cfg_path).unwrap();
        assert!(after_enc.secret_warnings.is_empty());
        assert_eq!(after_enc.config.web.token, "updated-secret");
    }

    // Verify open_reader reads WAL data written by HistoryStore::open.
    let db_path = dir.join("state/river3.db");
    let writer = HistoryStore::open(&db_path).unwrap();
    writer
        .insert_sample(&make_snapshot(
            "DEV-R",
            "RIVER 3",
            1_700_000_000.0,
            Grid::Online,
            Some(88.0),
            Some(25.0),
            Some(40.0),
        ))
        .unwrap();

    let reader = HistoryStore::open_reader(&db_path).unwrap();
    let hist = reader
        .query_history(Some("DEV-R"), 0.0, 10, 1_700_000_100.0)
        .unwrap();
    assert_eq!(hist.summary.rows, 1);
    assert_eq!(hist.points.len(), 1);
    assert_eq!(hist.points[0].soc, Some(88.0));
}

#[test]
fn appearance_is_persisted_without_rewriting_non_ui_fields() {
    let root = std::env::temp_dir().join(format!("river3-gui-prefs-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("config.toml");
    let previous = "[monitor]\npoll_seconds = 17 # custom rate\n\n[ui]\ntheme = \"dark\"\nfuture_flag = true # unknown UI field\n";
    std::fs::write(&path, previous).unwrap();
    let ui = river3_storage::UiConfig {
        theme: "light".into(),
        mini_bar: true,
        close_to_tray: false,
        ..Default::default()
    };
    river3_storage::Config::save_ui_atomic(&path, &ui).unwrap();
    let loaded = river3_storage::Config::load(&path).unwrap();
    assert_eq!(loaded.config.ui, ui);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("poll_seconds = 17 # custom rate"));
    assert!(raw.contains("future_flag = true # unknown UI field"));
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
