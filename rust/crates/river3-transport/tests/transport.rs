use std::{
    net::{Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use river3_core::{grid::Datum, monitor::Source};
use river3_protocol::app_auth::AppTopics;
use river3_storage::config::{Config, ExtraDeviceConfig};
use river3_transport::{
    app_mqtt::decode_app_publish,
    ble::{is_ecoflow_ble_name, sort_scanned_devices, BleSource, ScannedBleDevice},
    heartbeat::{send_heartbeat_loop, HeartbeatListener},
    local_ups::project_power_status,
    supervisor::{resolve_source, SourceSupervisor},
    Provenance,
};
use tokio::{net::UdpSocket, sync::watch, time};

async fn listener(senders: Option<Vec<std::net::IpAddr>>, token: &str) -> HeartbeatListener {
    HeartbeatListener::bind_addr(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Duration::from_secs(1),
        senders,
        Some(token.to_owned()),
    )
    .await
    .unwrap()
}

async fn wait_for_packets(listener: &mut HeartbeatListener, count: u64, now: Instant) {
    time::timeout(Duration::from_secs(2), async {
        while listener.received + listener.rejected < count {
            listener.poll(now, 10).unwrap();
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn heartbeat_authenticates_loopback_and_reports_timeout() {
    let mut listener = listener(Some(vec![Ipv4Addr::LOCALHOST.into()]), "市電🔋").await;
    let now = Instant::now();
    assert_eq!(listener.online(now), None);
    assert!(listener.standalone_metrics(now, 0).ac_line.is_none());
    let target = listener.local_addr().unwrap();

    for (token, accepted) in [("市電⚡", false), ("市電🔋", true)] {
        let (stop, stopped) = watch::channel(false);
        let sender = tokio::spawn(send_heartbeat_loop(
            target,
            Some(token),
            Duration::from_secs(60),
            Duration::from_secs(10),
            stopped,
        ));
        wait_for_packets(&mut listener, if accepted { 2 } else { 1 }, now).await;
        stop.send(true).unwrap();
        assert_eq!(sender.await.unwrap().unwrap(), 1);
        assert_eq!(listener.received, u64::from(accepted));
        assert_eq!(listener.rejected, 1);
    }

    let seen = listener.last_seen.unwrap();
    assert_eq!(listener.online(seen), Some(true));
    assert!(listener.is_auxiliary_online(now));
    assert_eq!(
        listener.standalone_metrics(now, 500).ac_line,
        Some(Datum {
            value: true,
            at_ms: listener.last_packet_ms.unwrap()
        }),
    );
    let threshold = seen + Duration::from_secs(1);
    assert_eq!(listener.online(threshold), Some(true));
    let timed_out = threshold + Duration::from_millis(1);
    assert_eq!(listener.online(timed_out), Some(false));
    assert!(!listener.is_auxiliary_online(timed_out));
    assert_eq!(
        listener.standalone_metrics(timed_out, 1010).ac_line,
        Some(Datum {
            value: false,
            at_ms: 1010
        }),
    );
}

#[tokio::test]
async fn heartbeat_rejects_wrong_sender_malformed_and_oversized_packets() {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut restricted = listener(Some(vec![Ipv4Addr::new(192, 0, 2, 1).into()]), "token").await;
    socket
        .send_to(b"hb token", restricted.local_addr().unwrap())
        .await
        .unwrap();
    let now = Instant::now();
    wait_for_packets(&mut restricted, 1, now).await;
    assert_eq!(restricted.rejected, 1);
    assert_eq!(restricted.online(now), None);

    let mut unrestricted = listener(None, "token").await;
    let target = unrestricted.local_addr().unwrap();
    let mut oversized = b"hb token ".to_vec();
    oversized.resize(513, b' ');
    for packet in [b"not-hb token".as_slice(), b"hb", b"hb \xff", &oversized] {
        socket.send_to(packet, target).await.unwrap();
    }
    socket.send_to(b"hb token", target).await.unwrap();
    wait_for_packets(&mut unrestricted, 5, now).await;
    assert_eq!(unrestricted.rejected, 4);
    assert_eq!(unrestricted.received, 1);
}

#[test]
fn local_ups_projects_valid_flags_and_ignores_unknown_values() {
    for (line, online) in [(0, false), (1, true)] {
        let (metrics, raw) = project_power_status(line, 0, 100, 60, 7);
        assert_eq!(
            metrics.ac_line,
            Some(Datum {
                value: online,
                at_ms: 7
            })
        );
        assert_eq!(
            metrics.soc,
            Some(Datum {
                value: 100.0,
                at_ms: 7
            })
        );
        assert_eq!(raw.get("local_ac_line"), Some(&f64::from(line)));
        assert_eq!(raw.get("local_battery_percent"), Some(&100.0));
    }
    for (line, flag) in [(0, 255), (1, 0x80), (1, 0x88), (2, 0), (255, 0)] {
        let (metrics, raw) = project_power_status(line, flag, 50, 60, 7);
        assert!(metrics.latest().is_none());
        assert!(raw.is_empty());
    }
    for percent in [101, 255] {
        let (metrics, raw) = project_power_status(1, 0, percent, 60, 7);
        assert!(metrics.soc.is_none());
        assert!(!raw.contains_key("local_battery_percent"));
    }
}

#[test]
fn local_ups_remain_minutes_are_truncated_and_range_checked() {
    for (seconds, expected) in [
        (0, None),
        (59, None),
        (60, Some(1.0)),
        (119, Some(1.0)),
        (1439 * 60 + 59, Some(1439.0)),
        (1440 * 60, None),
        (u32::MAX, None),
    ] {
        let (metrics, raw) = project_power_status(0, 0, 50, seconds, 7);
        assert_eq!(
            metrics.remain_min,
            expected.map(|value| Datum { value, at_ms: 7 })
        );
        assert_eq!(raw.get("local_battery_minutes").copied(), expected);
    }
}

#[test]
fn ble_scan_prioritizes_ecoflow_then_signal_strength() {
    let device = |name: &str, rssi| ScannedBleDevice {
        name: name.to_owned(),
        address: String::new(),
        rssi,
        is_ecoflow: is_ecoflow_ble_name(name),
    };
    let mut devices = [
        device("headphones", Some(-8)),
        device("dElTa Max", None),
        device("EcoFlow Power", Some(-90)),
        device("river 3", Some(-40)),
        device("eF-R3", Some(i16::MIN)),
        device("keyboard", None),
    ];
    sort_scanned_devices(&mut devices);
    assert_eq!(
        devices.each_ref().map(|device| device.name.as_str()),
        [
            "river 3",
            "EcoFlow Power",
            "eF-R3",
            "dElTa Max",
            "headphones",
            "keyboard"
        ],
    );
    assert!(!is_ecoflow_ble_name(""));
}

#[test]
fn auto_source_resolution_and_explicit_overrides() {
    let mut cfg = Config::default();
    assert!(resolve_source(&cfg).is_err());
    cfg.ecoflow.access_key = "key".into();
    cfg.ecoflow.secret_key = "secret".into();
    assert_eq!(resolve_source(&cfg).unwrap(), Source::Public);
    cfg.ecoflow.app_email = "user@example.com".into();
    cfg.ecoflow.app_password = "password".into();
    assert_eq!(resolve_source(&cfg).unwrap(), Source::App);
    cfg.ble.enabled = true;
    assert_eq!(resolve_source(&cfg).unwrap(), Source::App);
    cfg.ble.address = "00:11:22:33:44:55".into();
    assert_eq!(resolve_source(&cfg).unwrap(), Source::Ble);
    for source in [
        Source::Ble,
        Source::App,
        Source::Public,
        Source::Local,
        Source::Heartbeat,
    ] {
        cfg.ecoflow.source = source.label().into();
        assert_eq!(resolve_source(&cfg).unwrap(), source);
    }
    cfg.ecoflow.source = "invalid".into();
    assert!(resolve_source(&cfg).is_err());
}

#[tokio::test]
async fn heartbeat_expires_without_monitor_polling() {
    let timeout = Duration::from_millis(20);
    let mut listener =
        HeartbeatListener::bind_addr((Ipv4Addr::LOCALHOST, 0).into(), timeout, None, None)
            .await
            .unwrap();
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let before_send = Instant::now();
    sender
        .send_to(b"hb", listener.local_addr().unwrap())
        .await
        .unwrap();
    time::timeout(Duration::from_secs(2), async {
        while listener.received() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let receipt = listener
        .standalone_metrics(before_send, u64::MAX)
        .ac_line
        .unwrap();
    assert!(receipt.value);
    time::sleep(timeout + Duration::from_millis(5)).await;
    let now = Instant::now();
    listener.poll(now, u64::MAX).unwrap();
    assert_eq!(listener.online(now), Some(false));
    assert_eq!(listener.last_packet_ms, Some(receipt.at_ms));
    assert!(receipt.at_ms < u64::MAX);
}

#[test]
fn mqtt_json_quota_on_property_topic_has_live_provenance() {
    let topics = AppTopics::new("123", "TESTSN");
    let payload = br#"{"data":{"quotaMap":{"pd.soc":12}}}"#;
    for (topic, expected) in [
        (&topics.property, Provenance::LiveDevice),
        (&topics.reply, Provenance::QuotaReply),
    ] {
        let (raw, provenance) = decode_app_publish(&topics, topic, payload).unwrap();
        assert_eq!(provenance, expected);
        assert_eq!(raw["pd.soc"], 12.0);
    }
    assert!(decode_app_publish(&topics, &topics.get, payload).is_none());
}

#[tokio::test]
async fn ble_auto_uses_cached_id_without_app_credentials() {
    let dir = std::env::temp_dir().join(format!("river3-ble-{}", uuid::Uuid::new_v4()));
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let path = state.join("ble_user_id.txt");
    let mut cfg = Config::default();
    cfg.ecoflow.device_sn = "TESTSN".into();
    let start = |cfg: &Config| {
        BleSource::start_with_cache_dir(
            &cfg.ble,
            &cfg.ecoflow,
            Duration::from_secs(1),
            Instant::now(),
            &dir,
        )
    };
    assert!(start(&cfg).is_err());
    for invalid in ["auto", "123/456"] {
        std::fs::write(&path, invalid).unwrap();
        assert!(start(&cfg).is_err());
    }
    std::fs::write(&path, " 12345\n").unwrap();
    for value in ["", "auto"] {
        cfg.ble.user_id = value.into();
        start(&cfg).unwrap().stop().await;
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn reconfigure_preserves_working_listener_on_failure_and_commits_new_settings() {
    let origin = Instant::now();
    let mut cfg = Config::default();
    cfg.ecoflow.source = "heartbeat".into();
    let reserve = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    cfg.heartbeat.port = reserve.local_addr().unwrap().port();
    drop(reserve);
    cfg.heartbeat.token = "old".into();
    let target = (Ipv4Addr::LOCALHOST, cfg.heartbeat.port);
    let mut sources = SourceSupervisor::start(&cfg, origin).await.unwrap();
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();

    async fn generation(sources: &mut SourceSupervisor, origin: Instant) -> u64 {
        time::timeout(Duration::from_secs(2), async {
            loop {
                let now = river3_transport::monotonic_ms(origin);
                if let (Some(reading), _) = sources.read_primary(now, 30_000, false).await.unwrap()
                {
                    return reading.channel.generation;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }

    sender.send_to(b"hb old", target).await.unwrap();
    let first = generation(&mut sources, origin).await;
    assert!(!sources.reconfigure(&cfg).await.unwrap());

    let mut invalid = cfg.clone();
    invalid.ecoflow.source = "public".into();
    invalid.heartbeat.enabled = true;
    invalid.heartbeat.token = "invalid".into();
    assert!(sources.reconfigure(&invalid).await.is_err());
    assert_eq!(sources.primary_source(), Source::Heartbeat);
    assert_eq!(generation(&mut sources, origin).await, first);

    let blocker = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
    invalid = cfg.clone();
    invalid.heartbeat.port = blocker.local_addr().unwrap().port();
    assert!(sources.reconfigure(&invalid).await.is_err());
    drop(blocker);
    assert_eq!(generation(&mut sources, origin).await, first);

    cfg.heartbeat.token = "new".into();
    assert!(sources.reconfigure(&cfg).await.unwrap());
    assert!(sources
        .read_primary(0, 30_000, false)
        .await
        .unwrap()
        .0
        .is_none());
    sender.send_to(b"hb new", target).await.unwrap();
    assert!(generation(&mut sources, origin).await > first);

    cfg.devices.push(ExtraDeviceConfig {
        name: "spare".into(),
        source: "app".into(),
        sn: "EXTRA".into(),
    });
    assert!(!sources.reconfigure(&cfg).await.unwrap());
    let worker = &mut sources.extra_devices()[0];
    assert_eq!(worker.name(), "spare");
    assert!(worker.read_cached(0, 30_000).is_none());
    assert!(worker.poll(0, 30_000).await.unwrap().is_none());
    cfg.ecoflow.source = "local".into();
    assert!(sources.reconfigure(&cfg).await.unwrap());
    assert_eq!(sources.primary_source(), Source::Local);
    sources.stop_all().await;
}
