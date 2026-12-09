use river3_core::alerts::{Notice, NoticeKind, NoticeLevel};
#[cfg(not(windows))]
use river3_notify::show_windows_toast;
use river3_notify::{
    classify_http_status, sanitize_url_scheme, send_test_notify_with_backend, validate_receipt,
    BoxFuture, ChannelResult, DeliveryBackend, DeliveryOutcome, DispatcherConfig,
    HttpChannelSender, NotificationDispatcher,
};
use river3_storage::config::PushConfig;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

fn make_notice(scope: &str, kind: NoticeKind, title: &str, body: &str, urgent: bool) -> Notice {
    let level = match kind {
        NoticeKind::Outage | NoticeKind::Shutdown => NoticeLevel::Error,
        NoticeKind::LowBattery | NoticeKind::Offline => NoticeLevel::Warning,
        NoticeKind::Recovery => NoticeLevel::Success,
        _ => NoticeLevel::Info,
    };
    Notice {
        scope: scope.to_string(),
        kind,
        level,
        title: title.to_string(),
        body: body.to_string(),
        urgent,
    }
}

#[derive(Clone)]
struct RecordedCall {
    channel: String,
    scope: String,
    kind: NoticeKind,
    title: String,
}

struct MockBackend {
    outcomes: Mutex<HashMap<String, Vec<ChannelResult>>>,
    calls: Mutex<Vec<RecordedCall>>,
    gate: Option<Arc<Semaphore>>,
    in_flight: Option<Arc<Semaphore>>,
}

impl MockBackend {
    fn new() -> Self {
        Self {
            outcomes: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
            gate: None,
            in_flight: None,
        }
    }

    fn set_sequence(&self, channel: &str, seq: Vec<ChannelResult>) {
        self.outcomes
            .lock()
            .unwrap()
            .insert(channel.to_string(), seq);
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl DeliveryBackend for MockBackend {
    fn send_channel<'a>(
        &'a self,
        _cfg: &'a PushConfig,
        channel: &'a str,
        notice: &'a Notice,
    ) -> BoxFuture<'a, ChannelResult> {
        Box::pin(async move {
            if let Some(in_flight) = &self.in_flight {
                in_flight.add_permits(1);
            }
            if let Some(gate) = &self.gate {
                let permit = gate.acquire().await.unwrap();
                permit.forget();
            }
            self.calls.lock().unwrap().push(RecordedCall {
                channel: channel.to_string(),
                scope: notice.scope.clone(),
                kind: notice.kind,
                title: notice.title.clone(),
            });
            let mut map = self.outcomes.lock().unwrap();
            if let Some(seq) = map.get_mut(channel) {
                if seq.len() > 1 {
                    return seq.remove(0);
                } else if let Some(last) = seq.first() {
                    return last.clone();
                }
            }
            ChannelResult::ok(channel, "ok")
        })
    }
}

