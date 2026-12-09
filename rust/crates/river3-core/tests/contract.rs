use river3_core::{alerts::*, grid::*, monitor::*, replay, runtime::*};

fn d<T>(value: T, at_ms: u64) -> Option<Datum<T>> {
    Some(Datum { value, at_ms })
}
fn ch(source: Source, generation: u64) -> Channel {
    Channel { source, generation }
}
fn m(on: bool, grid_at: u64, soc: f64, soc_at: u64) -> Metrics {
    Metrics {
        ac_line: d(on, grid_at),
        soc: d(soc, soc_at),
        ..Metrics::default()
    }
}
fn engine() -> MonitorEngine {
    MonitorEngine::new(Policy {
        auto_shutdown: true,
        ..Policy::default()
    })
    .unwrap()
}
fn v(m: Metrics) -> Verdict {
    evaluate(&m.current(10, 30), Rule::Auto, 100.0, 5.0)
}

#[test]
fn voltage_conflict_and_solar_are_not_false_mains_evidence() {
    assert_eq!(
        v(Metrics {
            voltage: d(0.0, 1),
            ac_power: d(30.0, 1),
            ..Metrics::default()
        })
        .grid,
        Grid::Unknown
    );
    let solar = Metrics {
        total_power: d(100.0, 1),
        solar: d(100.0, 1),
        charge: d(Charge::Discharging, 1),
        ..Metrics::default()
    };
    assert_eq!(v(solar).grid, Grid::Offline);
    assert!(v(solar).fields.contains(&Field::Solar));
    assert_eq!(
        v(Metrics {
            voltage: d(230.0, 1),
            plug_zero: d(true, 1),
            ..Metrics::default()
        })
        .grid,
        Grid::Unknown
    );
}
#[test]
fn zero_input_idle_is_unknown_unless_near_full() {
    let m = Metrics {
        ac_power: d(0.0, 1),
        charge: d(Charge::Idle, 1),
        soc: d(50.0, 1),
        ..Metrics::default()
    };
    assert_eq!(v(m).grid, Grid::Unknown);
    assert_eq!(
        v(Metrics {
            soc: d(99.0, 1),
            ..m
        })
        .grid,
        Grid::Online
    );
    assert_eq!(evaluate(&m, Rule::Power, 100.0, 5.0).grid, Grid::Online);
}
#[test]
fn above_ceiling_and_explicit_rules() {
    let m = Metrics {
        ac_power: d(0.0, 1),
        charge: d(Charge::Discharging, 1),
        soc: d(95.0, 1),
        ceiling: d(80.0, 1),
        ..Metrics::default()
    };
    assert_eq!(v(m).grid, Grid::Unknown);
    assert_eq!(evaluate(&m, Rule::Power, 100.0, 5.0).grid, Grid::Online);
    assert_eq!(evaluate(&m, Rule::Voltage, 100.0, 5.0).grid, Grid::Unknown);
    assert_eq!(evaluate(&m, Rule::Charge, 100.0, 5.0).grid, Grid::Offline);
}
#[test]
fn freshest_independent_proof_selected() {
    let m = Metrics {
        voltage: d(0.0, 1),
        plug_zero: d(true, 2),
        ..Metrics::default()
    };
    assert_eq!(v(m).fields, vec![Field::PlugZero]);
}
#[test]
fn cold_start_outage_and_soc_require_independent_fresh_samples() {
    let mut e = engine();
    let c = ch(Source::Ble, 1);
    let a = e.tick(c, m(false, 1, 5.0, 1), 1, false, None).unwrap();
    assert_eq!(a.confirmed, Grid::Unknown);
    assert_eq!(a.shutdown_intent, None);
    let b = e.tick(c, m(false, 2, 5.0, 1), 2, false, None).unwrap();
    assert_eq!(b.event, Some(Event::Outage));
    assert!(b.outage_confirmed);
    assert_eq!(b.shutdown_intent, None);
    let duplicate = e.tick(c, m(false, 2, 5.0, 1), 3, false, None).unwrap();
    assert!(!duplicate.grid_fresh && !duplicate.soc_fresh);
    let low = e.tick(c, m(false, 2, 5.0, 4), 4, false, None).unwrap();
    assert!(low.soc_fresh && !low.grid_fresh);
    assert_eq!(low.shutdown_intent, Some(ShutdownIntent::Start));
    e.set_shutdown_latched(true);
    assert_eq!(
        e.tick(c, m(false, 5, 4.0, 5), 5, false, None)
            .unwrap()
            .shutdown_intent,
        None
    );
}
#[test]
fn unknown_and_expired_data_break_confirmation() {
    let mut e = engine();
    let c = ch(Source::Ble, 1);
    e.tick(c, m(true, 1, 90.0, 1), 1, false, None).unwrap();
    e.tick(c, m(false, 2, 5.0, 2), 2, false, None).unwrap();
    assert_eq!(
        e.tick(c, m(false, 2, 5.0, 2), 40_000, false, None)
            .unwrap()
            .observed
            .grid,
        Grid::Unknown
    );
    let s = e
        .tick(c, m(false, 40_001, 5.0, 40_001), 40_001, false, None)
        .unwrap();
    assert_eq!(s.confirmed, Grid::Online);
    assert_eq!(s.shutdown_intent, None);
}
#[test]
fn source_reconnect_does_not_inherit_pending_evidence() {
    let mut e = engine();
    e.tick(ch(Source::App, 1), m(false, 1, 5.0, 1), 1, false, None)
        .unwrap();
    let s = e
        .tick(ch(Source::App, 2), m(false, 2, 5.0, 2), 2, false, None)
        .unwrap();
    assert_eq!(s.confirmed, Grid::Unknown);
    assert_eq!(s.shutdown_intent, None);
    assert!(e
        .tick(ch(Source::App, 1), Metrics::default(), 3, false, None)
        .is_err());
}
#[test]
fn public_and_heartbeat_only_cannot_schedule() {
    for source in [Source::Public, Source::Heartbeat] {
        let mut e = engine();
        let c = ch(source, 1);
        e.tick(c, m(false, 1, 5.0, 1), 1, false, None).unwrap();
        let s = e.tick(c, m(false, 2, 5.0, 2), 2, false, None).unwrap();
        assert!(s.outage_confirmed);
        assert_eq!(s.shutdown_intent, None);
    }
}
#[test]
fn heartbeat_veto_and_recovery_cancel_simulation() {
    let mut e = engine();
    let c = ch(Source::Ble, 1);
    e.tick(c, m(false, 1, 5.0, 1), 1, false, None).unwrap();
    let s = e.tick(c, m(false, 2, 5.0, 2), 2, false, None).unwrap();
    assert_eq!(s.shutdown_intent, Some(ShutdownIntent::Start));
    e.set_shutdown_latched(!e.is_shutdown_latched());
    let s = e.tick(c, m(false, 3, 5.0, 3), 3, true, None).unwrap();
    assert_eq!(s.shutdown_intent, Some(ShutdownIntent::Cancel));
    assert!(!s.outage_confirmed);
    e.set_shutdown_latched(!e.is_shutdown_latched());
    assert_eq!(
        e.tick(c, m(false, 4, 5.0, 4), 4, true, None)
            .unwrap()
            .shutdown_intent,
        None
    );
}
#[test]
fn future_fields_and_nan_do_not_produce_evidence() {
    let mut e = engine();
    let c = ch(Source::Ble, 1);
    let s = e
        .tick(c, m(false, 100, f64::NAN, 1), 1, false, None)
        .unwrap();
    assert_eq!(s.observed.grid, Grid::Unknown);
    assert!(s.metrics.soc.is_none());
    assert!(e.tick(c, Metrics::default(), 0, false, None).is_err());
}
#[test]
fn replay_protocol_uses_fixed_schema_and_rejects_bad_rows() {
    let row = "1000,ble,1,0,1@1000,,,,,,95@1000,,,";
    let (now, channel, hb, raw) = replay::parse(row).unwrap();
    let s = engine().tick(channel, raw, now, hb, None).unwrap();
    assert_eq!(replay::status(&s, now), "{\"type\":\"river3_status\",\"version\":1,\"ts\":1,\"source\":\"ble\",\"grid\":\"online\",\"fresh\":true,\"soc\":95,\"out_w\":null,\"in_w\":null}");
    assert!(replay::parse("bad").is_err());
}

