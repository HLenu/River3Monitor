use river3_monitor::{grid::*, monitor::*, replay};

fn d<T>(value: T, at_ms: u64) -> Option<Datum<T>> { Some(Datum { value, at_ms }) }
fn ch(source: Source, generation: u64) -> Channel { Channel { source, generation } }
fn m(on: bool, grid_at: u64, soc: f64, soc_at: u64) -> Metrics {
    Metrics { ac_line: d(on, grid_at), soc: d(soc, soc_at), ..Metrics::default() }
}
fn engine() -> Monitor {
    Monitor::new(Policy { simulate_shutdown: true, ..Policy::default() }).unwrap()
}
fn v(m: Metrics) -> Verdict { evaluate(&m.current(10, 30), Rule::Auto, 100.0, 5.0) }

#[test]
fn voltage_conflict_and_solar_are_not_false_mains_evidence() {
    assert_eq!(v(Metrics { voltage: d(0.0, 1), ac_power: d(30.0, 1), ..Metrics::default() }).grid, Grid::Unknown);
    let solar = Metrics { total_power: d(100.0, 1), solar: d(100.0, 1), charge: d(Charge::Discharging, 1), ..Metrics::default() };
    assert_eq!(v(solar).grid, Grid::Offline);
    assert!(v(solar).fields.contains(&Field::Solar));
    assert_eq!(v(Metrics { voltage: d(230.0, 1), plug_zero: d(true, 1), ..Metrics::default() }).grid, Grid::Unknown);
}
#[test]
fn zero_input_idle_is_unknown_unless_near_full() {
    let m = Metrics { ac_power: d(0.0, 1), charge: d(Charge::Idle, 1), soc: d(50.0, 1), ..Metrics::default() };
    assert_eq!(v(m).grid, Grid::Unknown);
    assert_eq!(v(Metrics { soc: d(99.0, 1), ..m }).grid, Grid::Online);
    assert_eq!(evaluate(&m, Rule::Power, 100.0, 5.0).grid, Grid::Online);
}
#[test]
fn above_ceiling_and_explicit_rules() {
    let m = Metrics { ac_power: d(0.0, 1), charge: d(Charge::Discharging, 1), soc: d(95.0, 1), ceiling: d(80.0, 1), ..Metrics::default() };
    assert_eq!(v(m).grid, Grid::Unknown);
    assert_eq!(evaluate(&m, Rule::Power, 100.0, 5.0).grid, Grid::Online);
    assert_eq!(evaluate(&m, Rule::Voltage, 100.0, 5.0).grid, Grid::Unknown);
    assert_eq!(evaluate(&m, Rule::Charge, 100.0, 5.0).grid, Grid::Offline);
}
#[test]
fn freshest_independent_proof_selected() {
    let m = Metrics { voltage: d(0.0, 1), plug_zero: d(true, 2), ..Metrics::default() };
    assert_eq!(v(m).fields, vec![Field::PlugZero]);
}
#[test]
fn cold_start_outage_and_soc_require_independent_fresh_samples() {
    let mut e = engine(); let c = ch(Source::Ble, 1);
    let a = e.tick(c, m(false, 1, 5.0, 1), 1, false).unwrap();
    assert_eq!(a.confirmed, Grid::Unknown); assert_eq!(a.intent, None);
    let b = e.tick(c, m(false, 2, 5.0, 1), 2, false).unwrap();
    assert_eq!(b.event, Some(Event::Outage)); assert!(b.outage_confirmed); assert_eq!(b.intent, None);
    let duplicate = e.tick(c, m(false, 2, 5.0, 1), 3, false).unwrap();
    assert!(!duplicate.grid_fresh && !duplicate.soc_fresh);
    let low = e.tick(c, m(false, 2, 5.0, 4), 4, false).unwrap();
    assert!(low.soc_fresh && !low.grid_fresh);
    assert_eq!(low.intent, Some(Intent::SimulateStart));
    e.acknowledge_simulation(Intent::SimulateStart);
    assert_eq!(e.tick(c, m(false, 5, 4.0, 5), 5, false).unwrap().intent, None);
}
#[test]
fn unknown_and_expired_data_break_confirmation() {
    let mut e = engine(); let c = ch(Source::Ble, 1);
    e.tick(c, m(true, 1, 90.0, 1), 1, false).unwrap();
    e.tick(c, m(false, 2, 5.0, 2), 2, false).unwrap();
    assert_eq!(e.tick(c, m(false, 2, 5.0, 2), 40_000, false).unwrap().observed.grid, Grid::Unknown);
    let s = e.tick(c, m(false, 40_001, 5.0, 40_001), 40_001, false).unwrap();
    assert_eq!(s.confirmed, Grid::Online); assert_eq!(s.intent, None);
}
#[test]
fn source_reconnect_does_not_inherit_pending_evidence() {
    let mut e = engine();
    e.tick(ch(Source::App, 1), m(false, 1, 5.0, 1), 1, false).unwrap();
    let s = e.tick(ch(Source::App, 2), m(false, 2, 5.0, 2), 2, false).unwrap();
    assert_eq!(s.confirmed, Grid::Unknown); assert_eq!(s.intent, None);
    assert!(e.tick(ch(Source::App, 1), Metrics::default(), 3, false).is_err());
}
#[test]
fn public_and_heartbeat_only_cannot_schedule() {
    for source in [Source::Public, Source::Heartbeat] {
        let mut e = engine(); let c = ch(source, 1);
        e.tick(c, m(false, 1, 5.0, 1), 1, false).unwrap();
        let s = e.tick(c, m(false, 2, 5.0, 2), 2, false).unwrap();
        assert!(s.outage_confirmed); assert_eq!(s.intent, None);
    }
}
#[test]
fn heartbeat_veto_and_recovery_cancel_simulation() {
    let mut e = engine(); let c = ch(Source::Ble, 1);
    e.tick(c, m(false, 1, 5.0, 1), 1, false).unwrap();
    let s = e.tick(c, m(false, 2, 5.0, 2), 2, false).unwrap();
    assert_eq!(s.intent, Some(Intent::SimulateStart)); e.acknowledge_simulation(s.intent.unwrap());
    let s = e.tick(c, m(false, 3, 5.0, 3), 3, true).unwrap();
    assert_eq!(s.intent, Some(Intent::SimulateCancel)); assert!(!s.outage_confirmed);
    e.acknowledge_simulation(s.intent.unwrap());
    assert_eq!(e.tick(c, m(false, 4, 5.0, 4), 4, true).unwrap().intent, None);
}
#[test]
fn future_fields_and_nan_do_not_produce_evidence() {
    let mut e = engine(); let c = ch(Source::Ble, 1);
    let s = e.tick(c, m(false, 100, f64::NAN, 1), 1, false).unwrap();
    assert_eq!(s.observed.grid, Grid::Unknown); assert!(s.metrics.soc.is_none());
    assert!(e.tick(c, Metrics::default(), 0, false).is_err());
}
#[test]
fn replay_protocol_uses_fixed_schema_and_rejects_bad_rows() {
    let row = "1000,ble,1,0,1@1000,,,,,,95@1000,,,";
    let (now, channel, hb, raw) = replay::parse(row).unwrap();
    let s = engine().tick(channel, raw, now, hb).unwrap();
    assert_eq!(replay::status(&s, now), "{\"type\":\"river3_status\",\"version\":1,\"ts\":1,\"source\":\"ble\",\"grid\":\"online\",\"fresh\":true,\"soc\":95,\"out_w\":null,\"in_w\":null}");
    assert!(replay::parse("bad").is_err());
}
