use river3_core::alerts::NoticeKind;
use river3_core::grid::{Charge, Grid};
use river3_core::monitor::{LiveSnapshot, Source};
use river3_daemon::instance::{InstanceError, InstanceGuard};
use river3_daemon::ipc_server::{serve_connection, RpcHandler};
use river3_daemon::shutdown::{
    cancel_shutdown_manual, CommandOutcome, CommandRunner, ShutdownExecutor,
};
use river3_daemon::task_sched::{build_task_xml, encode_utf16le_bom, escape_xml};
use river3_daemon::web::{serve_web, WebState};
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
fn is_instance_active_never_steals_lock_from_try_acquire() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = TempDirGuard::new("instance-race");
    let cfg_path = dir.join("config.toml");
    std::fs::write(&cfg_path, "[ecoflow]\nsource = \"auto\"\n").unwrap();
    // Pre-create `.monitor.lock` to exercise the V2 lock-file probe path under contention.
    drop(InstanceGuard::try_acquire(&cfg_path).expect("seed lock file"));

    let stop = Arc::new(AtomicBool::new(false));
    let mut probers = Vec::new();
    for _ in 0..4 {
        let p = cfg_path.clone();
        let s = Arc::clone(&stop);
        probers.push(std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let _ = InstanceGuard::is_instance_active(&p);
            }
        }));
    }

    for _ in 0..50 {
        let guard = InstanceGuard::try_acquire(&cfg_path)
            .expect("probing is_instance_active must never block try_acquire");
        assert!(InstanceGuard::is_instance_active(&cfg_path));
        drop(guard);
    }

    stop.store(true, Ordering::Relaxed);
    for h in probers {
        h.join().unwrap();
    }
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
    let actual_dl = exec
        .status(now_epoch())
        .active_deadline_epoch
        .expect("restored deadline");
    assert!(
        (actual_dl - dl).abs() < 1e-3,
        "actual={actual_dl} expected={dl}"
    );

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

    // Monotonic-only active expiry (#9): wall-clock jump does NOT drop in-memory ownership
    save_lease(&state_file, &lease).unwrap();
    let exec3 = ShutdownExecutor::new(state_file.clone(), armed_cfg.clone(), runner2.clone());
    assert_eq!(
        exec3
            .status(lease.deadline_epoch + 1.0)
            .active_deadline_epoch,
        Some(lease.deadline_epoch)
    );
    assert!(exec3.is_latched());

    // Monotonic deadline actually elapsing DOES expire ownership even with backward wall-clock arg
    let short_lease = ShutdownLease {
        deadline_epoch: now_epoch() + 0.05,
        command: "shutdown /s /t 60".to_string(),
        cancel_command: "shutdown /a".to_string(),
        grace: 60,
        cancel_shell: false,
    };
    save_lease(&state_file, &short_lease).unwrap();
    let exec_short = ShutdownExecutor::new(state_file.clone(), armed_cfg.clone(), runner2.clone());
    assert!(exec_short.is_latched());
    std::thread::sleep(Duration::from_millis(80));
    assert!(exec_short.status(0.0).active_deadline_epoch.is_none());
    assert!(!exec_short.is_latched());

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