async fn wait_until<F: Fn() -> bool>(cond: F, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not met within {timeout:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn spawn_mock_http_server(
    responses: Vec<(u16, &'static str)>,
) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded);
    tokio::spawn(async move {
        for (status, resp_body) in responses {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            let first_line = raw.lines().next().unwrap_or_default().to_string();
            let body = raw
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.to_string())
                .unwrap_or_default();
            recorded_bg.lock().unwrap().push((first_line, body));

            let reply = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), recorded)
}

#[test]
fn receipt_validation_all_channels() {
    // WeCom & DingTalk
    for ch in ["wecom", "dingtalk"] {
        assert_eq!(
            validate_receipt(ch, r#"{"errcode":0,"errmsg":"ok"}"#).0,
            DeliveryOutcome::Ok
        );
        assert_eq!(
            validate_receipt(ch, r#"{"errcode":93000,"errmsg":"bad"}"#).0,
            DeliveryOutcome::FailedTerminal
        );
        assert_eq!(
            validate_receipt(ch, r#"{"errmsg":"ok"}"#).0,
            DeliveryOutcome::FailedTerminal
        );
    }

    // Feishu (modern `code` and legacy `StatusCode`)
    assert_eq!(
        validate_receipt("feishu", r#"{"code":0,"msg":"success"}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("feishu", r#"{"StatusCode":0}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("feishu", r#"{"code":19024}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("feishu", r#"{"StatusCode":1}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("feishu", r#"{}"#).0,
        DeliveryOutcome::FailedTerminal
    );

    // ServerChan (nested data.errno)
    assert_eq!(
        validate_receipt("serverchan", r#"{"code":0,"data":{"errno":0}}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("serverchan", r#"{"code":0,"data":{"errno":1024}}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("serverchan", r#"{"code":0,"data":{"errno":"bad"}}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("serverchan", r#"{"code":0}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("serverchan", r#"{"code":40001}"#).0,
        DeliveryOutcome::FailedTerminal
    );

    // PushPlus & Bark
    for ch in ["pushplus", "bark"] {
        assert_eq!(
            validate_receipt(ch, r#"{"code":200,"msg":"ok"}"#).0,
            DeliveryOutcome::Ok
        );
        assert_eq!(
            validate_receipt(ch, r#"{"code":999}"#).0,
            DeliveryOutcome::FailedTerminal
        );
    }

    // ntfy
    assert_eq!(
        validate_receipt("ntfy", r#"{"event":"message","id":"m1","topic":"ups"}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("ntfy", r#"{"event":"open","id":"m1","topic":"ups"}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("ntfy", r#"{"event":"message","id":"","topic":"ups"}"#).0,
        DeliveryOutcome::FailedTerminal
    );

    // Telegram
    assert_eq!(
        validate_receipt("telegram", r#"{"ok":true,"result":{"message_id":123}}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("telegram", r#"{"ok":false,"description":"unauthorized"}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("telegram", r#"{"ok":true,"result":{}}"#).0,
        DeliveryOutcome::FailedTerminal
    );

    // Generic webhook
    assert_eq!(validate_receipt("webhook", "").0, DeliveryOutcome::Ok);
    assert_eq!(validate_receipt("webhook", "{}").0, DeliveryOutcome::Ok);
    assert_eq!(
        validate_receipt("webhook", r#"{"code":202,"error":""}"#).0,
        DeliveryOutcome::Ok
    );
    assert_eq!(
        validate_receipt("webhook", r#"{"ok":false}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("webhook", r#"{"success":false}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("webhook", r#"{"error":"boom"}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("webhook", r#"{"status":"Failed"}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("webhook", r#"{"code":500}"#).0,
        DeliveryOutcome::FailedTerminal
    );
    assert_eq!(
        validate_receipt("webhook", "not-json").0,
        DeliveryOutcome::FailedTerminal
    );
}

#[test]
fn http_status_and_channel_result_semantics() {
    assert_eq!(
        classify_http_status(429).0,
        DeliveryOutcome::FailedRetryable
    );
    assert_eq!(
        classify_http_status(500).0,
        DeliveryOutcome::FailedRetryable
    );
    assert_eq!(
        classify_http_status(503).0,
        DeliveryOutcome::FailedRetryable
    );
    assert_eq!(classify_http_status(400).0, DeliveryOutcome::FailedTerminal);
    assert_eq!(classify_http_status(401).0, DeliveryOutcome::FailedTerminal);
    assert_eq!(classify_http_status(404).0, DeliveryOutcome::FailedTerminal);

    let ok = ChannelResult::ok("wecom", "accepted");
    assert!(ok.is_ok());
    assert!(!ok.should_retry());
    assert_eq!(ok.to_ipc().status, "ok");

    let ret = ChannelResult::retryable("wecom", "HTTP 503");
    assert!(!ret.is_ok());
    assert!(ret.should_retry());
    assert_eq!(ret.to_ipc().status, "failed_retryable");

    let term = ChannelResult::terminal("wecom", "HTTP 400");
    assert!(!term.is_ok());
    assert!(!term.should_retry());
    assert_eq!(term.to_ipc().status, "failed_terminal");

    let tout = ChannelResult::timeout("wecom", "timeout");
    assert!(!tout.is_ok());
    assert!(!tout.should_retry());
    assert_eq!(tout.to_ipc().status, "ambiguous_timeout");

    assert_eq!(
        sanitize_url_scheme("tgram://123456:SECRET/98765"),
        "tgram://***"
    );
    assert_eq!(sanitize_url_scheme("not-a-url"), "***");
}

#[cfg(not(windows))]
#[test]
fn windows_toast_errors_cleanly_on_non_windows() {
    assert!(show_windows_toast("title", "body").is_err());
}

#[tokio::test]
async fn http_sender_dingtalk_webhook_and_apprise_parity() {
    let (base_url, recorded) = spawn_mock_http_server(vec![
        (200, r#"{"errcode":0,"errmsg":"ok"}"#),
        (429, r#"{"error":"rate limited"}"#),
        (400, r#"{"error":"bad request"}"#),
        (200, r#"{"event":"message","id":"id1","topic":"ups"}"#),
    ])
    .await;

    let sender = HttpChannelSender::new();
    let mut cfg = PushConfig::default();
    cfg.dingtalk.webhook = format!("{base_url}/ding?access_token=SUPERSECRET");
    cfg.dingtalk.keyword = "  电源告警  ".into();
    cfg.webhook.url = format!("{base_url}/hook/SECRET_HOOK");
    cfg.apprise.urls = vec![
        format!(
            "ntfy://MY_NTFY_SECRET@{}/ups",
            base_url.trim_start_matches("http://")
        ),
        "discord://SECRET_ID/SECRET_TOKEN".into(),
    ];

    let notice = make_notice("dev1", NoticeKind::Outage, "市电中断", "SOC 80%", true);

    let r1 = sender.send_one(&cfg, "dingtalk", &notice).await;
    assert!(r1.is_ok(), "dingtalk failed: {:?}", r1);

    let r2 = sender.send_one(&cfg, "webhook", &notice).await;
    assert_eq!(r2.outcome, DeliveryOutcome::FailedRetryable);
    assert!(!r2.detail.contains("SECRET_HOOK"));

    let r3 = sender.send_one(&cfg, "webhook", &notice).await;
    assert_eq!(r3.outcome, DeliveryOutcome::FailedTerminal);
    assert!(!r3.detail.contains("SECRET_HOOK"));

    let r4 = sender.send_one(&cfg, "apprise", &notice).await;
    assert!(r4.is_ok(), "partial apprise should accept: {:?}", r4);
    assert!(!r4.detail.contains("MY_NTFY_SECRET"));
    assert!(!r4.detail.contains("SECRET_TOKEN"));

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    let ding_json: Value = serde_json::from_str(&reqs[0].1).unwrap();
    assert_eq!(
        ding_json["text"]["content"].as_str().unwrap(),
        "电源告警 市电中断\nSOC 80%"
    );
    let ntfy_json: Value = serde_json::from_str(&reqs[3].1).unwrap();
    assert_eq!(ntfy_json["topic"], "ups");
    assert_eq!(ntfy_json["title"], "市电中断");
    assert_eq!(ntfy_json["message"], "SOC 80%");
}

#[tokio::test]
async fn test_notify_helper_targets_specific_or_all_channels() {
    let backend = MockBackend::new();
    let cfg = PushConfig::default();
    let effective = vec!["console".to_string(), "wecom".to_string()];

    let rec_single = send_test_notify_with_backend(
        &backend,
        &cfg,
        &effective,
        Some("WeCom"),
        "Test Title",
        "Test Body",
    )
    .await;
    assert!(rec_single.success);
    assert_eq!(rec_single.results.len(), 1);
    assert_eq!(rec_single.results[0].channel, "wecom");

    let rec_all =
        send_test_notify_with_backend(&backend, &cfg, &effective, None, "Test Title", "Test Body")
            .await;
    assert_eq!(rec_all.results.len(), 2);
}

#[tokio::test]
async fn dispatcher_urgent_priority_and_eviction_at_capacity() {
    let gate = Arc::new(Semaphore::new(0));
    let in_flight = Arc::new(Semaphore::new(0));
    let backend = Arc::new(MockBackend {
        outcomes: Mutex::new(HashMap::new()),
        calls: Mutex::new(Vec::new()),
        gate: Some(Arc::clone(&gate)),
        in_flight: Some(Arc::clone(&in_flight)),
    });

    let cfg = DispatcherConfig {
        capacity: 2,
        urgent_reserve: 1,
        throttle_cooldown: Duration::ZERO,
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["console".into()],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        None,
    );

    // Job 1 starts executing and blocks on gate.
    assert!(disp.submit(make_notice(
        "d1",
        NoticeKind::Startup,
        "normal-1",
        "b1",
        false
    )));
    in_flight.acquire().await.unwrap().forget();

    // Job 2 fills capacity (1 in-flight + 1 queued = 2).
    assert!(disp.submit(make_notice(
        "d1",
        NoticeKind::Digest,
        "normal-2",
        "b2",
        false
    )));
    // Normal job 3 is rejected at capacity.
    assert!(!disp.submit(make_notice(
        "d1",
        NoticeKind::Startup,
        "normal-3",
        "b3",
        false
    )));
    // Urgent job evicts queued normal-2.
    assert!(disp.submit(make_notice(
        "d1",
        NoticeKind::Shutdown,
        "urgent-1",
        "u1",
        true
    )));
    // Second urgent job uses the +1 urgent reserve (now active = 3 == capacity + reserve).
    assert!(disp.submit(make_notice(
        "d1",
        NoticeKind::Outage,
        "urgent-2",
        "u2",
        true
    )));
    // Third urgent job exceeds capacity + urgent_reserve.
    assert!(!disp.submit(make_notice(
        "d1",
        NoticeKind::Outage,
        "urgent-3",
        "u3",
        true
    )));

    gate.add_permits(3);
    disp.shutdown(Duration::from_secs(2)).await;

    let titles: Vec<String> = backend.calls().into_iter().map(|c| c.title).collect();
    assert_eq!(titles, vec!["normal-1", "urgent-1", "urgent-2"]);
}

#[tokio::test]
async fn dispatcher_dedup_and_per_device_throttle() {
    let backend = Arc::new(MockBackend::new());
    let cfg = DispatcherConfig {
        throttle_cooldown: Duration::from_millis(120),
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["console".into()],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        None,
    );

    // Same scope+kind+title within cooldown -> throttled on second call even if body differs.
    assert!(disp.submit(make_notice(
        "devA",
        NoticeKind::LowBattery,
        "低电量",
        "30%",
        false
    )));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(disp.submit(make_notice(
        "devA",
        NoticeKind::LowBattery,
        "低电量",
        "29%",
        false
    )));

    // Different scope ("devB") with same kind+title -> NOT throttled (per-device scoped!).
    assert!(disp.submit(make_notice(
        "devB",
        NoticeKind::LowBattery,
        "低电量",
        "30%",
        false
    )));

    // Urgent bypasses throttle cooldown even for same scope+kind+title.
    assert!(disp.submit(make_notice(
        "devA",
        NoticeKind::LowBattery,
        "低电量",
        "10%",
        true
    )));

    // After cooldown expires, normal notice on devA goes through again.
    tokio::time::sleep(Duration::from_millis(130)).await;
    assert!(disp.submit(make_notice(
        "devA",
        NoticeKind::LowBattery,
        "低电量",
        "25%",
        false
    )));

    disp.shutdown(Duration::from_secs(2)).await;

    let calls = backend.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls.iter().filter(|c| c.scope == "devA").count(), 3);
    assert_eq!(calls.iter().filter(|c| c.scope == "devB").count(), 1);
}

#[tokio::test]
async fn dispatcher_retries_only_failed_retryable_channels() {
    let backend = Arc::new(MockBackend::new());
    backend.set_sequence("ok_ch", vec![ChannelResult::ok("ok_ch", "ok")]);
    backend.set_sequence(
        "retry_ch",
        vec![
            ChannelResult::retryable("retry_ch", "HTTP 503"),
            ChannelResult::retryable("retry_ch", "HTTP 429"),
            ChannelResult::ok("retry_ch", "ok"),
        ],
    );
    backend.set_sequence(
        "term_ch",
        vec![ChannelResult::terminal("term_ch", "HTTP 400")],
    );
    backend.set_sequence(
        "tout_ch",
        vec![ChannelResult::timeout("tout_ch", "timeout")],
    );

    let hook_count = Arc::new(AtomicUsize::new(0));
    let hook_count_clone = Arc::clone(&hook_count);
    let hook = Arc::new(move |_rec| {
        hook_count_clone.fetch_add(1, Ordering::SeqCst);
    });

    let cfg = DispatcherConfig {
        max_attempts: 3,
        retry_delay: Duration::from_millis(25),
        throttle_cooldown: Duration::ZERO,
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec![
            "ok_ch".into(),
            "retry_ch".into(),
            "term_ch".into(),
            "tout_ch".into(),
        ],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        Some(hook),
    );
    let mut rx = disp.subscribe_audits();

    assert!(disp.submit(make_notice(
        "dev1",
        NoticeKind::Outage,
        "Outage",
        "Body",
        false
    )));

    wait_until(|| disp.active_count() == 0, Duration::from_secs(2)).await;
    disp.shutdown(Duration::from_secs(1)).await;

    let calls = backend.calls();
    let count_for = |ch: &str| calls.iter().filter(|c| c.channel == ch).count();
    assert_eq!(count_for("ok_ch"), 1, "already-ok channel must not retry");
    assert_eq!(count_for("term_ch"), 1, "terminal failure must not retry");
    assert_eq!(count_for("tout_ch"), 1, "ambiguous timeout must not retry");
    assert_eq!(
        count_for("retry_ch"),
        3,
        "retryable channel should run 3 attempts"
    );

    let audits = disp.recent_audits();
    assert_eq!(audits.len(), 3);
    assert_eq!(hook_count.load(Ordering::SeqCst), 3);
    assert!(rx.try_recv().is_ok());
    assert!(rx.try_recv().is_ok());
    assert!(rx.try_recv().is_ok());
}

#[tokio::test]
async fn dispatcher_recovery_cancels_obsolete_retries_per_scope() {
    let backend = Arc::new(MockBackend::new());
    backend.set_sequence("wecom", vec![ChannelResult::retryable("wecom", "HTTP 503")]);

    let cfg = DispatcherConfig {
        max_attempts: 3,
        retry_delay: Duration::from_millis(120),
        throttle_cooldown: Duration::ZERO,
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["wecom".into()],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        None,
    );

    assert!(disp.submit(make_notice(
        "dev1",
        NoticeKind::Outage,
        "dev1 outage",
        "b",
        false
    )));
    assert!(disp.submit(make_notice(
        "dev1",
        NoticeKind::LowBattery,
        "dev1 low",
        "b",
        false
    )));
    assert!(disp.submit(make_notice(
        "dev2",
        NoticeKind::Outage,
        "dev2 outage",
        "b",
        false
    )));

    wait_until(|| backend.calls().len() == 3, Duration::from_secs(1)).await;

    // Recovery on dev1 cancels dev1 outage & low_battery retries, NOT dev2 outage retry.
    backend.set_sequence("wecom", vec![ChannelResult::ok("wecom", "ok")]);
    assert!(disp.submit(make_notice(
        "dev1",
        NoticeKind::Recovery,
        "dev1 recovered",
        "ok",
        false
    )));

    // Wait for dev1 recovery + dev2 outage attempt 2 to complete.
    wait_until(|| disp.active_count() == 0, Duration::from_secs(2)).await;
    disp.shutdown(Duration::from_secs(1)).await;

    let calls = backend.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.scope == "dev1" && c.kind == NoticeKind::Outage)
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.scope == "dev1" && c.kind == NoticeKind::LowBattery)
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.scope == "dev2" && c.kind == NoticeKind::Outage)
            .count(),
        2
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.scope == "dev1" && c.kind == NoticeKind::Recovery)
            .count(),
        1
    );
}

#[tokio::test]
async fn dispatcher_hot_config_update_and_graceful_shutdown() {
    let backend = Arc::new(MockBackend::new());
    backend.set_sequence("ch1", vec![ChannelResult::retryable("ch1", "HTTP 503")]);

    let cfg = DispatcherConfig {
        max_attempts: 3,
        retry_delay: Duration::from_millis(500),
        throttle_cooldown: Duration::ZERO,
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["ch1".into()],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        None,
    );

    assert!(disp.submit(make_notice("d1", NoticeKind::Outage, "first", "b", false)));
    wait_until(
        || backend.calls().len() == 1 && disp.pending_count() == 1,
        Duration::from_secs(1),
    )
    .await;

    // Hot config update switches channel to ch2 for new notices.
    disp.update_config(PushConfig::default(), vec!["ch2".into()]);
    assert!(disp.submit(make_notice("d1", NoticeKind::Startup, "second", "b", false)));

    // Shutdown immediately: drops queued retry of `first`, drains attempt-1 `second`.
    disp.shutdown(Duration::from_secs(1)).await;

    let calls = backend.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].channel, "ch1");
    assert_eq!(calls[0].title, "first");
    assert_eq!(calls[1].channel, "ch2");
    assert_eq!(calls[1].title, "second");
}

#[tokio::test]
async fn dispatcher_shutdown_timeout_aborts_hung_delivery() {
    let gate = Arc::new(Semaphore::new(0));
    let in_flight = Arc::new(Semaphore::new(0));
    let backend = Arc::new(MockBackend {
        outcomes: Mutex::new(HashMap::new()),
        calls: Mutex::new(Vec::new()),
        gate: Some(Arc::clone(&gate)),
        in_flight: Some(Arc::clone(&in_flight)),
    });

    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["console".into()],
        DispatcherConfig::default(),
        backend,
        None,
    );

    assert!(disp.submit(make_notice("d1", NoticeKind::Startup, "hung", "b", false)));
    in_flight.acquire().await.unwrap().forget();

    let start = tokio::time::Instant::now();
    disp.shutdown(Duration::from_millis(40)).await;
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn dispatcher_retry_intersects_with_updated_effective_channels() {
    let backend = Arc::new(MockBackend::new());
    backend.set_sequence("ch1", vec![ChannelResult::retryable("ch1", "HTTP 503")]);
    backend.set_sequence(
        "ch2",
        vec![
            ChannelResult::retryable("ch2", "HTTP 503"),
            ChannelResult::retryable("ch2", "HTTP 503"),
        ],
    );

    let cfg = DispatcherConfig {
        max_attempts: 3,
        retry_delay: Duration::from_millis(90),
        throttle_cooldown: Duration::ZERO,
        ..DispatcherConfig::default()
    };
    let disp = NotificationDispatcher::with_backend(
        PushConfig::default(),
        vec!["ch1".into(), "ch2".into()],
        cfg,
        Arc::clone(&backend) as Arc<dyn DeliveryBackend>,
        None,
    );

    assert!(disp.submit(make_notice(
        "d1",
        NoticeKind::Outage,
        "retry-filter",
        "b",
        false
    )));

    // Wait for attempt 1 across ch1 and ch2 to finish.
    wait_until(|| backend.calls().len() == 2, Duration::from_secs(1)).await;

    // Remove ch1 before attempt 2 runs -> attempt 2 must only contact ch2.
    disp.update_config(PushConfig::default(), vec!["ch2".into()]);
    wait_until(|| backend.calls().len() == 3, Duration::from_secs(1)).await;

    // Remove ch2 too before attempt 3 runs -> attempt 3 must drop cleanly with zero calls.
    disp.update_config(PushConfig::default(), vec!["ch3".into()]);
    wait_until(|| disp.active_count() == 0, Duration::from_secs(1)).await;
    disp.shutdown(Duration::from_secs(1)).await;

    let calls = backend.calls();
    assert_eq!(calls.iter().filter(|c| c.channel == "ch1").count(), 1);
    assert_eq!(calls.iter().filter(|c| c.channel == "ch2").count(), 2);
    assert_eq!(calls.iter().filter(|c| c.channel == "ch3").count(), 0);
}
