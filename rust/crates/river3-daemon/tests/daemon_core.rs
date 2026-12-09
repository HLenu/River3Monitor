use river3_core::alerts::NoticeKind;
use river3_core::grid::{Charge, Grid};
use river3_core::monitor::{LiveSnapshot, Source};
use river3_daemon::instance::{InstanceError, InstanceGuard};
use river3_daemon::ipc_server::{serve_connection, RpcHandler};
use river3_daemon::shutdown::{
    cancel_shutdown_manual, CommandOutcome, CommandRunner, ShutdownExecutor,
};
use river3_daemon::task_sched::{build_task_xml, encode_utf16le_bom, escape_xml};
use river3_daemon::web::{build_router, WebState};
use river3_ipc::{
    decode_ndjson, encode_ndjson, DaemonStatus, IpcPayload, IpcRequest, PushEvent, RpcEnvelope,
    RpcReply, ShutdownStatus,
};
use river3_storage::config::SafetyConfig;
use river3_storage::lease::{clear_lease, lease_path_for, load_lease, save_lease, ShutdownLease};
use river3_storage::sqlite::{HistoryStore, SampleRow};
use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch, RwLock};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "river3-daemon-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone, Debug)]
struct RecordedCall {
    command: String,
    use_shell: bool,
}

struct MockRunner {
    calls: Mutex<Vec<RecordedCall>>,
    responses: Mutex<VecDeque<Result<CommandOutcome, String>>>,
}

impl MockRunner {
    fn with_outcomes(outcomes: Vec<Result<CommandOutcome, String>>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(outcomes.into()),
        })
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandRunner for MockRunner {
    fn run(
        &self,
        program_or_shell: &str,
        use_shell: bool,
        _timeout: Duration,
    ) -> Result<CommandOutcome, String> {
        self.calls.lock().unwrap().push(RecordedCall {
            command: program_or_shell.to_string(),
            use_shell,
        });
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(CommandOutcome {
                    exit_code: 0,
                    output: "ok".to_string(),
                })
            })
    }
}

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn sample_snapshot(soc: Option<f64>, out_w: Option<f64>) -> LiveSnapshot {
    LiveSnapshot {
        device_id: "R3-TEST-001".to_string(),
        device_name: "RIVER 3 Test".to_string(),
        ts_epoch: 1_700_000_123.0,
        sample_at_ms: Some(1_700_000_123_000),
        source: Source::Ble,
        source_generation: 1,
        grid: Grid::Online,
        observed_grid: Grid::Online,
        grid_text: "市电正常".to_string(),
        fresh: true,
        offline: false,
        outage_confirmed: false,
        soc,
        in_w: Some(45.0),
        ac_in_w: Some(45.0),
        pv_w: Some(0.0),
        out_w,
        voltage: Some(220.5),
        temp_c: Some(29.0),
        batt_vol: Some(26.2),
        charge: Some(Charge::Charging),
        remain_min: Some(180.0),
        remain_text: "3h00m".to_string(),
        updated_local: "2026-12-09 12:00:00".to_string(),
        shutdown_deadline_epoch: None,
    }
}

fn sample_daemon_status(soc: Option<f64>, out_w: Option<f64>) -> DaemonStatus {
    DaemonStatus {
        version: "3.0.0".to_string(),
        pid: 12345,
        uptime_secs: 99,
        config_path: "config.toml".to_string(),
        primary: sample_snapshot(soc, out_w),
        extras: Vec::new(),
        shutdown: ShutdownStatus {
            armed: true,
            dry_run: false,
            active_deadline_epoch: None,
            grace_seconds: 60,
            cancel_available: true,
            last_error: None,
        },
        active_source: "ble".to_string(),
        web_url: Some("http://127.0.0.1:8765/".to_string()),
    }
}