#[test]
fn shutdown_redacts_custom_command_and_retains_ownership_on_lease_io_error() {
    let dir = TempDirGuard::new("redact-ioerr");
    let state_file = dir.join("state/monitor_state.json");
    let custom_cfg = SafetyConfig {
        auto_shutdown: true,
        shutdown_at_soc: 10.0,
        grace_seconds: 60,
        dry_run: true,
        command: "curl -H 'Authorization: Bearer topsecret' https://hooks.local/{seconds}"
            .to_string(),
        cancel_command: "curl -X DELETE https://hooks.local/cancel".to_string(),
        ..SafetyConfig::default()
    };

    // #23: custom command is redacted in dry-run, manual drill, and real schedule notices
    let runner = MockRunner::with_outcomes(vec![
        Ok(CommandOutcome {
            exit_code: 0,
            output: String::new(),
        }),
        Ok(CommandOutcome {
            exit_code: 5,
            output: "denied".to_string(),
        }),
        Ok(CommandOutcome {
            exit_code: 0,
            output: String::new(),
        }),
    ]);

    let mut exec_dry =
        ShutdownExecutor::new(state_file.clone(), custom_cfg.clone(), runner.clone());
    let drill = exec_dry.trigger_manual_drill(Some(9.0), "R3-01");
    assert!(drill.body.contains("custom shutdown command (60s)"));
    assert!(!drill.body.contains("topsecret"));
    assert!(!drill.body.contains("curl"));

    let dry_notice = exec_dry
        .schedule_shutdown(8.0, "R3-01", || true)
        .expect("dry run notice");
    assert!(dry_notice.body.contains("custom shutdown command (60s)"));
    assert!(!dry_notice.body.contains("topsecret"));

    let mut real_cfg = custom_cfg;
    real_cfg.dry_run = false;
    let mut exec = ShutdownExecutor::new(state_file.clone(), real_cfg, runner.clone());
    let real_notice = exec
        .schedule_shutdown(8.0, "R3-01", || true)
        .expect("real shutdown notice");
    assert!(real_notice.body.contains("custom shutdown command (60s)"));
    assert!(!real_notice.body.contains("topsecret"));
    assert!(!real_notice.body.contains("hooks.local"));
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].use_shell);
    assert!(calls[0].command.contains("https://hooks.local/60"));

    // #5: corrupt/unreadable lease during cancel retains ownership and attempts OS cancel
    let lpath = lease_path_for(&state_file);
    std::fs::write(&lpath, "{corrupt-lease").unwrap();

    let fail_cancel = exec
        .cancel_pending("市电已恢复", "R3-01")
        .expect("failed cancel notice");
    assert!(fail_cancel.urgent);
    assert!(exec.is_latched());
    assert_eq!(runner.calls().len(), 2);

    let ok_cancel = exec
        .cancel_pending("市电已恢复", "R3-01")
        .expect("ok cancel notice");
    assert!(!ok_cancel.urgent);
    assert!(!exec.is_latched());
    assert!(!lpath.exists());
    assert_eq!(runner.calls().len(), 3);
    assert_eq!(
        runner.calls()[2].command,
        "curl -X DELETE https://hooks.local/cancel"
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
                IpcRequest::GetStatus => Ok(IpcPayload::Status(sample_daemon_status(
                    Some(88.0),
                    Some(32.0),
                ))),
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
    assert!(matches!(
        ping_reply.payload,
        IpcPayload::Pong { pid: 42, .. }
    ));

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

#[tokio::test]
async fn ipc_stop_daemon_flushes_ack_before_disconnect() {
    struct StoppingRpcHandler {
        stop_tx: watch::Sender<bool>,
    }

    impl RpcHandler for StoppingRpcHandler {
        fn handle(
            &self,
            req: IpcRequest,
        ) -> Pin<Box<dyn Future<Output = Result<IpcPayload, String>> + Send + '_>> {
            Box::pin(async move {
                match req {
                    IpcRequest::StopDaemon => {
                        let _ = self.stop_tx.send(true);
                        Ok(IpcPayload::Ack {
                            message: "daemon stopping".to_string(),
                        })
                    }
                    other => Err(format!("unexpected: {other:?}")),
                }
            })
        }
    }

    let (client_stream, server_stream) = tokio::io::duplex(4096);
    let (_push_tx, push_rx) = broadcast::channel(8);
    let (stop_tx, stop_rx) = watch::channel(false);
    let handler: Arc<dyn RpcHandler> = Arc::new(StoppingRpcHandler { stop_tx });

    let server_task = tokio::spawn(async move {
        serve_connection(server_stream, handler, push_rx, stop_rx).await;
    });

    let (reader, mut writer) = tokio::io::split(client_stream);
    let mut lines = BufReader::new(reader).lines();

    let stop_req = encode_ndjson(&RpcEnvelope {
        id: 7,
        request: IpcRequest::StopDaemon,
    })
    .unwrap();
    writer.write_all(stop_req.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();

    let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
        .await
        .expect("should receive StopDaemon ack promptly")
        .unwrap()
        .expect("ack line must be flushed before disconnect");
    let reply: RpcReply = decode_ndjson(&line).unwrap();
    assert_eq!(reply.id, 7);
    assert!(reply.ok);
    assert!(matches!(reply.payload, IpcPayload::Ack { .. }));

    let _ = tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("server task should exit after sending StopDaemon ack");
}

#[tokio::test]
async fn ipc_serve_connection_rejects_oversized_frame() {
    let (client_stream, server_stream) = tokio::io::duplex(2 * 1024 * 1024);
    let (_push_tx, push_rx) = broadcast::channel(16);
    let (_stop_tx, stop_rx) = watch::channel(false);
    let handler: Arc<dyn RpcHandler> = Arc::new(TestRpcHandler);

    let server_task = tokio::spawn(async move {
        serve_connection(server_stream, handler, push_rx, stop_rx).await;
    });

    let (reader, mut writer) = tokio::io::split(client_stream);
    let mut lines = BufReader::new(reader).lines();

    let mut oversized = vec![b'a'; 1024 * 1024 + 128];
    oversized.push(b'\n');
    writer.write_all(&oversized).await.unwrap();
    writer.flush().await.unwrap();

    let reply_line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
        .await
        .expect("should receive oversized error reply promptly")
        .unwrap()
        .expect("reply line should be present");
    let reply: RpcReply = decode_ndjson(&reply_line).unwrap();
    assert_eq!(reply.id, 0);
    assert!(!reply.ok);
    assert!(reply.error.as_deref().unwrap_or("").contains("1 MiB"));

    let eof = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
        .await
        .expect("connection should close after oversized frame")
        .unwrap();
    assert!(eof.is_none());

    let _ = tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("server task should exit after oversized frame");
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
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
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
    tokio::task::JoinHandle<()>,
) {
    let status_rw = Arc::new(RwLock::new(status));
    let (push_tx, _) = broadcast::channel(16);
    let (stop_tx, stop_rx) = watch::channel(false);
    let state = WebState::new(
        status_rw,
        push_tx.clone(),
        Arc::new(Mutex::new(store)),
        token,
    )
    .with_stop(stop_rx.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = serve_web(listener, state, stop_rx).await;
    });
    (addr, push_tx, stop_tx, task)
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

    let (addr, _push_tx, stop_tx, web_task) =
        spawn_web("secret-tok-123", daemon_status, store).await;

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
    let _ = tokio::time::timeout(Duration::from_secs(2), web_task)
        .await
        .expect("web task should shut down cleanly");
}