fn with_policy(policy: Policy) -> MonitorEngine {
    MonitorEngine::new(policy).unwrap()
}

fn sample(engine: &mut MonitorEngine, online: bool, soc: f64, at: u64) -> TickOutput {
    engine
        .tick(ch(Source::Ble, 1), m(online, at, soc, at), at, false, None)
        .unwrap()
}

fn count(tick: &TickOutput, kind: NoticeKind) -> usize {
    tick.notices
        .iter()
        .filter(|notice| notice.kind == kind)
        .count()
}

#[test]
fn exact_rule_boundaries_and_tied_proofs() {
    for (name, rule) in [
        ("AUTO", Rule::Auto),
        ("ac_vol", Rule::Voltage),
        ("VOLTAGE", Rule::Voltage),
        ("ac_power", Rule::Power),
        ("POWER", Rule::Power),
        ("chg_state", Rule::Charge),
        ("CHARGE", Rule::Charge),
    ] {
        assert_eq!(Rule::parse(name), Some(rule));
    }
    assert_eq!(Rule::parse("other"), None);
    let mut metrics = Metrics {
        voltage: d(100.0, 1),
        total_power: d(20.0, 1),
        solar: d(15.0, 2),
        charge: d(Charge::Discharging, 3),
        soc: d(81.0, 4),
        ceiling: d(80.0, 4),
        plug_zero: d(true, 3),
        ..Metrics::default()
    };
    assert_eq!(
        evaluate(&metrics, Rule::Voltage, 100.0, 5.0).grid,
        Grid::Online
    );
    assert_eq!(
        evaluate(&metrics, Rule::Power, 100.0, 5.0).grid,
        Grid::Online
    );
    assert_eq!(
        evaluate(&metrics, Rule::Charge, 100.0, 5.0).grid,
        Grid::Offline
    );
    let verdict = v(metrics);
    assert_eq!(
        verdict.fields,
        [Field::TotalPower, Field::Solar, Field::Charge]
    );
    assert_eq!(
        (verdict.oldest(&metrics), verdict.newest(&metrics)),
        (Some(1), Some(3))
    );
    metrics.soc = d(81.01, 4);
    assert_eq!(v(metrics).grid, Grid::Unknown);
    metrics.plug_zero = d(false, 3);
    assert_eq!(v(metrics).grid, Grid::Online);
    metrics.ac_line = d(false, 5);
    for rule in [Rule::Auto, Rule::Voltage, Rule::Power, Rule::Charge] {
        assert_eq!(evaluate(&metrics, rule, 100.0, 5.0).fields, [Field::AcLine]);
    }
}

