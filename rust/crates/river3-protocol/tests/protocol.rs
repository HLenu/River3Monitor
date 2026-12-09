use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine};
use md5::{Digest, Md5};
use river3_core::grid::Charge;
use river3_protocol::{
    app_auth::{
        build_login_body, parse_envelope, parse_mqtt_credentials, resolve_app_host,
        valid_identifier, AppTopics,
    },
    ble_crypto::{
        auth_payload, build_time_sync_payload, decrypt_aes_cbc, derive_session_key,
        embedded_keydata, encrypt_aes_cbc, BleHandshake, CryptoError, HandshakeAction,
        OutgoingPacket,
    },
    frame::{
        build_inner, build_outer, crc16, crc8, parse_inner, parse_inner_no_xor, Frame, FrameBuffer,
        FRAME_TYPE_COMMAND, FRAME_TYPE_PROTOCOL,
    },
    openapi::{flatten_quota, parse_openapi_envelope, sign_request},
    proto::{
        decode_ble_payload, decode_json_quota, decode_mqtt, recognized_key, DecodeError,
        TelemetryCache,
    },
    secp160r1::KeyPair,
};
use serde_json::json;

const SAMPLE: &str = concat!(
    "ClMKNx0AwJhDJQAAUkO1AwDAmEOYDAHQDAGVDwAAsELwD1e1EAAAsELwEGT4EAXIEQL4FgKFFwAATUMQIDAAQP4BSBVwAcoB",
    "DFI2NTVURVNUMDAwMQouChL/XpcWOhmnV2lp6WX/VTw8CBgQATABQP4BSBZwWsoBDFI2NTVURVNUMDAwMQ=="
);