#[test]
fn instance_guard_prevents_double_run_and_releases_on_drop() {
    let dir = TempDirGuard::new("instance");
    let cfg_path = dir.join("config.toml");
    std::fs::write(&cfg_path, "[ecoflow]\nsource = \"auto\"\n").unwrap();

    assert!(!InstanceGuard::is_instance_active(&cfg_path));

    let guard = InstanceGuard::try_acquire(&cfg_path).expect("first acquire should succeed");
    assert!(InstanceGuard::is_instance_active(&cfg_path));

    let second = InstanceGuard::try_acquire(&cfg_path);
    assert!(matches!(second, Err(InstanceError::AlreadyRunning)));

    drop(guard);
    assert!(!InstanceGuard::is_instance_active(&cfg_path));

    let third = InstanceGuard::try_acquire(&cfg_path).expect("re-acquire after drop");
    assert!(InstanceGuard::is_instance_active(&cfg_path));
    drop(third);
}

#[test]
fn shutdown_real_schedule_writes_lease_and_latches() {
    let dir = TempDirGuard::new("sched-real");
    let state_file = dir.join("state/monitor_state.json");
    let runner = MockRunner::with_outcomes(vec![Ok(CommandOutcome {
        exit_code: 0,
        output: String::new(),
    })]);

    let cfg = SafetyConfig {
        auto_shutdown: true,
        shutdown_at_soc: 10.0,
        grace_seconds: 90,
        dry_run: false,
        ..SafetyConfig::default()
    };

    let mut exec = ShutdownExecutor::new(state_file.clone(), cfg, runner.clone());
    let notice = exec
        .schedule_shutdown(8.0, "R3-01", || true)
        .expect("should emit shutdown notice");

    assert_eq!(notice.kind, NoticeKind::Shutdown);
    assert!(notice.urgent);
    assert!(notice.title.contains("90 秒"));
    assert!(exec.is_latched());

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].use_shell);
    assert!(calls[0].command.contains("shutdown /s /t 90"));

    let lease = load_lease(&state_file).unwrap().expect("lease persisted");
    assert_eq!(lease.grace, 90);
    assert_eq!(lease.cancel_command, "shutdown /a");

    let status = exec.status(now_epoch());
    assert!(status.active_deadline_epoch.is_some());
    assert!(status.cancel_available);

    // Latched executor ignores duplicate trigger
    assert!(exec.schedule_shutdown(7.0, "R3-01", || true).is_none());
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn shutdown_dry_run_and_preflight_abort() {
    let dir = TempDirGuard::new("sched-dry");
    let state_file = dir.join("state/monitor_state.json");
    let runner = MockRunner::with_outcomes(vec![]);

    let cfg = SafetyConfig {
        auto_shutdown: true,
        grace_seconds: 60,
        dry_run: true,
        ..SafetyConfig::default()
    };

    let mut exec = ShutdownExecutor::new(state_file.clone(), cfg.clone(), runner.clone());

    // Preflight false aborts cleanly
    assert!(exec.schedule_shutdown(8.0, "R3-01", || false).is_none());
    assert!(!exec.is_latched());
    assert!(runner.calls().is_empty());

    // Dry run latches and emits urgent drill notice without OS command or lease file
    let notice = exec
        .schedule_shutdown(8.0, "R3-01", || true)
        .expect("drill notice");
    assert!(notice.urgent);
    assert!(notice.title.contains("演练"));
    assert!(exec.is_latched());
    assert!(runner.calls().is_empty());
    assert!(load_lease(&state_file).unwrap().is_none());

    // Manual drill does not mutate real lease
    let drill = exec.trigger_manual_drill(Some(12.0), "R3-01");
    assert!(drill.urgent);
    assert!(drill.body.contains("shutdown /s /t 60"));
    assert!(load_lease(&state_file).unwrap().is_none());
}