#[test]
fn telemetry_bounds_and_wire_values() {
    let metrics = Metrics {
        ac_power: d(0.0, 4),
        total_power: d(100.0, 5),
        voltage: d(230.0, 1),
        ceiling: d(100.0, 3),
        floor: d(101.0, 4),
        output: d(-50.0, 5),
        remain_min: d(0.0, 4),
        temp_c: d(-40.0, 5),
        batt_vol: d(f64::INFINITY, 5),
        ac_line: d(true, 6),
        ..Metrics::default()
    };
    let live = metrics.current(5, 2);
    assert_eq!(live.input_power(), Some(0.0));
    assert_eq!(live.output, d(50.0, 5));
    assert_eq!(live.stamp(Field::RemainMin), Some(4));
    assert_eq!(live.stamp(Field::TempC), live.latest());
    assert_eq!(live.stamp(Field::Ceiling), Some(3));
    assert!(live.voltage.is_none() && live.floor.is_none() && live.batt_vol.is_none());
    assert!(live.ac_line.is_none());
    assert_eq!(Grid::Offline.as_bool(), Some(false));
    assert_eq!(Grid::Unknown.as_bool(), None);
    assert_eq!(Grid::Offline.zh_text(), "市电中断");
    assert_eq!(serde_json::to_string(&Grid::Online).unwrap(), "\"online\"");
    assert_eq!(
        serde_json::to_string(&NoticeKind::LowBattery).unwrap(),
        "\"low_battery\""
    );
    assert_eq!(
        serde_json::to_string(&Field::RemainMin).unwrap(),
        "\"RemainMin\""
    );
    let restored: Metrics = serde_json::from_str(&serde_json::to_string(&live).unwrap()).unwrap();
    assert_eq!(restored, live);
}

#[test]
fn intervening_online_breaks_both_streaks_and_high_soc_breaks_low_streak_only() {
    let c = ch(Source::Ble, 1);

    // 1. Intervening online frame breaks BOTH outage confirmation and low-SOC shutdown streak.
    let mut engine_online = engine();
    assert_eq!(sample(&mut engine_online, true, 80.0, 1).event, None);
    assert_eq!(sample(&mut engine_online, false, 5.0, 2).event, None);
    engine_online
        .observe_intervening(c, m(true, 3, 5.0, 3), 3, false)
        .unwrap();
    let old = engine_online
        .tick(c, m(false, 3, 5.0, 3), 4, false, None)
        .unwrap();
    assert!(!old.fresh);
    let after = sample(&mut engine_online, false, 5.0, 5);
    assert_eq!(after.event, None);
    assert_eq!(after.shutdown_intent, None);
    let confirmed = sample(&mut engine_online, false, 5.0, 6);
    assert_eq!(confirmed.event, Some(Event::Outage));
    assert_eq!(confirmed.shutdown_intent, Some(ShutdownIntent::Start));

    // 2. Intervening high-SOC frame while still OFFLINE breaks low-SOC shutdown streak,
    //    but preserves outage confirmation (critical for real outages at e.g. 92% > 10%).
    let mut engine_high_soc = engine();
    assert_eq!(sample(&mut engine_high_soc, true, 95.0, 1).event, None);
    assert_eq!(sample(&mut engine_high_soc, false, 5.0, 2).event, None);
    engine_high_soc
        .observe_intervening(c, m(false, 3, 11.0, 3), 3, false)
        .unwrap();
    let old = engine_high_soc
        .tick(c, m(false, 3, 5.0, 3), 4, false, None)
        .unwrap();
    assert!(!old.fresh);
    // Outage confirms on second offline sample (t=5), while shutdown waits for 2nd low-SOC (t=6).
    let after = sample(&mut engine_high_soc, false, 5.0, 5);
    assert_eq!(after.event, Some(Event::Outage));
    assert_eq!(after.shutdown_intent, None);
    let shutdown_confirmed = sample(&mut engine_high_soc, false, 5.0, 6);
    assert_eq!(
        shutdown_confirmed.shutdown_intent,
        Some(ShutdownIntent::Start)
    );

    // 3. Normal outage at high SOC (92% > 10% threshold) with intervening 92% offline frames
    //    must confirm outage cleanly on the 2nd poll tick.
    let mut engine_normal_outage = engine();
    assert_eq!(
        sample(&mut engine_normal_outage, false, 92.0, 1).event,
        None
    );
    engine_normal_outage
        .observe_intervening(c, m(false, 2, 92.0, 2), 3, false)
        .unwrap();
    let out = sample(&mut engine_normal_outage, false, 92.0, 4);
    assert_eq!(out.event, Some(Event::Outage));
    assert_eq!(engine_normal_outage.current_confirmed_grid(), Grid::Offline);
    assert_eq!(out.shutdown_intent, None);
}