#[tokio::test]
async fn web_empty_token_allows_unauthenticated_and_sse_streams_events() {
    let store = HistoryStore::open_in_memory().unwrap();
    let (addr, push_tx, stop_tx, web_task) =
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
    assert!(
        read_res.is_ok(),
        "timed out waiting for SSE frame: {collected}"
    );
    assert!(collected.contains("event: status"));
    assert!(collected.contains("\"soc\":54.0"));

    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), web_task)
        .await
        .expect("web task should shut down cleanly");
}

#[tokio::test]
async fn web_sse_closes_when_stop_signal_fires() {
    let store = HistoryStore::open_in_memory().unwrap();
    let (addr, _push_tx, stop_tx, web_task) =
        spawn_web("", sample_daemon_status(Some(75.0), Some(10.0)), store).await;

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

    // Firing stop_tx must terminate the SSE stream and web server immediately (without waiting for keepalive)
    let _ = stop_tx.send(true);

    let eof_res = tokio::time::timeout(Duration::from_secs(2), async {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
        }
    })
    .await;
    assert!(
        eof_res.is_ok(),
        "SSE stream should close immediately on stop signal"
    );

    tokio::time::timeout(Duration::from_secs(2), web_task)
        .await
        .expect("serve_web should exit promptly after stop signal")
        .expect("web task should not panic");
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