#[test]
fn shutdown_restart_lease_takeover_and_expired_or_corrupt_cleanup() {
    let dir = TempDirGuard::new("lease-takeover");
    let state_file = dir.join("state/monitor_state.json");
    let cfg = SafetyConfig {
        auto_shutdown: true,
        grace_seconds: 60,
        dry_run: false,
        ..SafetyConfig::default()
    };

    // Valid lease restored on startup
    let dl = now_epoch() + 120.0;
    let lease = ShutdownLease {
        deadline_epoch: dl,
        command: "custom-down".to_string(),
        cancel_command: "custom-cancel".to_string(),
        grace: 120,
        cancel_shell: true,
    };
    save_lease(&state_file, &lease).unwrap();

    let runner = MockRunner::with_outcomes(vec![Ok(CommandOutcome {
        exit_code: 0,
        output: String::new(),
    })]);
    let mut exec = ShutdownExecutor::new(state_file.clone(), cfg.clone(), runner.clone());
    assert!(exec.is_latched());
    assert_eq!(exec.status(now_epoch()).active_deadline_epoch, Some(dl));

    // Cancelling uses adopted lease's cancel_command & cancel_shell
    let cancel_notice = exec
        .cancel_pending("市电已恢复", "R3-01")
        .expect("cancel notice");
    assert!(!cancel_notice.urgent);
    assert!(!exec.is_latched());
    assert!(load_lease(&state_file).unwrap().is_none());
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].command, "custom-cancel");
    assert!(calls[0].use_shell);

    // Expired lease is cleared on construction
    let expired = ShutdownLease {
        deadline_epoch: now_epoch() - 5.0,
        command: "shutdown /s /t 60".to_string(),
        cancel_command: "shutdown /a".to_string(),
        grace: 60,
        cancel_shell: false,
    };
    save_lease(&state_file, &expired).unwrap();
    let exec_expired = ShutdownExecutor::new(state_file.clone(), cfg.clone(), runner.clone());
    assert!(!exec_expired.is_latched());
    assert!(load_lease(&state_file).unwrap().is_none());

    // Corrupt lease JSON is cleared on construction
    let lpath = lease_path_for(&state_file);
    std::fs::write(&lpath, "{not-valid-json").unwrap();
    let exec_corrupt = ShutdownExecutor::new(state_file.clone(), cfg, runner);
    assert!(!exec_corrupt.is_latched());
    assert!(!lpath.exists());
}

#[test]
fn shutdown_cancel_exit_codes_and_missing_custom_cancel() {
    let dir = TempDirGuard::new("cancel-codes");
    let state_file = dir.join("state/monitor_state.json");
    let cfg = SafetyConfig {
        auto_shutdown: true,
        grace_seconds: 60,
        dry_run: false,
        ..SafetyConfig::default()
    };

    // 1116 on `shutdown /a` succeeds and clears lease
    let lease = ShutdownLease {
        deadline_epoch: now_epoch() + 100.0,
        command: "shutdown /s /t 60".to_string(),
        cancel_command: "shutdown /a".to_string(),
        grace: 60,
        cancel_shell: false,
    };
    save_lease(&state_file, &lease).unwrap();
    let runner_1116 = MockRunner::with_outcomes(vec![Ok(CommandOutcome {
        exit_code: 1116,
        output: "no shutdown in progress".to_string(),
    })]);
    let mut exec = ShutdownExecutor::new(state_file.clone(), cfg.clone(), runner_1116);
    let notice = exec.cancel_pending("市电已恢复", "R3").expect("cancel ok");
    assert!(!notice.urgent);
    assert!(!exec.is_latched());
    assert!(load_lease(&state_file).unwrap().is_none());

    // Non-zero (not 1116) fails and retains lease + latch
    save_lease(&state_file, &lease).unwrap();
    let runner_fail = MockRunner::with_outcomes(vec![Ok(CommandOutcome {
        exit_code: 5,
        output: "access denied".to_string(),
    })]);
    let mut exec_fail = ShutdownExecutor::new(state_file.clone(), cfg.clone(), runner_fail);
    let fail_notice = exec_fail
        .cancel_pending("市电已恢复", "R3")
        .expect("urgent failure");
    assert!(fail_notice.urgent);
    assert!(fail_notice.title.contains("失败"));
    assert!(exec_fail.is_latched());
    assert!(load_lease(&state_file).unwrap().is_some());

    // Custom shutdown without cancel_command fails explicitly
    let no_cancel_lease = ShutdownLease {
        deadline_epoch: now_epoch() + 100.0,
        command: "my-custom-shutdown".to_string(),
        cancel_command: String::new(),
        grace: 60,
        cancel_shell: false,
    };
    save_lease(&state_file, &no_cancel_lease).unwrap();
    let runner_unused = MockRunner::with_outcomes(vec![]);
    let mut exec_nocancel = ShutdownExecutor::new(state_file.clone(), cfg, runner_unused.clone());
    let missing_notice = exec_nocancel
        .cancel_pending("市电已恢复", "R3")
        .expect("explicit failure");
    assert!(missing_notice.urgent);
    assert!(missing_notice.body.contains("没有取消命令"));
    assert!(runner_unused.calls().is_empty());
    assert!(exec_nocancel.is_latched());
}