#[test]
fn watermarks_survive_source_switches_and_generation_changes() {
    let mut engine = engine();
    let app = ch(Source::App, 2);
    let ble = ch(Source::Ble, 1);
    engine
        .tick(app, m(false, 2, 5.0, 2), 2, false, None)
        .unwrap();
    engine
        .tick(ble, m(false, 3, 5.0, 3), 3, false, None)
        .unwrap();
    assert!(matches!(
        engine.tick(ch(Source::App, 1), Metrics::default(), 4, false, None),
        Err(MonitorError::OutOfOrderGeneration)
    ));
    let cached = engine
        .tick(app, m(false, 2, 5.0, 2), 4, false, None)
        .unwrap();
    assert!(!cached.grid_fresh && !cached.soc_fresh);
    let reconnected = engine
        .tick(ch(Source::App, 3), m(false, 2, 5.0, 2), 5, false, None)
        .unwrap();
    assert!(!reconnected.fresh);
    let first = engine
        .tick(ch(Source::App, 3), m(false, 6, 5.0, 6), 6, false, None)
        .unwrap();
    assert_eq!(first.event, None);
}

#[test]
fn runtime_formula_and_firmware_units() {
    let metrics = Metrics {
        soc: d(55.0, 1),
        output: d(100.0, 1),
        ..Metrics::default()
    };
    assert_eq!(estimate_remain_minutes(&metrics, 200.0), Some(60.0));
    let floored = Metrics {
        floor: d(30.0, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&floored, 200.0), Some(30.0));
    let empty = Metrics {
        soc: d(25.0, 1),
        ..floored
    };
    assert_eq!(estimate_remain_minutes(&empty, 200.0), Some(0.0));
    let charging = Metrics {
        charge: d(Charge::Charging, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&charging, 200.0), None);
    let excess = Metrics {
        ac_power: d(101.0, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&excess, 200.0), None);
    let bypass_jitter = Metrics {
        ac_power: d(100.4, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&bypass_jitter, 200.0), Some(60.0));
    let input_only = Metrics {
        output: None,
        ac_power: d(5.0, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&input_only, 200.0), Some(1200.0));
    let too_small = Metrics {
        ac_power: d(4.9, 1),
        ..input_only
    };
    assert_eq!(estimate_remain_minutes(&too_small, 200.0), None);
    assert_eq!(estimate_remain_minutes(&metrics, 0.0), None);
    let invalid_soc = Metrics {
        soc: d(f64::NAN, 1),
        ..metrics
    };
    assert_eq!(estimate_remain_minutes(&invalid_soc, 200.0), None);

    for (raw, local, expected) in [
        (600.0, false, Some(600.0)),
        (601.0, false, Some(601.0 / 60.0)),
        (2400.0, false, Some(40.0)),
        (2401.0, false, Some(2401.0)),
        (1200.0, true, Some(1200.0)),
        (1440.0, true, None),
        (0.0, true, None),
        (0.0, false, Some(0.0)),
        (-1.0, false, None),
        (f64::NAN, false, None),
    ] {
        assert_eq!(normalize_device_remain_min(raw, local), expected);
    }
    assert_eq!(fmt_minutes(None), "未知");
    assert_eq!(fmt_minutes(Some(2.5)), "2m");
    assert_eq!(fmt_minutes(Some(61.0)), "1h01m");
    assert_eq!(fmt_duration_secs(59.0), "59 秒");
    assert_eq!(fmt_duration_secs(3660.0), "1 小时 1 分钟");
}