fn hex<const N: usize>(input: &str) -> [u8; N] {
    assert_eq!(input.len(), N * 2);
    std::array::from_fn(|index| u8::from_str_radix(&input[index * 2..index * 2 + 2], 16).unwrap())
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = value as u8 & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn varint_field(out: &mut Vec<u8>, field: u32, value: u64) {
    push_varint(out, u64::from(field) << 3);
    push_varint(out, value);
}

fn bytes_field(out: &mut Vec<u8>, field: u32, value: &[u8]) {
    push_varint(out, (u64::from(field) << 3) | 2);
    push_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn float_field(out: &mut Vec<u8>, field: u32, value: f32) {
    push_varint(out, (u64::from(field) << 3) | 5);
    out.extend_from_slice(&value.to_le_bytes());
}

fn mqtt_header(func: u8, id: u8, src: u8, enc: u8, seq: u32, pdata: &[u8]) -> Vec<u8> {
    let mut header = Vec::new();
    bytes_field(&mut header, 1, pdata);
    for (field, value) in [
        (2, src.into()),
        (6, enc.into()),
        (8, func.into()),
        (9, id.into()),
        (14, seq.into()),
    ] {
        varint_field(&mut header, field, value);
    }
    header
}

#[test]
fn old_v2_mqtt_fixture_decodes_and_normalizes() {
    let raw = decode_mqtt(SAMPLE.as_bytes()).unwrap();
    assert_eq!(decode_mqtt(&STANDARD.decode(SAMPLE).unwrap()).unwrap(), raw);
    let spaced = format!(" \n{}\r\n{}\t", &SAMPLE[..60], &SAMPLE[60..]);
    assert_eq!(decode_mqtt(spaced.as_bytes()).unwrap(), raw);
    for (key, expected) in [
        ("bms_batt_soc", 88.0),
        ("pow_get_ac_in", 305.5),
        ("pow_in_sum_w", 305.5),
        ("bms_chg_dsg_state", 2.0),
        ("bms_dsg_rem_time", 87.0),
        ("cms_max_chg_soc", 100.0),
        ("plug_in_info_ac_charger_flag", 1.0),
        ("flow_info_ac_out", 2.0),
        ("plug_in_info_ac_in_vol", 224.3),
        ("bms_batt_vol", 52.6),
    ] {
        assert!((raw[key] - expected).abs() < 0.001, "{key}");
    }
    let mut cache = TelemetryCache::default();
    cache.merge(raw, 1_000);
    let metrics = cache.snapshot(1_000, 30_000);
    assert_eq!(metrics.soc.unwrap().value, 88.0);
    assert_eq!(metrics.charge.unwrap().value, Charge::Charging);
    assert_eq!(metrics.ac_power.unwrap().at_ms, 1_000);
}

#[test]
fn rejects_truncated_bad_wire_and_varints() {
    assert_eq!(decode_mqtt(&[]), Err(DecodeError::EmptyEnvelope));
    assert!(decode_mqtt(&[0x0a, 0x06, 0x01]).is_err());
    assert_eq!(decode_mqtt(&[0x08, 0x00]), Err(DecodeError::WrongType));
    assert_eq!(decode_mqtt(&[0x0b]), Err(DecodeError::WireType));
    assert!(decode_ble_payload(254, 21, &[0]).is_err());
    assert!(decode_ble_payload(254, 21, &[0x1d, 1]).is_err());
    assert!(decode_ble_payload(254, 21, &[0xff; 11]).is_err());
    assert!(decode_ble_payload(254, 21, &[0x1b]).is_err());
    assert_eq!(
        decode_mqtt(&vec![0; 1024 * 1024 + 1]),
        Err(DecodeError::TooLarge)
    );
    let too_many_fields = [0x08, 0].repeat(16_385);
    assert_eq!(
        decode_ble_payload(254, 21, &too_many_fields),
        Err(DecodeError::TooManyFields)
    );
}

#[test]
fn mqtt_isolates_bad_headers_but_rejects_outer_corruption() {
    let mut soc = Vec::new();
    float_field(&mut soc, 242, 88.0);
    let xor: Vec<_> = soc.iter().map(|byte| byte ^ 0x39).collect();
    let good = mqtt_header(254, 21, 2, 1, 0x1239, &xor);

    let mut partial = Vec::new();
    float_field(&mut partial, 3, 999.0);
    partial.push(0);
    let bad_message = mqtt_header(254, 21, 32, 1, 2, &partial);
    let bad_header = [0x08, 0x00];

    let mut packet = Vec::new();
    for header in [bad_message.as_slice(), &good, &bad_header] {
        bytes_field(&mut packet, 1, header);
    }
    let raw = decode_mqtt(&packet).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw["bms_batt_soc"], 88.0);
    let mut bad_envelope = packet.clone();
    bad_envelope.extend_from_slice(&[0x0a, 3, 1]);
    assert_eq!(decode_mqtt(&bad_envelope), Err(DecodeError::Truncated));
    let mut bad_envelope = packet.clone();
    bad_envelope.extend_from_slice(&[0x08, 1]);
    assert_eq!(decode_mqtt(&bad_envelope), Err(DecodeError::WrongType));
    packet.clear();
    bytes_field(&mut packet, 1, &bad_message);
    assert_eq!(decode_mqtt(&packet), Err(DecodeError::InvalidTag));
}

#[test]
fn routes_cms_bms_and_display_fallback_fields() {
    let mut display = Vec::new();
    varint_field(&mut display, 1, 4);
    varint_field(&mut display, 3, 123);
    varint_field(&mut display, 259, (-4i64) as u64);
    let raw = decode_ble_payload(254, 21, &display).unwrap();
    assert_eq!(raw["sys_status"], 4.0);
    assert_eq!(raw["pow_in_sum_w"], 123.0);
    assert_eq!(raw["bms_max_cell_temp"], -4.0);

    let cms = [0x0a, 2, 0x08, 3]; // Nested field 1, zigzag(-2).
    assert_eq!(
        decode_ble_payload(32, 2, &cms).unwrap()["msg32_2_1_cms_status_misc1"],
        -2.0
    );

    let mut packet = Vec::new();
    for (func, ids) in [
        (3, &[1, 2, 30, 50][..]),
        (32, &[1, 3, 50, 51, 52][..]),
        (254, &[24, 25, 26, 27, 28, 29, 30][..]),
    ] {
        for &id in ids {
            packet.clear();
            let header = mqtt_header(func, id, 32, 1, 0x39, &[0x30, 77]);
            bytes_field(&mut packet, 1, &header);
            assert_eq!(decode_mqtt(&packet).unwrap()["soc"], 77.0);
            assert!(decode_ble_payload(func, id, &[0x30, 77])
                .unwrap()
                .is_empty());
        }
    }
}

#[test]
fn json_quota_fallback_has_bounded_known_scalar_keys() {
    let raw = decode_json_quota(
        br#"{"data":{"quotaMap":{
        "bms_batt_soc":"88","pow_get_ac_in":23,"unknown":99,"cms_batt_soc":true,
        "temperature":"NaN","inv_temperature":"inf","remain_min":55,"min_dsg_soc":12,
        "batt_vol":"52.1","cell_temp":[],"bms_batt_vol":" -5 "
    }}}"#,
    );
    assert_eq!(raw.len(), 6);
    assert_eq!(raw["bms_batt_soc"], 88.0);
    assert_eq!(raw["pow_get_ac_in"], 23.0);
    assert_eq!(raw["remain_min"], 55.0);
    assert_eq!(raw["min_dsg_soc"], 12.0);
    assert_eq!(raw["batt_vol"], 52.1);
    assert_eq!(raw["bms_batt_vol"], -5.0);
    assert_eq!(
        decode_json_quota(br#"{"quotaMap":{"soc":55}}"#)["soc"],
        55.0
    );
    assert!(decode_json_quota(b"bad bytes").is_empty());
    assert!(recognized_key("plug_in_info_ac_in_flag"));
    assert!(recognized_key("msg32_2_1_cms_min_dsg_soc"));
    assert!(!recognized_key("unknown"));
}