#[test]
fn shutdown_config_disarm_and_external_manual_cancel_guard() {
    let dir = TempDirGuard::new("disarm-guard");
    let state_file = dir.join("state/monitor_state.json");
    let armed_cfg = SafetyConfig {
        auto_shutdown: true,
        grace_seconds: 60,
        dry_run: false,
        ..SafetyConfig::default()
    };

    // Disarming (`auto_shutdown = false`) cancels active owned lease; failure records apply_error
    let lease = ShutdownLease {
        deadline_epoch: now_epoch() + 120.0,
        command: "shutdown /s /t 60".to_string(),
        cancel_command: "shutdown /a".to_string(),
        grace: 60,
        cancel_shell: false,
    };
    save_lease(&state_file, &lease).unwrap();
    let runner = MockRunner::with_outcomes(vec![
        Ok(CommandOutcome {
            exit_code: 5,
            output: "denied".to_string(),
        }),
        Ok(CommandOutcome {
            exit_code: 0,
            output: String::new(),
        }),
    ]);
    let mut exec = ShutdownExecutor::new(state_file.clone(), armed_cfg.clone(), runner.clone());

    let mut disarmed_cfg = armed_cfg.clone();
    disarmed_cfg.auto_shutdown = false;
    let err_notice = exec
        .update_config(disarmed_cfg)
        .expect("disarm failure notice");
    assert!(err_notice.urgent);
    assert!(!exec.apply_error().is_empty());
    assert!(exec.is_latched());

    // Switching to dry_run retries cancel and clears apply_error on success
    let mut dry_cfg = armed_cfg.clone();
    dry_cfg.dry_run = true;
    let ok_notice = exec.update_config(dry_cfg).expect("disarm ok notice");
    assert!(!ok_notice.urgent);
    assert!(exec.apply_error().is_empty());
    assert!(!exec.is_latched());
    assert!(load_lease(&state_file).unwrap().is_none());

    // External manual cancel deletes lease -> executor drops latch WITHOUT running cancel command
    save_lease(&state_file, &lease).unwrap();
    let runner2 = MockRunner::with_outcomes(vec![]);
    let mut exec2 = ShutdownExecutor::new(state_file.clone(), armed_cfg.clone(), runner2.clone());
    assert!(exec2.is_latched());
    clear_lease(&state_file).unwrap();
    assert!(exec2.cancel_pending("市电已恢复", "R3").is_none());
    assert!(!exec2.is_latched());
    assert!(runner2.calls().is_empty());

    // Status clears expired in-memory deadline cleanly
    save_lease(&state_file, &lease).unwrap();
    let exec3 = ShutdownExecutor::new(state_file.clone(), armed_cfg.clone(), runner2.clone());
    assert!(exec3.status(lease.deadline_epoch + 1.0).active_deadline_epoch.is_none());
    assert!(!exec3.is_latched());

    // Standalone cancel_shutdown_manual clears lease on 1116 (Err) and 0 (Ok)
    save_lease(&state_file, &lease).unwrap();
    let cli_runner = MockRunner::with_outcomes(vec![
        Ok(CommandOutcome {
            exit_code: 1116,
            output: "no active shutdown".to_string(),
        }),
        Ok(CommandOutcome {
            exit_code: 0,
            output: "aborted".to_string(),
        }),
    ]);
    assert!(cancel_shutdown_manual(&state_file, &armed_cfg, cli_runner.as_ref()).is_err());
    assert!(load_lease(&state_file).unwrap().is_none());
    assert_eq!(
        cancel_shutdown_manual(&state_file, &armed_cfg, cli_runner.as_ref()).unwrap(),
        "aborted"
    );
}

struct TestRpcHandler;