#[test]
fn smoother_resets_on_outage_and_source_change() {
    let mut smoother = SmoothedRuntime::new(0.5).unwrap();
    let c = ch(Source::Ble, 1);
    let first = Metrics {
        soc: d(55.0, 1),
        output: d(100.0, 1),
        ..Metrics::default()
    };
    let second = Metrics {
        output: d(300.0, 2),
        ..first
    };
    assert_eq!(smoother.update(&first, 200.0, c, false), Some(60.0));
    assert_eq!(smoother.update(&second, 200.0, c, false), Some(30.0));
    assert_eq!(smoother.update(&second, 200.0, c, true), Some(20.0));
    assert_eq!(
        smoother.update(&first, 200.0, ch(Source::App, 1), true),
        Some(60.0)
    );
    assert!(SmoothedRuntime::new(0.0).is_none());
}

#[test]
fn tiers_auto_safe_hysteresis_and_recovery_reset() {
    assert_eq!(effective_tiers(&[], None, true), [50.0, 30.0, 20.0, 10.0]);
    assert_eq!(
        effective_tiers(&[10.0, 50.0, 10.0, 0.0], Some(20.0), true),
        [50.0, 25.0, 10.0]
    );
    assert_eq!(effective_tiers(&[10.0], Some(99.0), true), [95.0, 10.0]);
    assert_eq!(effective_tiers(&[10.0], Some(99.0), false), [10.0]);
    let c = ch(Source::Ble, 1);
    let mut engine = with_policy(Policy {
        low_battery_thresholds: vec![10.0, 50.0],
        confirm_samples: 2,
        scope: "ups-1".into(),
        ..Policy::default()
    });
    sample(&mut engine, false, 40.0, 1);
    let raw = Metrics {
        floor: d(20.0, 2),
        ..m(false, 2, 9.0, 2)
    };
    let tick = engine.tick(c, raw, 2, false, None).unwrap();
    assert_eq!(count(&tick, NoticeKind::LowBattery), 1);
    assert_eq!(tick.notices[1].scope, "ups-1");
    assert!(tick.notices[1].title.contains("阈值 50%"));
    assert!(sample(&mut engine, false, 9.0, 3).notices[0]
        .title
        .contains("阈值 25%"));
    assert!(sample(&mut engine, false, 9.0, 4).notices[0]
        .title
        .contains("阈值 10%"));
    assert_eq!(
        count(&sample(&mut engine, false, 52.9, 5), NoticeKind::LowBattery),
        0
    );
    assert_eq!(
        count(&sample(&mut engine, false, 49.0, 6), NoticeKind::LowBattery),
        0
    );
    sample(&mut engine, false, 53.0, 7);
    assert_eq!(
        count(&sample(&mut engine, false, 49.0, 8), NoticeKind::LowBattery),
        1
    );
    assert_eq!(sample(&mut engine, true, 49.0, 9).event, None);
    assert_eq!(
        sample(&mut engine, true, 49.0, 10).event,
        Some(Event::Recovery)
    );
    sample(&mut engine, false, 49.0, 11);
    assert_eq!(
        count(
            &sample(&mut engine, false, 49.0, 12),
            NoticeKind::LowBattery
        ),
        1
    );
}

#[test]
fn quiet_hours_and_notice_bypasses() {
    let quiet = QuietHours::parse("22:00-07:00").unwrap();
    assert!(quiet.is_quiet(22, 0) && quiet.is_quiet(0, 0));
    assert!(!quiet.is_quiet(7, 0));
    assert!(!quiet.is_quiet(24, 0));
    let day = QuietHours::parse("12:15-13:00").unwrap();
    assert!(day.is_quiet(12, 15) && day.is_quiet(12, 59));
    assert!(!day.is_quiet(13, 0));
    assert!(!QuietHours::parse("12:00-12:00").unwrap().is_quiet(12, 0));
    assert!(QuietHours::parse("24:00-07:00").is_none());
    assert!(QuietHours::parse("23:60-07:00").is_none());
    for (kind, title, soc, expected) in [
        (NoticeKind::Shutdown, "关机", None, true),
        (NoticeKind::Outage, "停电", None, true),
        (NoticeKind::Outage, "其他", None, false),
        (NoticeKind::Recovery, "市电已恢复", Some(5.0), false),
        (NoticeKind::LowBattery, "低电量", Some(10.0), true),
        (NoticeKind::LowBattery, "低电量", Some(11.0), false),
        (NoticeKind::Offline, "离线", Some(9.0), true),
        (NoticeKind::Offline, "离线", None, false),
    ] {
        let notice = Notice {
            scope: String::new(),
            kind,
            level: NoticeLevel::Info,
            title: title.into(),
            body: String::new(),
            urgent: false,
        };
        assert_eq!(quiet.allows_notice(&notice, soc, 10.0, 23, 0), expected);
        assert!(quiet.allows_notice(&notice, soc, 10.0, 12, 0));
    }
    let mut engine = with_policy(Policy {
        confirm_samples: 1,
        quiet_hours: Some(quiet),
        quiet_hours_min_soc: 8.0,
        ..Policy::default()
    });
    let c = ch(Source::Ble, 1);
    let tick = engine
        .tick(c, m(false, 1, 9.0, 1), 1, false, Some((23, 0)))
        .unwrap();
    assert_eq!(count(&tick, NoticeKind::Outage), 1);
    assert_eq!(count(&tick, NoticeKind::LowBattery), 0);
    let tick = engine
        .tick(c, m(false, 2, 8.0, 2), 2, false, Some((23, 0)))
        .unwrap();
    assert_eq!(count(&tick, NoticeKind::LowBattery), 1);
}