#[test]
fn cache_projects_all_metrics_and_preserves_timestamps() {
    let mut cache = TelemetryCache::default();
    cache.merge(
        [
            ("bms_batt_soc", 12.0),
            ("plug_in_info_ac_in_vol", 220.0),
            ("pow_in_sum_w", 75.0),
            ("pow_get_pv", 10.0),
            ("bms_chg_dsg_state", 1.0),
            ("cms_max_chg_soc", 90.0),
            ("cms_min_dsg_soc", 5.0),
            ("pow_out_sum_w", 80.0),
            ("bms_dsg_rem_time", 1_200.0),
            ("bms_max_cell_temp", -1.0),
            ("bms_batt_vol", 52.0),
            ("plug_in_info_ac_charger_flag", 0.0),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .into(),
        10,
    );
    cache.merge([("pow_get_ac_in".into(), 5.0)].into(), 20);
    let metrics = cache.snapshot(20, 30);
    assert_eq!(metrics.soc.unwrap().at_ms, 10);
    assert_eq!(metrics.ac_power.unwrap().at_ms, 20);
    assert_eq!(metrics.ac_power.unwrap().value, 5.0);
    assert_eq!(metrics.voltage.unwrap().value, 220.0);
    assert_eq!(metrics.total_power.unwrap().value, 75.0);
    assert_eq!(metrics.solar.unwrap().value, 10.0);
    assert_eq!(metrics.charge.unwrap().value, Charge::Discharging);
    assert_eq!(metrics.ceiling.unwrap().value, 90.0);
    assert_eq!(metrics.floor.unwrap().value, 5.0);
    assert_eq!(metrics.output.unwrap().value, 80.0);
    assert_eq!(metrics.remain_min.unwrap().value, 20.0);
    assert_eq!(metrics.temp_c.unwrap().value, -1.0);
    assert_eq!(metrics.batt_vol.unwrap().value, 52.0);
    assert!(metrics.plug_zero.unwrap().value);

    cache.merge([("bms_batt_soc".into(), 99.0)].into(), 9);
    assert_eq!(cache.snapshot(20, 30).soc.unwrap().value, 12.0);
    cache.merge([("bms_batt_soc".into(), f64::NAN)].into(), 25);
    assert!(cache.snapshot(25, 30).soc.is_none());
    cache.merge([("bms_batt_soc".into(), 99.0)].into(), 24);
    assert!(cache.snapshot(25, 30).soc.is_none());
    assert!(cache.snapshot(51, 30).ac_power.is_none());
    cache.merge([("bms_batt_soc".into(), 99.0)].into(), 24);
    assert!(cache.snapshot(60, 45).soc.is_none());
    cache.clear();
    assert!(cache.snapshot(51, 30).soc.is_none());
}

#[test]
fn crc_and_frame_encoders_match_v2_vectors() {
    assert_eq!(crc8(b"123456789"), 0xf4);
    assert_eq!(crc16(b"123456789"), 0xbb3d);
    assert_eq!(
        build_inner(0x21, 0x35, 0xfe, 0x15, &[0x55, 0x77], 0x1234_5678, 3),
        hex::<22>("aa030200f40d78563412000021350101fe155577f4e9")
    );
    let old = build_inner(0x21, 0x35, 0xfe, 0x15, &[0x55, 0x77], 0x1234_5678, 2);
    assert_eq!(old, hex::<20>("aa0202009f0d7856341200002135fe1555775267"));
    assert_eq!(parse_inner(&old).unwrap().command, (0xfe, 0x15));
    assert_eq!(
        build_outer(1, &[0x55, 0x77]),
        hex::<10>("5a5a1001040055773e50")
    );
}

#[test]
fn ble_inner_crc_xor_and_raw_payload() {
    let mut data = Vec::new();
    float_field(&mut data, 3, 123.0);
    let ciphertext: Vec<_> = data.iter().map(|byte| byte ^ 42).collect();
    let packet = build_inner(2, 1, 254, 21, &ciphertext, 42, 0x13);
    let inner = parse_inner(&packet).unwrap();
    assert_eq!(inner.payload, data);
    assert_eq!(parse_inner_no_xor(&packet).unwrap().payload, ciphertext);
    assert_eq!(
        decode_ble_payload(inner.command.0, inner.command.1, &inner.payload).unwrap()
            ["pow_in_sum_w"],
        123.0
    );
    let mut bad = packet.clone();
    bad[8] ^= 1;
    assert!(parse_inner(&bad).is_none());
    let mut bad = packet;
    bad[4] ^= 1;
    let end = bad.len() - 2;
    let crc = crc16(&bad[..end]);
    bad[end..].copy_from_slice(&crc.to_le_bytes());
    assert!(parse_inner(&bad).is_none());
}

#[test]
fn frame_buffer_handles_every_split_and_noise() {
    let a = build_outer(1, &[1, 2, 3, 4]);
    let b = build_inner(2, 1, 254, 21, &[], 1, 3);
    let mut both = vec![0, 1, 2, 0x5a];
    both.extend_from_slice(&a);
    both.extend_from_slice(&b);
    for split in 0..=both.len() {
        let mut buffer = FrameBuffer::default();
        let mut frames = buffer.feed(&both[..split]);
        frames.extend(buffer.feed(&both[split..]));
        assert_eq!(frames.len(), 2, "split {split}");
        assert_eq!(
            frames[0],
            Frame::Encrypted {
                frame_type: 1,
                payload: vec![1, 2, 3, 4]
            }
        );
        assert_eq!(frames[1], Frame::Inner(parse_inner(&b).unwrap()));
    }
    let mut buffer = FrameBuffer::default();
    let mut bad = a;
    bad[6] ^= 1;
    bad.extend(b);
    assert_eq!(buffer.feed(&bad).len(), 1);
    assert_eq!(buffer.rejected, 1);

    let payload = vec![0x5a; 65_533];
    let mut large = vec![0; 66_000];
    large.extend(build_outer(0, &payload));
    assert_eq!(
        buffer.feed(&large),
        vec![Frame::Encrypted {
            frame_type: 0,
            payload
        }]
    );
}

#[test]
fn secp160r1_matches_python_public_keys_and_shared_secret() {
    let a = KeyPair::from_private_bytes(&hex("123456789abcdef123456789abcdef123456789a")).unwrap();
    let b = KeyPair::from_private_bytes(&hex("fedcba9876543210fedcba9876543210fedcba98")).unwrap();
    assert_eq!(
        *a.public_bytes(),
        hex::<40>(concat!(
            "7ea734d2e3493b4e1b9f41ca500c742490a0db76",
            "99bdd6edff8c9dd030d7c793328abb7fa507654b"
        ))
    );
    assert_eq!(
        *b.public_bytes(),
        hex::<40>(concat!(
            "59387ed7cb06a8b888459585789e7b8d4435d744",
            "b339b93ca73f1889f6e206ec067c45f1a30e867e"
        ))
    );
    let expected = hex("3ae025f87861a48026ea8d7343f0d757b0807608");
    assert_eq!(a.shared_secret(b.public_bytes()).unwrap(), expected);
    assert_eq!(b.shared_secret(a.public_bytes()).unwrap(), expected);
    let largest = KeyPair::from_private_bytes(&[0xff; 20]).unwrap();
    assert_eq!(
        *largest.public_bytes(),
        hex::<40>(concat!(
            "6c3376c8f0775ace58d29e87021f050d40f6dc02",
            "8ababf06fe9a60f3b2bb5d5b82805de8f198a9e6"
        ))
    );
    assert!(KeyPair::from_private_bytes(&[0; 20]).is_err());

    let mut invalid = *b.public_bytes();
    invalid[39] ^= 1;
    assert_eq!(
        a.shared_secret(&invalid),
        Err(CryptoError::InvalidPublicKey)
    );
    assert_eq!(
        a.shared_secret(&[0xff; 40]),
        Err(CryptoError::InvalidPublicKey)
    );
}

#[test]
fn embedded_keydata_and_session_key_match_python() {
    let keydata = embedded_keydata().unwrap();
    assert_eq!(keydata.len(), 65_280);
    let srand = std::array::from_fn(|index| index as u8);
    assert_eq!(
        derive_session_key(keydata, [0x17, 0x32], &srand).unwrap(),
        hex("95aa2281720863e16ffc21b781c53ca5")
    );
    let position = 0x17 * 16 + (0x32 - 1) * 256;
    assert!(derive_session_key(&keydata[..position + 16], [0x17, 0x32], &srand).is_ok());
    assert_eq!(
        derive_session_key(&keydata[..position + 15], [0x17, 0x32], &srand),
        Err(CryptoError::SeedOutOfBounds)
    );
    assert_eq!(
        derive_session_key(keydata, [0, 0], &srand),
        Err(CryptoError::SeedOutOfBounds)
    );
}

#[test]
fn cbc_matches_python_and_tolerates_partial_blocks_and_invalid_padding() {
    let data: [u8; 16] = std::array::from_fn(|index| index as u8);
    let iv = [0; 16];
    let ciphertext = encrypt_aes_cbc(&data, &data, &iv);
    assert_eq!(
        ciphertext,
        hex::<32>("0a940bb5416ef045f1c39458c653ea5ad172ce43bf147f4dffa206c1d372ddca")
    );
    let mut trailing = ciphertext.clone();
    trailing.extend([0xff; 3]);
    assert_eq!(decrypt_aes_cbc(&trailing, &data, &iv), data);
    // The first block decrypts to 00..0f and has no valid padding suffix.
    assert_eq!(decrypt_aes_cbc(&ciphertext[..16], &data, &iv), data);
    assert!(decrypt_aes_cbc(&ciphertext[..15], &data, &iv).is_empty());
    let empty = encrypt_aes_cbc(&[], &data, &iv);
    assert_eq!(empty.len(), 16);
    assert!(decrypt_aes_cbc(&empty, &data, &iv).is_empty());
}

fn outer(packet: &[u8]) -> (u8, Vec<u8>) {
    let frames = FrameBuffer::default().feed(packet);
    let [Frame::Encrypted {
        frame_type,
        payload,
    }] = frames.as_slice()
    else {
        panic!("expected exactly one outer frame");
    };
    (*frame_type, payload.clone())
}

fn send(action: HandshakeAction) -> OutgoingPacket {
    let HandshakeAction::Send(packet) = action else {
        panic!("expected a handshake write");
    };
    packet
}

#[test]
fn simulated_ble_handshake_authenticates_syncs_and_decrypts_telemetry() {
    let client =
        KeyPair::from_private_bytes(&hex("123456789abcdef123456789abcdef123456789a")).unwrap();
    let device =
        KeyPair::from_private_bytes(&hex("fedcba9876543210fedcba9876543210fedcba98")).unwrap();
    let (mut handshake, hello) = BleHandshake::start_with_keypair("123", "TESTSN", client);
    assert!(!hello.write_with_response);
    let (frame_type, hello) = outer(&hello.data);
    assert_eq!(frame_type, FRAME_TYPE_COMMAND);
    assert_eq!(hello.len(), 42);
    assert_eq!(&hello[..2], &[0x01, 0x00]);

    let secret = device.shared_secret(&hello[2..]).unwrap();
    let provisional_key: [u8; 16] = secret[..16].try_into().unwrap();
    let iv: [u8; 16] = Md5::digest(secret).into();
    let mut peer = vec![1, 0, 3];
    peer.extend_from_slice(device.public_bytes());
    let now = 1_700_000_000;
    assert!(matches!(
        handshake.on_outer_frame(FRAME_TYPE_COMMAND, &peer, now),
        Err(CryptoError::UnsupportedCurve)
    ));
    peer[2] = 0;
    let (ty, peer) = outer(&build_outer(FRAME_TYPE_COMMAND, &peer));
    let request = send(handshake.on_outer_frame(ty, &peer, now).unwrap());
    assert!(!request.write_with_response);
    assert_eq!(outer(&request.data), (FRAME_TYPE_COMMAND, vec![0x02]));

    assert!(matches!(
        handshake.on_outer_frame(FRAME_TYPE_COMMAND, &[0x02], now),
        Err(CryptoError::InvalidSessionReply)
    ));
    let srand: [u8; 16] = std::array::from_fn(|index| index as u8);
    let seed = [0x17, 0x32];
    let plain = [&srand[..], &seed[..]].concat();
    let mut reply = vec![0x02];
    reply.extend(encrypt_aes_cbc(&plain, &provisional_key, &iv));
    let (ty, reply) = outer(&build_outer(FRAME_TYPE_COMMAND, &reply));
    let auth = send(handshake.on_outer_frame(ty, &reply, now).unwrap());
    assert!(auth.write_with_response);
    let (ty, auth) = outer(&auth.data);
    assert_eq!(ty, FRAME_TYPE_PROTOCOL);
    let key = hex("95aa2281720863e16ffc21b781c53ca5");
    let auth = parse_inner_no_xor(&decrypt_aes_cbc(&auth, &key, &iv)).unwrap();
    assert_eq!(
        (auth.src, auth.dst, auth.command, auth.seq, auth.version),
        (0x21, 0x35, (0x35, 0x86), 1, 3)
    );
    assert_eq!(auth.payload.as_slice(), b"39FDFA66FE60B18B8A31C53315EB0AB8");
    assert_eq!(auth.payload, auth_payload("123", "TESTSN"));

    let response = |src, dst, cmd_set, cmd_id, code| {
        // Some auth replies use v0x13 without the telemetry XOR.
        let reply = build_inner(src, dst, cmd_set, cmd_id, &[code], 9, 0x13);
        outer(&build_outer(
            FRAME_TYPE_PROTOCOL,
            &encrypt_aes_cbc(&reply, &key, &iv),
        ))
    };
    for (src, dst, cmd_set, cmd_id) in [
        (0x35, 0x21, 0xfe, 0x15),
        (0x35, 0x21, 0x35, 0x85),
        (0x21, 0x21, 0x35, 0x86),
        (0x35, 0x35, 0x35, 0x86),
    ] {
        let (ty, unrelated) = response(src, dst, cmd_set, cmd_id, 0);
        assert!(matches!(
            handshake.on_outer_frame(ty, &unrelated, now),
            Err(CryptoError::InvalidAuthReply)
        ));
    }
    let (ty, denied) = response(0x35, 0x21, 0x35, 0x86, 7);
    assert!(matches!(
        handshake.on_outer_frame(ty, &denied, now),
        Err(CryptoError::AuthRejected)
    ));
    let (ty, authorized) = response(0x35, 0x21, 0x35, 0x86, 0);
    let HandshakeAction::Authenticated {
        session,
        time_sync_packet,
    } = handshake.on_outer_frame(ty, &authorized, now).unwrap()
    else {
        panic!("expected successful authentication");
    };
    assert!(time_sync_packet.write_with_response);
    let (ty, data) = outer(&time_sync_packet.data);
    assert_eq!(ty, FRAME_TYPE_PROTOCOL);
    let sync = parse_inner_no_xor(&decrypt_aes_cbc(&data, &key, &iv)).unwrap();
    assert_eq!(
        (sync.src, sync.dst, sync.command, sync.seq, sync.version),
        (0x21, 0x35, (0x01, 0x52), 2, 3)
    );
    assert_eq!(sync.payload, [0x08, 0x80, 0xe2, 0xcf, 0xaa, 0x06]);
    assert_eq!(build_time_sync_payload(0), [8, 0]);
    let mut max_time = vec![8];
    max_time.extend([0xff; 9]);
    max_time.push(1);
    assert_eq!(build_time_sync_payload(u64::MAX), max_time);
    assert!(matches!(
        handshake.on_outer_frame(ty, &authorized, now),
        Err(CryptoError::HandshakeComplete)
    ));

    let mut telemetry = Vec::new();
    float_field(&mut telemetry, 242, 77.0);
    let xor: Vec<_> = telemetry.iter().map(|byte| byte ^ 0x25).collect();
    let telemetry = build_inner(0x35, 0x21, 0xfe, 0x15, &xor, 0x125, 0x13);
    let wire = build_outer(FRAME_TYPE_PROTOCOL, &encrypt_aes_cbc(&telemetry, &key, &iv));
    let (_, payload) = outer(&wire);
    assert_eq!(session.encrypt_inner(&telemetry), wire);
    let inner = session.decrypt_telemetry_frame(&payload).unwrap();
    assert_eq!(inner.command, (0xfe, 0x15));
    assert_eq!(
        decode_ble_payload(inner.command.0, inner.command.1, &inner.payload).unwrap()
            ["bms_batt_soc"],
        77.0
    );
}

#[test]
fn openapi_signature_matches_python() {
    let params = BTreeMap::from([
        ("z".into(), "+/=".into()),
        ("a".into(), "x y".into()),
        ("sn".into(), "TEST".into()),
    ]);
    let signed = sign_request("access", "secret", &params, 123_456, 1_700_000_000_123);
    assert_eq!(signed.access_key, "access");
    assert_eq!(signed.nonce, "123456");
    assert_eq!(signed.timestamp_ms, "1700000000123");
    assert_eq!(signed.query, "a=x y&sn=TEST&z=+/=");
    assert_eq!(
        signed.sign,
        "909041e8174d4be30b4ecb68b34aa31a9fc171d44900737ef964a3949489582e"
    );
    let signed = sign_request(
        "access",
        "secret",
        &BTreeMap::new(),
        123_456,
        1_700_000_000_123,
    );
    assert!(signed.query.is_empty());
    assert_eq!(
        signed.sign,
        "f52aa6166ef09d2f128e200488cbd75e4cad557f3315ec4bbdc1fd4700d1251b"
    );
}

#[test]
fn openapi_validates_envelopes_and_flattens_quota_paths() {
    for payload in [
        br#"{}"#.as_slice(),
        br#"{"code":null}"#,
        br#"{"code":"0","message":""}"#,
        br#"{"code":"None","message":"success"}"#,
        br#"{"code":0,"message":"SUCCESS","data":[1]}"#,
    ] {
        assert!(parse_openapi_envelope(payload).is_ok());
    }
    for payload in [
        br#"[]"#.as_slice(),
        br#"{"code":200}"#,
        br#"{"code":false}"#,
        br#"{"message":"failed"}"#,
    ] {
        assert!(parse_openapi_envelope(payload).is_err());
    }
    let response = parse_openapi_envelope(
        br#"{"code":"0","data":{"device":{"pd":{"watts":25,"volts":"220",
        "flag":true,"bad":"NaN","array":[1]}},"pd.watts":30}}"#,
    )
    .unwrap();
    let raw = flatten_quota(&response["data"]);
    assert_eq!(raw.len(), 4);
    assert_eq!(raw["device.pd.watts"], 25.0);
    assert_eq!(raw["pd.watts"], 30.0);
    assert_eq!(raw["device.pd.volts"], 220.0);
    assert_eq!(raw["pd.volts"], 220.0);
    assert!(flatten_quota(&json!([1, 2])).is_empty());
}