impl RpcHandler for TestRpcHandler {
    fn handle(
        &self,
        req: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Result<IpcPayload, String>> + Send + '_>> {
        Box::pin(async move {
            match req {
                IpcRequest::Ping => Ok(IpcPayload::Pong {
                    version: "3.0.0".to_string(),
                    pid: 42,
                    uptime_secs: 10,
                }),
                IpcRequest::GetStatus => {
                    Ok(IpcPayload::Status(sample_daemon_status(Some(88.0), Some(32.0))))
                }
                IpcRequest::Subscribe => Ok(IpcPayload::Subscribed(sample_daemon_status(
                    Some(88.0),
                    Some(32.0),
                ))),
                other => Err(format!("unsupported in test: {other:?}")),
            }
        })
    }
}

#[tokio::test]
async fn ipc_serve_connection_handles_rpc_and_subscribe_push() {
    let (client_stream, server_stream) = tokio::io::duplex(16 * 1024);
    let (push_tx, push_rx) = broadcast::channel(16);
    let (stop_tx, stop_rx) = watch::channel(false);
    let handler: Arc<dyn RpcHandler> = Arc::new(TestRpcHandler);

    let server_task = tokio::spawn(async move {
        serve_connection(server_stream, handler, push_rx, stop_rx).await;
    });

    let (reader, mut writer) = tokio::io::split(client_stream);
    let mut lines = BufReader::new(reader).lines();

    // 1. Ping
    let ping_req = encode_ndjson(&RpcEnvelope {
        id: 1,
        request: IpcRequest::Ping,
    })
    .unwrap();
    writer.write_all(ping_req.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
    let ping_line = lines.next_line().await.unwrap().unwrap();
    let ping_reply: RpcReply = decode_ndjson(&ping_line).unwrap();
    assert_eq!(ping_reply.id, 1);
    assert!(ping_reply.ok);
    assert!(matches!(ping_reply.payload, IpcPayload::Pong { pid: 42, .. }));

    // 2. GetStatus
    let status_req = encode_ndjson(&RpcEnvelope {
        id: 2,
        request: IpcRequest::GetStatus,
    })
    .unwrap();
    writer.write_all(status_req.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
    let status_line = lines.next_line().await.unwrap().unwrap();
    let status_reply: RpcReply = decode_ndjson(&status_line).unwrap();
    assert_eq!(status_reply.id, 2);
    assert!(matches!(status_reply.payload, IpcPayload::Status(_)));

    // 3. Subscribe
    let sub_req = encode_ndjson(&RpcEnvelope {
        id: 3,
        request: IpcRequest::Subscribe,
    })
    .unwrap();
    writer.write_all(sub_req.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
    let sub_line = lines.next_line().await.unwrap().unwrap();
    let sub_reply: RpcReply = decode_ndjson(&sub_line).unwrap();
    assert_eq!(sub_reply.id, 3);
    assert!(matches!(sub_reply.payload, IpcPayload::Subscribed(_)));

    // 4. Live PushEvents: StatusUpdate & LogLine
    push_tx
        .send(PushEvent::StatusUpdate(Box::new(sample_daemon_status(
            Some(77.0),
            Some(40.0),
        ))))
        .unwrap();
    push_tx
        .send(PushEvent::LogLine {
            ts_epoch: 1_700_000_200.0,
            level: "INFO".to_string(),
            target: "river3_daemon".to_string(),
            message: "tick ok".to_string(),
        })
        .unwrap();

    let push1_line = lines.next_line().await.unwrap().unwrap();
    let push1: PushEvent = decode_ndjson(&push1_line).unwrap();
    match push1 {
        PushEvent::StatusUpdate(s) => assert_eq!(s.primary.soc, Some(77.0)),
        other => panic!("expected StatusUpdate, got {other:?}"),
    }

    let push2_line = lines.next_line().await.unwrap().unwrap();
    let push2: PushEvent = decode_ndjson(&push2_line).unwrap();
    match push2 {
        PushEvent::LogLine { message, .. } => assert_eq!(message, "tick ok"),
        other => panic!("expected LogLine, got {other:?}"),
    }

    let _ = stop_tx.send(true);
    drop(writer);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("server task should shut down cleanly");
}

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn send_http(addr: std::net::SocketAddr, raw_req: &str) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = if raw_req.to_ascii_lowercase().contains("connection:") {
        raw_req.to_string()
    } else if let Some((head, body)) = raw_req.split_once("\r\n\r\n") {
        format!("{head}\r\nConnection: close\r\n\r\n{body}")
    } else {
        raw_req.to_string()
    };
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or((text.as_str(), ""));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    HttpResp {
        status,
        headers,
        body: body.to_string(),
    }
}

async fn spawn_web(
    token: &str,
    status: DaemonStatus,
    store: HistoryStore,
) -> (
    std::net::SocketAddr,
    broadcast::Sender<PushEvent>,
    watch::Sender<bool>,
) {
    let status_rw = Arc::new(RwLock::new(status));
    let (push_tx, _) = broadcast::channel(16);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let state = WebState::new(
        status_rw,
        push_tx.clone(),
        Arc::new(Mutex::new(store)),
        token,
    );
    let router = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                while !*stop_rx.borrow() {
                    if stop_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await;
    });
    (addr, push_tx, stop_tx)
}

#[tokio::test]
async fn web_auth_security_headers_and_endpoints() {
    let store = HistoryStore::open_in_memory().unwrap();
    let ts_ms = (now_epoch() * 1000.0).round() as i64;
    store
        .insert_sample_row(&SampleRow {
            ts_ms: ts_ms - 60_000,
            device_id: "R3-TEST-001".to_string(),
            device_name: "RIVER 3 Test".to_string(),
            source: "ble".to_string(),
            grid: Grid::Online,
            soc: Some(91.0),
            out_w: Some(0.0),
            in_w: Some(45.0),
            ac_in_w: Some(45.0),
            pv_w: Some(0.0),
            voltage: Some(220.0),
            remain_min: Some(120.0),
            temp_c: Some(28.0),
        })
        .unwrap();
    store
        .insert_event("R3-TEST-001", "outage", "error", "停电告警", "测试", ts_ms)
        .unwrap();

    // Non-finite NaN + valid 0.0 in LiveSnapshot
    let mut daemon_status = sample_daemon_status(Some(91.0), Some(0.0));
    daemon_status.primary.temp_c = Some(f64::NAN);

    let (addr, _push_tx, stop_tx) = spawn_web("secret-tok-123", daemon_status, store).await;

    // Missing token -> 403 BEFORE routing (both `/` and `/unknown`)
    let r_missing = send_http(addr, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(r_missing.status, 403);
    assert_eq!(r_missing.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(r_missing.header("x-frame-options"), Some("DENY"));
    assert_eq!(r_missing.header("referrer-policy"), Some("no-referrer"));
    assert!(r_missing.header("content-security-policy").is_some());

    let r_missing_unknown =
        send_http(addr, "GET /unknown HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(r_missing_unknown.status, 403);

    // Invalid token -> 403
    let r_bad = send_http(
        addr,
        "GET /api/status HTTP/1.1\r\nHost: localhost\r\nX-Access-Token: wrong\r\n\r\n",
    )
    .await;
    assert_eq!(r_bad.status, 403);
    assert_eq!(r_bad.header("cache-control"), Some("no-store"));

    // Valid X-Access-Token
    let r_hdr = send_http(
        addr,
        "GET /api/status HTTP/1.1\r\nHost: localhost\r\nX-Access-Token: secret-tok-123\r\n\r\n",
    )
    .await;
    assert_eq!(r_hdr.status, 200);
    assert_eq!(r_hdr.header("cache-control"), Some("no-store"));
    let parsed: serde_json::Value = serde_json::from_str(&r_hdr.body).unwrap();
    assert_eq!(parsed["soc"], 91.0);
    assert_eq!(parsed["out_w"], 0.0);
    assert!(parsed["temp"].is_null());

    // Valid Authorization: Bearer (case-insensitive scheme)
    let r_bearer = send_http(
        addr,
        "GET /api/history?hours=24&max_points=100 HTTP/1.1\r\nHost: localhost\r\nAuthorization: bearer secret-tok-123\r\n\r\n",
    )
    .await;
    assert_eq!(r_bearer.status, 200);
    let hist_json: serde_json::Value = serde_json::from_str(&r_bearer.body).unwrap();
    assert_eq!(hist_json["summary"]["rows"], 1);

    // Valid query ?t=
    let r_query = send_http(
        addr,
        "GET /api/events?limit=10&t=secret-tok-123 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert_eq!(r_query.status, 200);
    let ev_json: serde_json::Value = serde_json::from_str(&r_query.body).unwrap();
    assert_eq!(ev_json.as_array().unwrap().len(), 1);

    // Login sets HttpOnly cookie, then Cookie authenticates `/`
    let login_body = r#"{"token":"secret-tok-123"}"#;
    let r_login = send_http(
        addr,
        &format!(
            "POST /api/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            login_body.len(),
            login_body
        ),
    )
    .await;
    assert_eq!(r_login.status, 200);
    let cookie = r_login.header("set-cookie").unwrap();
    assert!(cookie.contains("r3_token=secret-tok-123"));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));

    let r_cookie = send_http(
        addr,
        "GET / HTTP/1.1\r\nHost: localhost\r\nCookie: r3_token=secret-tok-123\r\n\r\n",
    )
    .await;
    assert_eq!(r_cookie.status, 200);
    assert!(r_cookie.body.contains("睿3 供电监控 V3"));

    // Authenticated unknown route -> 404
    let r_404 = send_http(
        addr,
        "GET /no-such-route HTTP/1.1\r\nHost: localhost\r\nX-Access-Token: secret-tok-123\r\n\r\n",
    )
    .await;
    assert_eq!(r_404.status, 404);

    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn web_empty_token_allows_unauthenticated_and_sse_streams_events() {
    let store = HistoryStore::open_in_memory().unwrap();
    let (addr, push_tx, stop_tx) =
        spawn_web("", sample_daemon_status(Some(65.0), Some(15.0)), store).await;

    let r_ok = send_http(addr, "GET /api/status HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(r_ok.status, 200);

    // Verify SSE `/api/events/stream` pushes live `status` frame
    let mut sse_stream = TcpStream::connect(addr).await.unwrap();
    sse_stream
        .write_all(b"GET /api/events/stream HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();

    let mut reader = BufReader::new(sse_stream);
    let mut header_buf = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        header_buf.push_str(&line);
        if header_buf.ends_with("\r\n\r\n") {
            break;
        }
    }
    assert!(header_buf.starts_with("HTTP/1.1 200"));

    push_tx
        .send(PushEvent::StatusUpdate(Box::new(sample_daemon_status(
            Some(54.0),
            Some(22.0),
        ))))
        .unwrap();

    let mut collected = String::new();
    let read_res = tokio::time::timeout(Duration::from_secs(2), async {
        while !collected.contains("\"soc\":54.0") {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            collected.push_str(&line);
        }
    })
    .await;
    assert!(read_res.is_ok(), "timed out waiting for SSE frame: {collected}");
    assert!(collected.contains("event: status"));
    assert!(collected.contains("\"soc\":54.0"));

    let _ = stop_tx.send(true);
}

#[test]
fn task_sched_xml_escaping_and_utf16le_encoding() {
    assert_eq!(
        escape_xml(r#"A&B <C> "D" 'E'"#),
        "A&amp;B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
    );

    let exe = PathBuf::from(r"C:\Program Files\River3 & Co\river3d.exe");
    let cfg = PathBuf::from(r"C:\Users\Alice's\config<1>.toml");
    let xml = build_task_xml(&exe, &cfg, r#"DESKTOP\Alice&Bob"#);

    assert!(xml.contains("<?xml version=\"1.0\" encoding=\"UTF-16\"?>"));
    assert!(xml.contains("<LogonTrigger>"));
    assert!(xml.contains("<UserId>DESKTOP\\Alice&amp;Bob</UserId>"));
    assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
    assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
    assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
    assert!(xml.contains("<RestartOnFailure>"));
    assert!(xml.contains("<Interval>PT1M</Interval>"));
    assert!(xml.contains("<Count>5</Count>"));
    assert!(xml.contains("<Hidden>true</Hidden>"));
    assert!(xml.contains("River3 &amp; Co"));
    assert!(xml.contains("Alice&apos;s\\config&lt;1&gt;.toml"));

    let utf16 = encode_utf16le_bom(&xml);
    assert_eq!(&utf16[..2], &[0xFF, 0xFE]);
    assert_eq!(&utf16[2..4], &[b'<', 0x00]);
}