#[test]
fn outage_repeat_reminders_energy_and_recovery_use_monotonic_time() {
    let mut engine = with_policy(Policy {
        confirm_samples: 1,
        low_battery_thresholds: vec![50.0],
        repeat_outage_minutes: 1,
        repeat_low_battery_minutes: 1,
        ..Policy::default()
    });
    let c = ch(Source::Ble, 1);
    let mut read = |online, soc, at, watts| {
        let metrics = Metrics {
            output: d(watts, at),
            ..m(online, at, soc, at)
        };
        engine.tick(c, metrics, at, false, None).unwrap()
    };
    let outage = read(false, 40.0, 1, 60.0);
    assert_eq!(outage.event, Some(Event::Outage));
    assert_eq!(count(&outage, NoticeKind::Outage), 1);
    assert_eq!(count(&outage, NoticeKind::LowBattery), 1);
    let early = read(false, 39.0, 60_000, 60.0);
    assert!(early.notices.is_empty());
    let reminder = read(false, 38.0, 60_001, 120.0);
    assert_eq!(count(&reminder, NoticeKind::Outage), 1);
    assert_eq!(count(&reminder, NoticeKind::LowBattery), 1);
    // One-hour interval is included, while the next interval is one millisecond too long.
    read(false, 35.0, 3_660_001, 360.0);
    let recovery = read(true, 34.0, 7_260_002, 0.0);
    assert_eq!(recovery.event, Some(Event::Recovery));
    assert_eq!(recovery.outage_duration_secs, Some(7260.001));
    assert!((recovery.outage_wh.unwrap() - 121.0).abs() < 1e-9);
    assert!(recovery.notices[0].body.contains("40% → 34%"));
}

#[test]
fn read_failures_alert_once_and_rearm_on_fresh_metrics() {
    let mut engine = with_policy(Policy {
        notify_device_offline_after: 2,
        ..Policy::default()
    });
    sample(&mut engine, true, 40.0, 1);
    assert!(engine.record_read_failure(2, None).is_none());
    assert!(!engine.is_offline_display());
    assert_eq!(
        engine.record_read_failure(3, None).unwrap().kind,
        NoticeKind::Offline
    );
    assert!(engine.record_read_failure(4, None).is_none());
    assert!(engine.is_offline_display());
    let cached = engine
        .tick(ch(Source::Ble, 1), m(true, 1, 40.0, 1), 5, false, None)
        .unwrap();
    assert_eq!(cached.consecutive_failures, 3);
    let status: serde_json::Value = serde_json::from_str(&replay::status(&cached, 5)).unwrap();
    assert_eq!(status["grid"], "unknown");
    assert_eq!(sample(&mut engine, true, 40.0, 6).consecutive_failures, 0);
    assert!(!engine.is_offline_display());
    assert!(engine.record_read_failure(7, None).is_none());
    assert_eq!(
        engine.record_read_failure(8, None).unwrap().kind,
        NoticeKind::Offline
    );
}

#[test]
fn shutdown_without_outage_debounce_still_requires_offline_evidence() {
    let policy = Policy {
        auto_shutdown: true,
        only_on_outage: false,
        low_confirm_samples: 1,
        confirm_samples: 3,
        ..Policy::default()
    };
    for source in [
        Source::Ble,
        Source::App,
        Source::Local,
        Source::Public,
        Source::Heartbeat,
    ] {
        let mut engine = with_policy(policy.clone());
        let c = ch(source, 1);
        let online = engine.tick(c, m(true, 1, 5.0, 1), 1, false, None).unwrap();
        assert_eq!(online.shutdown_intent, None);
        let offline = engine.tick(c, m(false, 2, 5.0, 2), 2, false, None).unwrap();
        assert_eq!(offline.confirmed, Grid::Online);
        assert!(!offline.outage_confirmed);
        assert_eq!(
            offline.shutdown_intent,
            source
                .can_authorize_shutdown()
                .then_some(ShutdownIntent::Start)
        );
    }
}

