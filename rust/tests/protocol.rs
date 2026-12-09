use river3_monitor::{grid::{Charge, Grid}, monitor::{Channel, Monitor, Policy, Source}, protocol::{decode_mqtt, decode_ble_payload, frame::{crc8, crc16, Frame, FrameBuffer, parse_inner}, TelemetryCache}, source::{Heartbeat, local_metrics}};
use std::{net::UdpSocket, time::{Duration, Instant}};

const SAMPLE: &str = "ClMKNx0AwJhDJQAAUkO1AwDAmEOYDAHQDAGVDwAAsELwD1e1EAAAsELwEGT4EAXIEQL4FgKFFwAATUMQIDAAQP4BSBVwAcoBDFI2NTVURVNUMDAwMQouChL/XpcWOhmnV2lp6WX/VTw8CBgQATABQP4BSBZwWsoBDFI2NTVURVNUMDAwMQ==";

fn packet(payload: &[u8], version: u8, seq: u32) -> Vec<u8> {
    let mut out = vec![0xaa, version, payload.len() as u8, (payload.len() >> 8) as u8];
    out.push(crc8(&out));
    out.push(0x0d);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&[0, 0, 2, 1, 1, 1, 254, 21]);
    out.extend(payload.iter().map(|b| if version == 0x13 { *b ^ seq as u8 } else { *b }));
    out.extend_from_slice(&crc16(&out).to_le_bytes());
    out
}
fn enc(payload: &[u8]) -> Vec<u8> {
    let len = payload.len() + 2;
    let mut out = vec![0x5a, 0x5a, 0x10, 1, len as u8, (len >> 8) as u8];
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc16(&out).to_le_bytes());
    out
}
#[test]
fn old_v2_mqtt_fixture_decodes_and_normalizes() {
    let raw = decode_mqtt(SAMPLE.as_bytes()).unwrap();
    for (key, expected) in [("bms_batt_soc",88.0),("pow_get_ac_in",305.5),("pow_in_sum_w",305.5),
        ("bms_chg_dsg_state",2.0),("bms_dsg_rem_time",87.0),("cms_max_chg_soc",100.0),
        ("plug_in_info_ac_charger_flag",1.0),("flow_info_ac_out",2.0),("plug_in_info_ac_in_vol",224.3),("bms_batt_vol",52.6)] {
        assert!((raw[key] - expected).abs() < 0.001, "{key}");
    }
    let mut cache = TelemetryCache::default();
    cache.merge(raw, 1000);
    let m = cache.snapshot(1000, 30_000);
    assert_eq!(m.soc.unwrap().value, 88.0);
    assert_eq!(m.charge.unwrap().value, Charge::Charging);
    assert_eq!(m.ac_power.unwrap().at_ms, 1000);
    let mut monitor = Monitor::new(Policy::default()).unwrap();
    assert_eq!(monitor.tick(Channel { source: Source::App, generation: 1 }, m, 1000, false).unwrap().confirmed, Grid::Online);
}
#[test]
fn truncated_bad_wire_and_varints_rejected() {
    assert!(decode_mqtt(&[0x0a, 0x06, 0x01]).is_err());
    assert!(decode_ble_payload(254,21,&[0]).is_err());
    assert!(decode_ble_payload(254,21,&[0x1d, 1]).is_err());
    assert!(decode_ble_payload(254,21,&[0xff; 11]).is_err());
    assert!(decode_ble_payload(254,21,&[0x1b]).is_err());
}
#[test]
fn field_timestamps_preserved_and_invalid_updates_replace_old() {
    let mut c = TelemetryCache::default();
    c.merge([("bms_batt_soc".into(), 12.0)].into(), 10);
    c.merge([("pow_get_ac_in".into(), 5.0)].into(), 20);
    let s = c.snapshot(20, 30);
    assert_eq!(s.soc.unwrap().at_ms, 10);
    assert_eq!(s.ac_power.unwrap().at_ms, 20);
    c.merge([("bms_batt_soc".into(), 99.0)].into(), 9); // late data ignored
    assert_eq!(c.snapshot(20,30).soc.unwrap().value, 12.0);
    c.merge([("bms_batt_soc".into(), f64::NAN)].into(), 25);
    assert!(c.snapshot(25,30).soc.is_none());
    assert!(c.snapshot(51,30).ac_power.is_none());
}
#[test]
fn ble_inner_crc_xor_and_raw_payload() {
    let mut data = vec![0x1d]; // field 3, float
    data.extend_from_slice(&123.0f32.to_le_bytes());
    let raw = packet(&data, 0x13, 42);
    let inner = parse_inner(&raw).unwrap();
    assert_eq!(inner.payload, data);
    assert_eq!(decode_ble_payload(inner.command.0, inner.command.1,&inner.payload).unwrap()["pow_in_sum_w"], 123.0);
    let mut bad = raw; bad[8] ^= 1;
    assert!(parse_inner(&bad).is_none());
}
#[test]
fn frame_buffer_handles_every_split_and_noise() {
    let a = enc(&[1,2,3,4]);
    let b = packet(&[], 3, 1);
    let mut both = vec![0,1,2];
    both.extend_from_slice(&a); both.extend_from_slice(&b);
    for split in 0..=both.len() {
        let mut f = FrameBuffer::default();
        let mut frames = f.feed(&both[..split]);
        frames.extend(f.feed(&both[split..]));
        assert_eq!(frames.len(),2, "split {split}");
        assert_eq!(frames[0], Frame::Encrypted { frame_type: 1, payload: vec![1,2,3,4] });
        assert!(matches!(frames[1], Frame::Inner(_)));
    }
    let mut f = FrameBuffer::default();
    let mut bad = a.clone(); bad[6] ^= 1;
    bad.extend(b);
    assert_eq!(f.feed(&bad).len(),1);
    assert!(f.rejected > 0);
}
#[test]
fn crc_matches_reference_vector() {
    assert_eq!(crc8(b"123456789"), 0xf4);
    assert_eq!(crc16(b"123456789"), 0xbb3d);
}
#[test]
fn local_battery_unknown_never_becomes_outage() {
    for (ac,flag) in [(0,128),(0,255),(255,0)] {
        assert!(local_metrics(ac,flag,5,1).ac_line.is_none());
    }
    assert_eq!(local_metrics(0,0,5,1).soc.unwrap().value,5.0);
    assert!(local_metrics(0,0,255,1).soc.is_none());
}
#[test]
fn real_udp_socket_token_and_timeout() {
    let mut hb = Heartbeat::bind("127.0.0.1:0".parse().unwrap(), Duration::from_secs(1), Some("127.0.0.1".parse().unwrap()), Some("test-token".into())).unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = hb.local_addr().unwrap();
    assert_eq!(hb.online(Instant::now()),None);
    sender.send_to(b"hb wrong",addr).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while hb.rejected == 0 && Instant::now() < deadline { hb.drain().unwrap(); std::thread::sleep(Duration::from_millis(2)); }
    assert_eq!(hb.rejected,1);
    assert_eq!(hb.online(Instant::now()),None);
    sender.send_to(b"hb test-token 123",addr).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while hb.online(Instant::now()).is_none() && Instant::now() < deadline { hb.drain().unwrap(); std::thread::sleep(Duration::from_millis(2)); }
    assert_eq!(hb.online(Instant::now()),Some(true));
    assert_eq!(hb.online(Instant::now() + Duration::from_secs(2)),Some(false));
}