#[test]
fn app_login_envelopes_certification_and_topics() {
    let email = build_login_body(" sample@example.invalid ", "test", "86").unwrap();
    assert_eq!(
        email,
        json!({"email":"sample@example.invalid","password":"dGVzdA==","scene":"IOT_APP","userType":"ECOFLOW"})
    );
    let phone = build_login_body("+86 13800000000", "test", "+86").unwrap();
    assert_eq!(phone["phone"], "13800000000");
    assert_eq!(phone["areaCode"], "86");
    assert!(phone.get("email").is_none());
    assert!(build_login_body("123", "test", "+86").is_err());
    assert!(build_login_body("1234567890", "", "+86").is_err());

    assert_eq!(resolve_app_host("86", None).unwrap(), "api-cn.ecoflow.com");
    assert_eq!(resolve_app_host("1", None).unwrap(), "api.ecoflow.com");
    assert_eq!(
        resolve_app_host("86", Some("api-e.ecoflow.com")).unwrap(),
        "api-e.ecoflow.com"
    );
    assert_eq!(
        resolve_app_host("86", Some("api-a.ecoflow.com")).unwrap(),
        "api-a.ecoflow.com"
    );
    assert!(resolve_app_host("86", Some("example.invalid")).is_err());
    assert!(valid_identifier("TEST-123_abc"));
    assert!(!valid_identifier("device/#"));

    assert_eq!(
        parse_envelope(br#"{"code":0,"message":"success","data":{"token":"test"}}"#).unwrap(),
        json!({"token":"test"})
    );
    assert!(parse_envelope(br#"{"code":200,"message":"","data":{}}"#).is_ok());
    assert!(parse_envelope(br#"{"code":8513,"data":{}}"#).is_err());
    assert!(parse_envelope(br#"{"code":0,"data":null}"#).is_err());
    assert!(parse_envelope(br#"{"code":0,"message":"failed","data":{}}"#).is_err());

    let mut cert = json!({"url":"mqtt.example.invalid","port":"8883","certificateAccount":"dummy","certificatePassword":"dummy"});
    let credentials = parse_mqtt_credentials(&cert, "123".into()).unwrap();
    assert_eq!(credentials.port, 8_883);
    assert_eq!(credentials.broker, "mqtt.example.invalid");
    assert_eq!(credentials.user_id, "123");
    assert_eq!(credentials.username, "dummy");
    assert_eq!(credentials.password, "dummy");
    for port in [json!(0), json!(1883), json!(65536), json!("invalid")] {
        cert["port"] = port;
        assert!(parse_mqtt_credentials(&cert, "123".into()).is_err());
    }
    cert["port"] = json!(8_883);
    for broker in [
        "mqtt://example.invalid",
        "mqtt..example.invalid",
        "-bad.example.invalid",
        "broker:8883",
        "",
    ] {
        cert["url"] = json!(broker);
        assert!(parse_mqtt_credentials(&cert, "123".into()).is_err());
    }

    let topics = AppTopics::new("123", "TEST");
    assert_eq!(topics.property, "/app/device/property/TEST");
    assert_eq!(topics.get, "/app/123/TEST/thing/property/get");
    assert_eq!(topics.reply, "/app/123/TEST/thing/property/get_reply");
    assert!(topics.accepts(&topics.property));
    assert!(topics.accepts(&topics.reply));
    assert!(!topics.accepts(&topics.get));
    assert!(!topics.accepts("/app/device/property/OTHER"));
}

#[test]
fn openapi_dotted_quota_projects_into_timestamped_metrics() {
    let raw = flatten_quota(&json!({
        "bms_bmsStatus": {"soc": 65, "temp": 26, "vol": 13.5},
        "inv": {"inputWatts": 11, "acInVol": 230},
        "pd": {"wattsInSum": 20, "chgDsgState": 2, "wattsOutSum": 7, "remainTime": 90},
        "mppt.inWatts": 9,
        "bms_emsStatus": {"maxChargeSoc": 95, "minDsgSoc": 5}
    }));
    let mut cache = TelemetryCache::default();
    cache.merge(raw, 100);
    let m = cache.snapshot(101, 1);
    for (datum, value) in [
        (m.soc, 65.0),
        (m.ac_power, 11.0),
        (m.total_power, 20.0),
        (m.output, 7.0),
        (m.voltage, 230.0),
        (m.remain_min, 90.0),
        (m.temp_c, 26.0),
        (m.batt_vol, 13.5),
        (m.solar, 9.0),
        (m.ceiling, 95.0),
        (m.floor, 5.0),
    ] {
        assert_eq!(datum.map(|d| (d.value, d.at_ms)), Some((value, 100)));
    }
    assert_eq!(m.charge.unwrap().value, Charge::Charging);
    assert!(cache.snapshot(102, 1).latest().is_none());
}

#[test]
fn bms_heartbeat_temp_aliases_project_into_metrics() {
    let mut cache = TelemetryCache::default();
    let mut raw = river3_protocol::RawMetrics::new();
    raw.insert("max_cell_temp".to_owned(), 36.0);
    raw.insert("temp".to_owned(), 34.0);
    raw.insert("soc".to_owned(), 98.0);
    cache.merge(raw, 50);
    let m = cache.snapshot(55, 100);
    assert_eq!(m.temp_c.map(|d| d.value), Some(36.0));

    let mut fallback = TelemetryCache::default();
    let mut raw2 = river3_protocol::RawMetrics::new();
    raw2.insert("temp".to_owned(), 33.0);
    fallback.merge(raw2, 50);
    assert_eq!(
        fallback.snapshot(55, 100).temp_c.map(|d| d.value),
        Some(33.0)
    );
}