#[test]
fn restored_display_and_policy_update_do_not_supply_shutdown_votes() {
    let policy = Policy {
        auto_shutdown: true,
        ..Policy::default()
    };
    let mut engine = with_policy(policy.clone());
    engine.restore_display_grid(Grid::Offline);
    assert_eq!(engine.current_confirmed_grid(), Grid::Offline);
    let first = sample(&mut engine, false, 5.0, 1);
    assert!(!first.outage_confirmed);
    assert_eq!(first.event, None);
    assert_eq!(first.shutdown_intent, None);

    let new_policy = Policy {
        shutdown_soc: 12.0,
        ..policy
    };
    engine.update_policy(new_policy.clone()).unwrap();
    let second = sample(&mut engine, false, 5.0, 2);
    assert!(second.outage_confirmed);
    assert_eq!(second.shutdown_intent, None);
    let invalid = Policy {
        max_age_ms: 0,
        ..new_policy.clone()
    };
    assert!(engine.update_policy(invalid).is_err());
    assert_eq!(
        sample(&mut engine, false, 5.0, 3).shutdown_intent,
        Some(ShutdownIntent::Start)
    );

    engine.set_shutdown_latched(true);
    engine
        .update_policy(Policy {
            dry_run: true,
            ..new_policy
        })
        .unwrap();
    assert!(engine.is_shutdown_latched());
    assert_eq!(
        sample(&mut engine, false, 5.0, 4).shutdown_intent,
        Some(ShutdownIntent::Cancel)
    );
    engine.set_shutdown_latched(false);
    assert!(!engine.is_shutdown_latched());
}

#[test]
fn recovery_cancellation_respects_policy_and_confirmed_fresh_grid() {
    let policy = Policy {
        auto_shutdown: true,
        ..Policy::default()
    };
    for cancel in [true, false] {
        let mut engine = with_policy(Policy {
            cancel_on_power_restored: cancel,
            ..policy.clone()
        });
        engine.restore_display_grid(Grid::Offline);
        engine.set_shutdown_latched(true);
        assert_eq!(sample(&mut engine, true, 5.0, 1).shutdown_intent, None);
        let recovered = sample(&mut engine, true, 5.0, 2);
        assert_eq!(recovered.event, Some(Event::Recovery));
        assert_eq!(
            recovered.shutdown_intent,
            cancel.then_some(ShutdownIntent::Cancel)
        );
        let duplicate = engine
            .tick(ch(Source::Ble, 1), m(true, 2, 5.0, 2), 3, false, None)
            .unwrap();
        assert_eq!(duplicate.shutdown_intent, None);
    }
}

#[test]
fn replay_unknown_preserves_display_and_zero_input() {
    let mut engine = engine();
    sample(&mut engine, true, 40.0, 1);
    let metrics = Metrics {
        ac_power: d(0.0, 2),
        total_power: d(90.0, 2),
        ..Metrics::default()
    };
    let tick = engine
        .tick(ch(Source::App, 1), metrics, 2, false, None)
        .unwrap();
    assert_eq!(tick.confirmed, Grid::Online);
    let status: serde_json::Value =
        serde_json::from_str(&replay::status_epoch(&tick, 99.5)).unwrap();
    assert_eq!(status["grid"], "unknown");
    assert_eq!(status["source"], "cloud");
    assert_eq!(status["in_w"], 0);
    assert_eq!(status["ts"], 99.5);
    assert!(replay::parse("1000,ble,1,0,1@1000,,,,,,NaN@1000,,,").is_err());
}

#[test]
fn stale_grid_and_recent_unrelated_fields_cannot_authorize_shutdown() {
    let mut engine = with_policy(Policy {
        auto_shutdown: true,
        max_age_ms: 5,
        confirm_samples: 1,
        low_confirm_samples: 2,
        ..Policy::default()
    });
    let c = ch(Source::App, 1);
    let first = engine.tick(c, m(false, 1, 5.0, 1), 1, false, None).unwrap();
    assert!(first.outage_confirmed);
    let extras = Metrics {
        temp_c: d(25.0, 2),
        ..m(false, 1, 5.0, 1)
    };
    let cached = engine.tick(c, extras, 2, false, None).unwrap();
    assert!(cached.fresh && !cached.grid_fresh && !cached.soc_fresh);
    assert_eq!(cached.shutdown_intent, None);
    let expired_grid = engine.tick(c, m(false, 1, 5.0, 7), 7, false, None).unwrap();
    assert_eq!(expired_grid.observed.grid, Grid::Unknown);
    assert!(expired_grid.soc_fresh && !expired_grid.outage_confirmed);
    assert_eq!(expired_grid.shutdown_intent, None);
    let new_grid = engine.tick(c, m(false, 8, 5.0, 7), 8, false, None).unwrap();
    assert!(new_grid.outage_confirmed && !new_grid.soc_fresh);
    assert_eq!(new_grid.shutdown_intent, None);
    let low = engine.tick(c, m(false, 8, 5.0, 9), 9, false, None).unwrap();
    assert_eq!(low.shutdown_intent, None);
    let confirmed = engine
        .tick(c, m(false, 8, 5.0, 10), 10, false, None)
        .unwrap();
    assert_eq!(confirmed.shutdown_intent, Some(ShutdownIntent::Start));
}

#[test]
fn intervening_online_preserves_a_pending_recovery_vote() {
    let mut engine = engine();
    engine.restore_display_grid(Grid::Offline);
    let c = ch(Source::Ble, 1);
    assert_eq!(sample(&mut engine, true, 50.0, 1).event, None);
    engine
        .observe_intervening(c, m(true, 2, 50.0, 2), 2, false)
        .unwrap();
    assert_eq!(sample(&mut engine, true, 50.0, 2).event, None);
    assert_eq!(
        sample(&mut engine, true, 50.0, 3).event,
        Some(Event::Recovery)
    );
}

#[test]
fn shutdown_age_caps_every_grid_proof_field_and_soc() {
    let policy = Policy {
        auto_shutdown: true,
        max_age_ms: 90_000,
        confirm_samples: 1,
        low_confirm_samples: 1,
        ..Policy::default()
    };
    assert_eq!(policy.shutdown_max_age_ms, 30_000);
    assert_eq!(
        Policy {
            shutdown_max_age_ms: 0,
            ..policy.clone()
        }
        .validate(),
        Err(PolicyError("shutdown_max_age_ms"))
    );
    let now = 40_000;
    for (power_at, soc_at, expected) in [
        (9_999, now, None),
        (now, 9_999, None),
        (10_000, 10_000, Some(ShutdownIntent::Start)),
    ] {
        let mut engine = with_policy(policy.clone());
        let metrics = Metrics {
            ac_power: d(0.0, power_at),
            charge: d(Charge::Discharging, now),
            soc: d(5.0, soc_at),
            ..Metrics::default()
        };
        let tick = engine
            .tick(ch(Source::Ble, 1), metrics, now, false, None)
            .unwrap();
        assert!(tick.outage_confirmed && tick.grid_fresh);
        assert_eq!(tick.shutdown_intent, expected);
    }
}

#[test]
fn manual_shutdown_suppression_survives_until_confirmed_recovery() {
    let mut engine = engine();
    sample(&mut engine, false, 5.0, 1);
    assert_eq!(
        sample(&mut engine, false, 5.0, 2).shutdown_intent,
        Some(ShutdownIntent::Start)
    );
    engine.set_shutdown_latched(true);
    engine.set_manual_shutdown_suppressed(true);
    engine.set_shutdown_latched(false);
    for at in 3..=5 {
        assert_eq!(sample(&mut engine, false, 5.0, at).shutdown_intent, None);
    }
    assert_eq!(sample(&mut engine, true, 5.0, 6).event, None);
    assert!(engine.is_manual_shutdown_suppressed());
    assert_eq!(
        sample(&mut engine, true, 5.0, 7).event,
        Some(Event::Recovery)
    );
    assert!(!engine.is_manual_shutdown_suppressed());
    sample(&mut engine, false, 5.0, 8);
    assert_eq!(
        sample(&mut engine, false, 5.0, 9).shutdown_intent,
        Some(ShutdownIntent::Start)
    );
}

#[test]
fn public_recovery_cannot_cancel_active_shutdown() {
    let mut engine = engine();
    engine.restore_display_grid(Grid::Offline);
    engine.set_shutdown_latched(true);
    let public = ch(Source::Public, 1);
    engine
        .tick(public, m(true, 1, 5.0, 1), 1, false, None)
        .unwrap();
    let tick = engine
        .tick(public, m(true, 2, 5.0, 2), 2, false, None)
        .unwrap();
    assert_eq!(tick.event, Some(Event::Recovery));
    assert_eq!(tick.shutdown_intent, None);
    assert_eq!(
        sample(&mut engine, true, 5.0, 3).shutdown_intent,
        Some(ShutdownIntent::Cancel)
    );
}

#[test]
fn auxiliary_heartbeat_initializes_display_and_preserves_device_recovery_votes() {
    let mut engine = engine();
    let c = ch(Source::App, 1);
    let tick = engine.tick(c, Metrics::default(), 0, true, None).unwrap();
    assert_eq!(
        (tick.confirmed, tick.event, tick.grid_fresh),
        (Grid::Online, None, false)
    );
    engine.restore_display_grid(Grid::Offline);
    engine.set_shutdown_latched(true);
    let veto = engine.tick(c, m(false, 1, 5.0, 1), 1, true, None).unwrap();
    assert_eq!(veto.confirmed, Grid::Offline);
    assert_eq!(veto.shutdown_intent, Some(ShutdownIntent::Cancel));
    let first = engine.tick(c, m(true, 2, 5.0, 2), 2, true, None).unwrap();
    assert!(first.grid_fresh);
    assert_eq!(first.event, None);
    let duplicate = engine.tick(c, m(true, 2, 5.0, 2), 3, true, None).unwrap();
    assert!(!duplicate.grid_fresh);
    assert_eq!(duplicate.confirmed, Grid::Offline);
    let recovered = engine.tick(c, m(true, 4, 5.0, 4), 4, true, None).unwrap();
    assert_eq!(recovered.event, Some(Event::Recovery));
    assert_eq!(recovered.confirmed, Grid::Online);
}
