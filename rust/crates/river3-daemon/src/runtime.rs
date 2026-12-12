//! Full headless River3Monitor V3 daemon runtime, tick orchestrator, IPC RPC handler, and lifecycle manager.

use crate::doctor::run_doctor;
use crate::instance::InstanceGuard;
use crate::ipc_server::{IpcServer, RpcHandler};
use crate::shutdown::{cancel_shutdown_manual, OsCommandRunner, ShutdownExecutor};
use crate::web::{serve_web, WebState};
use chrono::{Local, NaiveDate, Timelike};
use river3_core::alerts::{Notice, NoticeKind, NoticeLevel};
use river3_core::grid::Grid;
use river3_core::monitor::{
    LiveSnapshot, MonitorEngine, Policy, ShutdownIntent, Source, TickOutput,
};
use river3_core::replay;
use river3_core::runtime::fmt_minutes;
use river3_ipc::{
    pipe_name_for_config, BleDeviceInfo, DaemonStatus, IpcPayload, IpcRequest, PushEvent,
};
use river3_notify::{
    send_test_notify, AuditHook, DispatcherConfig, HttpChannelSender, NotificationDispatcher,
};
use river3_storage::config::{Config, ExtraDeviceConfig, LoadedConfig, WebConfig};
use river3_storage::lease::{load_monitor_state, save_monitor_state, MonitorStateJson};
use river3_storage::logging::{init_logging_with_stream, LogStream};
use river3_storage::sqlite::HistoryStore;
use river3_transport::ble::scan_ble_devices;
use river3_transport::supervisor::{resolve_source, SourceSupervisor};
use river3_transport::{monotonic_ms, TransportError};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot, watch, RwLock};
use tokio::task::JoinHandle;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PRUNE_INTERVAL: Duration = Duration::from_secs(6 * 3600);
pub const PRUNE_BATCH_SIZE: usize = 1_000;
pub const PRUNE_BATCH_PAUSE: Duration = Duration::from_millis(25);
const RESTORE_MAX_AGE_SECS: f64 = 600.0;

/// Executes one full SQLite retention-pruning pass in bounded background batches,
/// yielding between batches so telemetry sampling latency stays low and aborting promptly
/// when `stop_rx` signals shutdown. Returns `(total_deleted, batches_executed)`.
pub async fn run_batched_prune_pass(
    history: Arc<Mutex<HistoryStore>>,
    retention_days: u32,
    now_ms: i64,
    batch_size: usize,
    batch_pause: Duration,
    stop_rx: &mut watch::Receiver<bool>,
) -> Result<(usize, usize), String> {
    let effective_batch = batch_size.max(1);
    let mut total_deleted = 0usize;
    let mut batches = 0usize;

    loop {
        if *stop_rx.borrow() {
            break;
        }
        let store_arc = Arc::clone(&history);
        let deleted = tokio::task::spawn_blocking(move || {
            let store = store_arc
                .lock()
                .map_err(|_| "history mutex poisoned".to_string())?;
            store
                .prune_older_than_batch(retention_days, now_ms, effective_batch)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("background prune worker panicked: {e}"))??;

        if deleted == 0 {
            break;
        }
        total_deleted += deleted;
        batches += 1;

        if deleted < effective_batch {
            break;
        }

        if batch_pause.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::select! {
                _ = tokio::time::sleep(batch_pause) => {}
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
            }
        }
    }

    Ok((total_deleted, batches))
}

fn spawn_background_pruner(
    history: Arc<Mutex<HistoryStore>>,
    current_config: Arc<RwLock<LoadedConfig>>,
    mut stop_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(PRUNE_INTERVAL) => {}
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                    continue;
                }
            }
            if *stop_rx.borrow() {
                break;
            }
            let retention_days = current_config.read().await.config.monitor.retention_days;
            let now_ms = (unix_epoch_secs() * 1000.0).round() as i64;
            match run_batched_prune_pass(
                Arc::clone(&history),
                retention_days,
                now_ms,
                PRUNE_BATCH_SIZE,
                PRUNE_BATCH_PAUSE,
                &mut stop_rx,
            )
            .await
            {
                Ok((pruned, batches)) if pruned > 0 => {
                    tracing::info!(
                        pruned,
                        batches,
                        "background batched SQLite retention prune completed"
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "background SQLite retention prune failed");
                }
            }
        }
    })
}

/// Launch options for `river3d` daemon runtime.
#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub config_path: PathBuf,
    pub verbose: bool,
    pub stdout_status: bool,
    pub dry_run_override: bool,
    pub enable_ipc: bool,
}

struct RuntimeCommand {
    request: IpcRequest,
    reply: oneshot::Sender<Result<IpcPayload, String>>,
}

struct WebHandle {
    url: String,
    stop_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl WebHandle {
    async fn stop(self) {
        let _ = self.stop_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(3), self.task).await;
    }
}

struct ExtraDeviceState {
    cfg: ExtraDeviceConfig,
    engine: MonitorEngine,
    snapshot: LiveSnapshot,
    last_sample_ms: Option<u64>,
}

struct RuntimeCtx {
    loaded: LoadedConfig,
    dry_run_override: bool,
    state_file: PathBuf,
    policy: Policy,
    engine: MonitorEngine,
    extra_states: Vec<ExtraDeviceState>,
    executor: ShutdownExecutor,
    dispatcher: Arc<NotificationDispatcher>,
    history: Arc<Mutex<HistoryStore>>,
    read_history: Arc<Mutex<HistoryStore>>,
    push_tx: broadcast::Sender<PushEvent>,
    shared_status: Arc<RwLock<DaemonStatus>>,
    current_config: Arc<RwLock<LoadedConfig>>,
    web_handle: Option<WebHandle>,
    primary_snapshot: LiveSnapshot,
    last_grid_observed_epoch: Option<f64>,
    origin: Instant,
}

/// Runs the full headless `river3d` daemon until stopped via IPC or Ctrl+C.
pub async fn run_daemon(opts: DaemonOptions) -> anyhow::Result<()> {
    let mut loaded = Config::load(&opts.config_path)?;
    if opts.dry_run_override {
        loaded.config.safety.dry_run = true;
    }

    let _instance_guard = InstanceGuard::try_acquire(&loaded.path)?;

    let (push_tx, _) = broadcast::channel::<PushEvent>(256);
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let log_path = loaded.resolve_path(&loaded.config.monitor.log_file);
    let log_stream = LogStream::default();
    let log_push_tx = push_tx.clone();
    log_stream.add_hook(Arc::new(move |ev| {
        let _ = log_push_tx.send(PushEvent::LogLine {
            ts_epoch: ev.ts_epoch,
            level: ev.level.clone(),
            target: ev.target.clone(),
            message: ev.message.clone(),
        });
    }));
    init_logging_with_stream(Some(&log_path), opts.verbose, log_stream)?;

    log_secret_issues(&loaded);

    let db_path = loaded.resolve_path(&loaded.config.monitor.db_file);
    let history = Arc::new(Mutex::new(HistoryStore::open(&db_path)?));
    import_v2_csv_if_needed(&loaded, &history);
    let read_history = match HistoryStore::open_reader(&db_path) {
        Ok(reader) => Arc::new(Mutex::new(reader)),
        Err(err) => {
            tracing::warn!(error = %err, "failed to open dedicated SQLite reader; falling back to write store");
            Arc::clone(&history)
        }
    };

    let origin = Instant::now();
    let policy = loaded.to_core_policy()?;
    let mut engine = MonitorEngine::new(policy.clone())?;
    let state_file = loaded.resolve_path(&loaded.config.monitor.state_file);
    let last_grid_observed_epoch = restore_initial_display_grid(&loaded, &state_file, &mut engine);

    let extra_states = build_extra_states(&policy, &loaded.config.devices);

    let executor = ShutdownExecutor::new(
        state_file.clone(),
        loaded.config.safety.clone(),
        Arc::new(OsCommandRunner),
    );
    engine.set_shutdown_latched(executor.is_latched());
    if !executor.apply_error().is_empty() {
        tracing::error!(error = %executor.apply_error(), "shutdown config disarm error on startup");
    }

    let audit_history = Arc::clone(&history);
    let audit_push_tx = push_tx.clone();
    let audit_hook: AuditHook = Arc::new(move |mut rec| {
        if let Ok(store) = audit_history.lock() {
            if let Ok(id) = store.insert_notify_audit(&rec) {
                rec.id = id;
            }
        }
        let _ = audit_push_tx.send(PushEvent::NotifyResult(rec));
    });

    let dispatcher = Arc::new(NotificationDispatcher::with_backend(
        loaded.config.push.clone(),
        loaded.effective_channels(),
        DispatcherConfig::default(),
        Arc::new(HttpChannelSender::new()),
        Some(audit_hook),
    ));

    if loaded.config.monitor.notify_on_start {
        let start_notice = Notice {
            scope: policy.scope.clone(),
            kind: NoticeKind::Startup,
            level: NoticeLevel::Info,
            title: format!("🚀 {} 供电监控 V3 已启动", policy.device_name),
            body: format!(
                "采集源：{}\n配置文件：{}",
                loaded.config.ecoflow.source,
                loaded.path.display()
            ),
            urgent: false,
        };
        emit_notice(&dispatcher, &history, &push_tx, start_notice);
    }

    let initial_source = resolve_source(&loaded.config).unwrap_or(Source::Ble);
    let initial_primary = empty_snapshot(
        &loaded,
        initial_source,
        engine.current_confirmed_grid(),
        executor.status(unix_epoch_secs()).active_deadline_epoch,
    );
    let initial_status = DaemonStatus {
        version: VERSION.to_string(),
        pid: std::process::id(),
        uptime_secs: 0,
        config_path: loaded.path.to_string_lossy().into_owned(),
        primary: initial_primary.clone(),
        extras: extra_states.iter().map(|e| e.snapshot.clone()).collect(),
        shutdown: executor.status(unix_epoch_secs()),
        active_source: initial_source.label().to_string(),
        web_url: None,
    };

    let shared_status = Arc::new(RwLock::new(initial_status));
    let current_config = Arc::new(RwLock::new(loaded.clone()));

    let web_handle = maybe_start_web_server(
        &loaded,
        Arc::clone(&shared_status),
        push_tx.clone(),
        Arc::clone(&read_history),
    )
    .await;

    {
        let mut st = shared_status.write().await;
        st.web_url = web_handle.as_ref().map(|w| w.url.clone());
    }

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<RuntimeCommand>(32);
    let _cmd_keepalive = cmd_tx.clone();

    let ipc_task = if opts.enable_ipc {
        let pipe_name = pipe_name_for_config(&loaded.path);
        tracing::info!(pipe = %pipe_name, "starting Named Pipe IPC server");
        let handler: Arc<dyn RpcHandler> = Arc::new(DaemonRpcHandler {
            origin,
            status: Arc::clone(&shared_status),
            config: Arc::clone(&current_config),
            history: Arc::clone(&history),
            read_history: Arc::clone(&read_history),
            push_tx: push_tx.clone(),
            stop_tx: stop_tx.clone(),
            cmd_tx,
        });
        let ipc_push = push_tx.clone();
        let ipc_stop = stop_rx.clone();
        Some(tokio::spawn(async move {
            if let Err(err) = IpcServer::serve(pipe_name, handler, ipc_push, ipc_stop).await {
                tracing::error!(error = %err, "IPC server terminated with error");
            }
        }))
    } else {
        None
    };

    let prune_task = spawn_background_pruner(
        Arc::clone(&history),
        Arc::clone(&current_config),
        stop_rx.clone(),
    );

    let mut ctx = RuntimeCtx {
        loaded,
        dry_run_override: opts.dry_run_override,
        state_file,
        policy,
        engine,
        extra_states,
        executor,
        dispatcher,
        history,
        read_history,
        push_tx,
        shared_status,
        current_config,
        web_handle,
        primary_snapshot: initial_primary,
        last_grid_observed_epoch,
        origin,
    };

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    let supervisor_res = match start_supervisor_with_retry(
        &mut ctx,
        &mut stop_rx,
        &stop_tx,
        &mut cmd_rx,
        &mut ctrl_c,
    )
    .await
    {
        Ok(Some(sup)) => Ok(sup),
        Ok(None) => Err(None),
        Err(err) => Err(Some(err)),
    };

    let mut supervisor = match supervisor_res {
        Ok(sup) => sup,
        Err(maybe_err) => {
            let _ = stop_tx.send(true);
            if let Some(wh) = ctx.web_handle.take() {
                wh.stop().await;
            }
            if let Some(handle) = ipc_task {
                let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), prune_task).await;
            ctx.dispatcher.shutdown(Duration::from_secs(5)).await;
            return match maybe_err {
                Some(err) => Err(err),
                None => Ok(()),
            };
        }
    };

    let mut next_tick = tokio::time::Instant::now();
    let mut last_digest_date: Option<NaiveDate> = None;
    let mut stdout_broken = false;

    loop {
        if *stop_rx.borrow() {
            break;
        }

        tokio::select! {
            _ = &mut ctrl_c => {
                tracing::info!("received Ctrl+C; shutting down daemon");
                let _ = stop_tx.send(true);
                break;
            }
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                let outcome = handle_runtime_command(cmd.request, &mut ctx, Some(&mut supervisor)).await;
                let _ = cmd.reply.send(outcome);
            }
            _ = tokio::time::sleep_until(next_tick) => {
                let now_ms = monotonic_ms(ctx.origin);
                let now_epoch = unix_epoch_secs();
                let local_now = Local::now();
                let local_hm = (local_now.hour() as u8, local_now.minute() as u8);

                if !ctx.executor.apply_error().is_empty()
                    && ctx.executor.status(now_epoch).active_deadline_epoch.is_some()
                {
                    if let Some(notice) = ctx.executor.reconcile_config() {
                        emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
                    }
                    ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
                }

                let shutdown_armed =
                    ctx.loaded.config.safety.auto_shutdown || ctx.executor.is_latched();

                match supervisor
                    .read_primary(now_ms, ctx.policy.max_age_ms, shutdown_armed)
                    .await
                {
                    Ok((Some(reading), heartbeat_online)) => {
                        for frame in &reading.intervening {
                            if let Err(err) = ctx.engine.observe_intervening(
                                reading.channel,
                                *frame,
                                now_ms,
                                heartbeat_online,
                            ) {
                                tracing::debug!(error = %err, "intervening frame rejected");
                            }
                        }

                        match ctx.engine.tick(
                            reading.channel,
                            reading.metrics,
                            now_ms,
                            heartbeat_online,
                            Some(local_hm),
                        ) {
                            Ok(tick) => {
                                for notice in &tick.notices {
                                    emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice.clone());
                                }

                                handle_shutdown_intent(
                                    &tick,
                                    heartbeat_online,
                                    &supervisor,
                                    &mut ctx,
                                    &stop_rx,
                                );

                                ctx.primary_snapshot = snapshot_from_tick(
                                    &ctx.loaded,
                                    &tick,
                                    &ctx.engine,
                                    &ctx.executor,
                                    now_epoch,
                                    &local_now,
                                );

                                if tick.fresh {
                                    if tick.grid_fresh {
                                        ctx.last_grid_observed_epoch = Some(now_epoch);
                                    }
                                    if let Ok(store) = ctx.history.lock() {
                                        if let Err(err) = store.insert_sample(&ctx.primary_snapshot) {
                                            tracing::warn!(error = %err, "failed to insert primary sample");
                                        }
                                    }
                                    persist_monitor_state(
                                        &ctx.state_file,
                                        &ctx.loaded,
                                        &ctx.primary_snapshot,
                                        &tick,
                                        now_epoch,
                                        ctx.last_grid_observed_epoch,
                                    );
                                }

                                if opts.stdout_status && !stdout_broken {
                                    let line = replay::status_epoch(&tick, now_epoch);
                                    if write_stdout_line(&line).is_err() {
                                        stdout_broken = true;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "primary monitor tick rejected");
                            }
                        }
                    }
                    Ok((None, heartbeat_online)) => {
                        cancel_on_heartbeat_if_needed(heartbeat_online, &supervisor, &mut ctx);
                        record_primary_failure(&mut ctx, now_ms, now_epoch, local_hm);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "primary telemetry read error");
                        cancel_on_heartbeat_if_needed(false, &supervisor, &mut ctx);
                        record_primary_failure(&mut ctx, now_ms, now_epoch, local_hm);
                    }
                }

                poll_extra_devices(&mut supervisor, &mut ctx, now_ms, now_epoch, local_hm, &local_now);

                maybe_send_daily_digest(&ctx, &local_now, &mut last_digest_date, now_epoch);

                publish_status(&ctx, supervisor.primary_source(), now_epoch).await;

                let fast_tick = supervisor.heartbeat_online(Instant::now())
                    || ctx.loaded.config.safety.auto_shutdown
                    || ctx.executor.is_latched();
                let interval = if fast_tick {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(ctx.loaded.config.monitor.poll_seconds.max(3))
                };
                next_tick = tokio::time::Instant::now() + interval;
            }
        }
    }

    let _ = stop_tx.send(true);
    if let Some(wh) = ctx.web_handle.take() {
        wh.stop().await;
    }
    if let Some(handle) = ipc_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), prune_task).await;
    supervisor.stop_all().await;
    ctx.dispatcher.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

struct DaemonRpcHandler {
    origin: Instant,
    status: Arc<RwLock<DaemonStatus>>,
    config: Arc<RwLock<LoadedConfig>>,
    history: Arc<Mutex<HistoryStore>>,
    read_history: Arc<Mutex<HistoryStore>>,
    push_tx: broadcast::Sender<PushEvent>,
    stop_tx: watch::Sender<bool>,
    cmd_tx: mpsc::Sender<RuntimeCommand>,
}

impl RpcHandler for DaemonRpcHandler {
    fn handle(
        &self,
        req: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Result<IpcPayload, String>> + Send + '_>> {
        Box::pin(async move {
            match req {
                IpcRequest::Ping => Ok(IpcPayload::Pong {
                    version: VERSION.to_string(),
                    pid: std::process::id(),
                    uptime_secs: self.origin.elapsed().as_secs(),
                }),
                IpcRequest::GetStatus => Ok(IpcPayload::Status(self.status.read().await.clone())),
                IpcRequest::Subscribe => {
                    Ok(IpcPayload::Subscribed(self.status.read().await.clone()))
                }
                IpcRequest::ReloadConfig
                | IpcRequest::CancelShutdown
                | IpcRequest::TriggerDrill
                | IpcRequest::SwitchSource { .. } => {
                    let (tx, rx) = oneshot::channel();
                    self.cmd_tx
                        .send(RuntimeCommand {
                            request: req,
                            reply: tx,
                        })
                        .await
                        .map_err(|_| "daemon runtime loop closed".to_string())?;
                    rx.await
                        .map_err(|_| "daemon runtime dropped reply".to_string())?
                }
                IpcRequest::ScanBle { timeout_secs } => {
                    let secs = timeout_secs.clamp(1, 30);
                    let devices = scan_ble_devices(Duration::from_secs(secs))
                        .await
                        .map_err(|e| e.to_string())?;
                    let mapped = devices
                        .into_iter()
                        .map(|d| BleDeviceInfo {
                            name: d.name,
                            address: d.address,
                            rssi: d.rssi,
                            is_ecoflow: d.is_ecoflow,
                        })
                        .collect();
                    Ok(IpcPayload::BleScan(mapped))
                }
                IpcRequest::TestNotify { channel } => {
                    let loaded = self.config.read().await.clone();
                    let channels = loaded.effective_channels();
                    let mut rec = send_test_notify(
                        &loaded.config.push,
                        &channels,
                        channel.as_deref(),
                        "River3Monitor V3 测试通知",
                        "来自守护进程 IPC 的测试推送。",
                    )
                    .await;
                    if let Ok(store) = self.history.lock() {
                        if let Ok(id) = store.insert_notify_audit(&rec) {
                            rec.id = id;
                        }
                    }
                    let _ = self.push_tx.send(PushEvent::NotifyResult(rec.clone()));
                    Ok(IpcPayload::NotifyAudit(vec![rec]))
                }
                IpcRequest::QueryHistory {
                    device_id,
                    hours,
                    max_points,
                } => {
                    let history = Arc::clone(&self.read_history);
                    let now_epoch = unix_epoch_secs();
                    let resp = tokio::task::spawn_blocking(move || {
                        let store = history
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        store.query_history(device_id.as_deref(), hours, max_points, now_epoch)
                    })
                    .await
                    .map_err(|e| format!("history task failed: {e}"))?
                    .map_err(|e| e.to_string())?;
                    Ok(IpcPayload::History(resp))
                }
                IpcRequest::QueryEvents { device_id, limit } => {
                    let history = Arc::clone(&self.read_history);
                    let events = tokio::task::spawn_blocking(move || {
                        let store = history
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        store.query_events(device_id.as_deref(), limit)
                    })
                    .await
                    .map_err(|e| format!("events task failed: {e}"))?
                    .map_err(|e| e.to_string())?;
                    Ok(IpcPayload::Events(events))
                }
                IpcRequest::QueryNotifyAudit { limit } => {
                    let history = Arc::clone(&self.read_history);
                    let audits = tokio::task::spawn_blocking(move || {
                        let store = history
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        store.query_notify_audit(limit)
                    })
                    .await
                    .map_err(|e| format!("notify audit task failed: {e}"))?
                    .map_err(|e| e.to_string())?;
                    Ok(IpcPayload::NotifyAudit(audits))
                }
                IpcRequest::RunDoctor { fix, notify } => {
                    let loaded = self.config.read().await.clone();
                    let report = run_doctor(&loaded, fix, notify).await;
                    Ok(IpcPayload::Doctor(report))
                }
                IpcRequest::StopDaemon => {
                    let _ = self.stop_tx.send(true);
                    Ok(IpcPayload::Ack {
                        message: "daemon stopping".to_string(),
                    })
                }
            }
        })
    }
}

fn log_secret_issues(loaded: &LoadedConfig) {
    for warn in &loaded.secret_warnings {
        tracing::warn!(warning = %warn, "DPAPI secret warning during config load");
    }
    if loaded.secret_failed("heartbeat.token") {
        tracing::error!("heartbeat.token DPAPI decryption failed; refusing to accept encrypted ciphertext as valid token");
    }
}

async fn handle_runtime_command(
    req: IpcRequest,
    ctx: &mut RuntimeCtx,
    mut supervisor: Option<&mut SourceSupervisor>,
) -> Result<IpcPayload, String> {
    let now_epoch = unix_epoch_secs();
    match req {
        IpcRequest::ReloadConfig => {
            let mut new_loaded = match Config::load(&ctx.loaded.path) {
                Ok(cfg) => cfg,
                Err(err) => {
                    let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                        ok: false,
                        error: Some(err.to_string()),
                    });
                    return Err(format!("reload config failed: {err}"));
                }
            };
            if ctx.dry_run_override {
                new_loaded.config.safety.dry_run = true;
            }
            let new_policy = match new_loaded.to_core_policy() {
                Ok(p) => p,
                Err(err) => {
                    let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                        ok: false,
                        error: Some(err.to_string()),
                    });
                    return Err(format!("invalid policy: {err}"));
                }
            };

            log_secret_issues(&new_loaded);

            let transport_restarted = if let Some(sup) = supervisor.as_deref_mut() {
                match sup.reconfigure(&new_loaded.config).await {
                    Ok(restarted) => restarted,
                    Err(err) => {
                        let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                            ok: false,
                            error: Some(err.to_string()),
                        });
                        return Err(format!("reconfigure telemetry source failed: {err}"));
                    }
                }
            } else {
                false
            };

            if let Err(err) = ctx.engine.update_policy(new_policy.clone()) {
                let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                    ok: false,
                    error: Some(err.to_string()),
                });
                return Err(format!("update policy failed: {err}"));
            }
            if transport_restarted {
                ctx.engine
                    .restore_display_grid(ctx.engine.current_confirmed_grid());
            }
            if new_loaded.config.ecoflow.device_sn.trim()
                != ctx.loaded.config.ecoflow.device_sn.trim()
            {
                ctx.last_grid_observed_epoch = None;
                ctx.engine.set_manual_shutdown_suppressed(false);
            }

            if new_loaded.config.devices != ctx.loaded.config.devices {
                ctx.extra_states = build_extra_states(&new_policy, &new_loaded.config.devices);
            } else {
                for extra in &mut ctx.extra_states {
                    let ep = extra_policy(&new_policy, &extra.cfg);
                    if let Err(err) = extra.engine.update_policy(ep) {
                        tracing::warn!(device = %extra.cfg.name, error = %err, "failed to update extra device policy");
                    }
                }
            }

            if let Some(notice) = ctx.executor.update_config(new_loaded.config.safety.clone()) {
                emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
            }
            ctx.engine.set_shutdown_latched(ctx.executor.is_latched());

            ctx.dispatcher.update_config(
                new_loaded.config.push.clone(),
                new_loaded.effective_channels(),
            );

            let web_secret_failed = new_loaded.secret_failed("web.token");
            let web_needs_restart = new_loaded.config.web != ctx.loaded.config.web
                || (new_loaded.config.web.enabled && web_secret_failed && ctx.web_handle.is_some())
                || (new_loaded.config.web.enabled
                    && !web_secret_failed
                    && ctx.web_handle.is_none());
            if web_needs_restart {
                if let Some(old_web) = ctx.web_handle.take() {
                    old_web.stop().await;
                }
                ctx.web_handle = maybe_start_web_server(
                    &new_loaded,
                    Arc::clone(&ctx.shared_status),
                    ctx.push_tx.clone(),
                    Arc::clone(&ctx.read_history),
                )
                .await;
            }

            ctx.policy = new_policy;
            ctx.loaded = new_loaded.clone();
            *ctx.current_config.write().await = new_loaded;

            let active_source = supervisor.as_deref().map_or_else(
                || resolve_source(&ctx.loaded.config).unwrap_or(Source::Ble),
                SourceSupervisor::primary_source,
            );
            publish_status(ctx, active_source, now_epoch).await;

            let apply_err = ctx.executor.apply_error().to_string();
            if !apply_err.is_empty() {
                let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                    ok: false,
                    error: Some(apply_err.clone()),
                });
                return Err(apply_err);
            }

            let _ = ctx.push_tx.send(PushEvent::ConfigReloaded {
                ok: true,
                error: None,
            });
            Ok(IpcPayload::Ack {
                message: "configuration reloaded".to_string(),
            })
        }
        IpcRequest::CancelShutdown => {
            let scope = ctx.policy.scope.clone();
            let active_dl = ctx.executor.status(now_epoch).active_deadline_epoch;
            let result_msg = if active_dl.is_some() {
                let notice = ctx.executor.cancel_pending("用户手动取消", &scope);
                ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
                if let Some(n) = notice {
                    let failed = n.level == NoticeLevel::Error;
                    let detail = if n.body.is_empty() {
                        n.title.clone()
                    } else {
                        n.body.clone()
                    };
                    emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, n);
                    if failed {
                        Err(detail)
                    } else {
                        Ok("shutdown countdown cancelled".to_string())
                    }
                } else {
                    Ok("no active owned shutdown countdown".to_string())
                }
            } else if ctx.loaded.config.safety.dry_run && ctx.executor.is_latched() {
                let _ = ctx.executor.cancel_pending("用户手动取消", &scope);
                ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
                Ok("shutdown drill cancelled".to_string())
            } else {
                let res = cancel_shutdown_manual(
                    &ctx.state_file,
                    &ctx.loaded.config.safety,
                    &OsCommandRunner,
                );
                ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
                res
            };

            if result_msg.is_ok() && ctx.engine.current_confirmed_grid() == Grid::Offline {
                ctx.engine.set_manual_shutdown_suppressed(true);
            }

            ctx.primary_snapshot.shutdown_deadline_epoch =
                ctx.executor.status(now_epoch).active_deadline_epoch;

            let active_source = supervisor.as_deref().map_or_else(
                || resolve_source(&ctx.loaded.config).unwrap_or(Source::Ble),
                SourceSupervisor::primary_source,
            );
            publish_status(ctx, active_source, now_epoch).await;

            result_msg.map(|message| IpcPayload::Ack { message })
        }
        IpcRequest::TriggerDrill => {
            let notice = ctx
                .executor
                .trigger_manual_drill(ctx.primary_snapshot.soc, &ctx.policy.scope);
            emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
            Ok(IpcPayload::Ack {
                message: "shutdown drill triggered".to_string(),
            })
        }
        IpcRequest::SwitchSource { source } => {
            let normalized = source.trim().to_ascii_lowercase();
            let source_changed = !ctx
                .loaded
                .config
                .ecoflow
                .source
                .eq_ignore_ascii_case(&normalized);
            if let Some(sup) = supervisor.as_deref_mut() {
                sup.switch_source(&normalized)
                    .await
                    .map_err(|e| format!("switch source failed: {e}"))?;
                if source_changed {
                    ctx.engine
                        .restore_display_grid(ctx.engine.current_confirmed_grid());
                }
            } else {
                let mut candidate = ctx.loaded.config.clone();
                candidate.ecoflow.source = normalized.clone();
                resolve_source(&candidate).map_err(|e| format!("switch source failed: {e}"))?;
            }
            ctx.loaded.config.ecoflow.source = normalized;
            *ctx.current_config.write().await = ctx.loaded.clone();

            let active_source = supervisor.as_deref().map_or_else(
                || resolve_source(&ctx.loaded.config).unwrap_or(Source::Ble),
                SourceSupervisor::primary_source,
            );
            publish_status(ctx, active_source, now_epoch).await;

            Ok(IpcPayload::Ack {
                message: format!("switched source to {}", active_source.label()),
            })
        }
        other => Err(format!("unsupported runtime command: {other:?}")),
    }
}

fn import_v2_csv_if_needed(loaded: &LoadedConfig, history: &Arc<Mutex<HistoryStore>>) {
    let csv_path = loaded.resolve_path(&loaded.config.monitor.history_file);
    if !csv_path.is_file() {
        return;
    }
    let Ok(store) = history.lock() else {
        return;
    };
    if store.get_meta("v2_csv_imported").ok().flatten().is_some() {
        return;
    }
    match store.import_v2_csv(&csv_path) {
        Ok(rows) => {
            tracing::info!(rows, csv = %csv_path.display(), "imported V2 CSV history into SQLite");
        }
        Err(err) => {
            tracing::warn!(error = %err, csv = %csv_path.display(), "V2 CSV import failed");
        }
    }
}

fn restore_initial_display_grid(
    loaded: &LoadedConfig,
    state_file: &Path,
    engine: &mut MonitorEngine,
) -> Option<f64> {
    let Ok(Some(st)) = load_monitor_state(state_file) else {
        return None;
    };
    let expected_sn = loaded.config.ecoflow.device_sn.trim();
    let recorded_sn = st.sn.as_deref().map(str::trim).unwrap_or("");
    if recorded_sn != expected_sn {
        return None;
    }

    let expected_src = resolve_source(&loaded.config)
        .map(|s| s.label().to_string())
        .unwrap_or_else(|_| loaded.config.ecoflow.source.trim().to_ascii_lowercase());
    let src_matches = st
        .source
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(&expected_src));
    if !src_matches || st.offline == Some(true) {
        return None;
    }

    let now_epoch = unix_epoch_secs();
    let grid_observed_ts = st.grid_observed_at.or(st.updated_ts);
    let fresh = grid_observed_ts
        .is_some_and(|ts| ts.is_finite() && (now_epoch - ts).abs() < RESTORE_MAX_AGE_SECS);
    if !fresh {
        return None;
    }

    if let Some(grid_on) = st.grid_on {
        engine.restore_display_grid(if grid_on { Grid::Online } else { Grid::Offline });
        grid_observed_ts
    } else {
        None
    }
}

fn extra_policy(base: &Policy, dev: &ExtraDeviceConfig) -> Policy {
    let mut p = base.clone();
    p.device_name = if dev.name.trim().is_empty() {
        dev.sn.trim().to_string()
    } else {
        dev.name.trim().to_string()
    };
    p.scope = dev.sn.trim().to_string();
    p.auto_shutdown = false;
    p
}

fn build_extra_states(base: &Policy, devices: &[ExtraDeviceConfig]) -> Vec<ExtraDeviceState> {
    devices
        .iter()
        .filter_map(|dev| {
            let p = extra_policy(base, dev);
            match MonitorEngine::new(p.clone()) {
                Ok(engine) => {
                    let source = match dev.source.trim().to_ascii_lowercase().as_str() {
                        "public" => Source::Public,
                        _ => Source::App,
                    };
                    let snapshot = LiveSnapshot {
                        device_id: dev.sn.trim().to_string(),
                        device_name: p.device_name,
                        ts_epoch: 0.0,
                        sample_at_ms: None,
                        source,
                        source_generation: 0,
                        grid: Grid::Unknown,
                        observed_grid: Grid::Unknown,
                        grid_text: Grid::Unknown.zh_text().to_string(),
                        fresh: false,
                        offline: false,
                        outage_confirmed: false,
                        soc: None,
                        in_w: None,
                        ac_in_w: None,
                        pv_w: None,
                        out_w: None,
                        voltage: None,
                        temp_c: None,
                        batt_vol: None,
                        charge: None,
                        remain_min: None,
                        remain_text: fmt_minutes(None),
                        updated_local: String::new(),
                        shutdown_deadline_epoch: None,
                    };
                    Some(ExtraDeviceState {
                        cfg: dev.clone(),
                        engine,
                        snapshot,
                        last_sample_ms: None,
                    })
                }
                Err(err) => {
                    tracing::warn!(device = %dev.name, error = %err, "failed to create extra device engine");
                    None
                }
            }
        })
        .collect()
}

fn transport_config_changed(a: &Config, b: &Config) -> bool {
    a.ecoflow != b.ecoflow
        || a.ble != b.ble
        || a.heartbeat != b.heartbeat
        || a.monitor.http_timeout != b.monitor.http_timeout
        || a.devices != b.devices
        || a.monitor.poll_seconds != b.monitor.poll_seconds
}

async fn start_supervisor_with_retry<F>(
    ctx: &mut RuntimeCtx,
    stop_rx: &mut watch::Receiver<bool>,
    stop_tx: &watch::Sender<bool>,
    cmd_rx: &mut mpsc::Receiver<RuntimeCommand>,
    ctrl_c: &mut F,
) -> anyhow::Result<Option<SourceSupervisor>>
where
    F: Future<Output = std::io::Result<()>> + Unpin,
{
    let mut backoff = Duration::from_secs(5);
    loop {
        if *stop_rx.borrow() {
            return Ok(None);
        }

        let cfg_snapshot = ctx.loaded.config.clone();
        let base_dir = ctx.loaded.base_dir.clone();
        let start_fut = SourceSupervisor::start_in(&cfg_snapshot, ctx.origin, &base_dir);
        tokio::pin!(start_fut);

        let mut restart_now = false;
        let start_res = loop {
            tokio::select! {
                res = &mut start_fut => break Some(res),
                _ = &mut *ctrl_c => {
                    tracing::info!("received Ctrl+C during startup; shutting down daemon");
                    let _ = stop_tx.send(true);
                    return Ok(None);
                }
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        return Ok(None);
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    let prev_cfg = ctx.loaded.config.clone();
                    let outcome = handle_runtime_command(cmd.request, ctx, None).await;
                    let ok = outcome.is_ok();
                    let _ = cmd.reply.send(outcome);
                    if ok && transport_config_changed(&prev_cfg, &ctx.loaded.config) {
                        restart_now = true;
                        break None;
                    }
                }
            }
        };

        if restart_now {
            backoff = Duration::from_secs(5);
            continue;
        }

        match start_res {
            Some(Ok(sup)) => return Ok(Some(sup)),
            Some(Err(err @ TransportError::Config(_)))
            | Some(Err(err @ TransportError::Unsupported(_))) => {
                return Err(err.into());
            }
            Some(Err(err)) => {
                tracing::warn!(
                    error = %err,
                    retry_secs = backoff.as_secs(),
                    "initial telemetry source startup failed; retrying"
                );
            }
            None => continue,
        }

        let sleep_fut = tokio::time::sleep(backoff);
        tokio::pin!(sleep_fut);
        loop {
            tokio::select! {
                _ = &mut sleep_fut => {
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    break;
                }
                _ = &mut *ctrl_c => {
                    tracing::info!("received Ctrl+C during startup retry; shutting down daemon");
                    let _ = stop_tx.send(true);
                    return Ok(None);
                }
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        return Ok(None);
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    let prev_cfg = ctx.loaded.config.clone();
                    let outcome = handle_runtime_command(cmd.request, ctx, None).await;
                    let ok = outcome.is_ok();
                    let _ = cmd.reply.send(outcome);
                    if ok && transport_config_changed(&prev_cfg, &ctx.loaded.config) {
                        backoff = Duration::from_secs(5);
                        break;
                    }
                }
            }
        }
    }
}

async fn maybe_start_web_server(
    loaded: &LoadedConfig,
    status: Arc<RwLock<DaemonStatus>>,
    push_tx: broadcast::Sender<PushEvent>,
    read_history: Arc<Mutex<HistoryStore>>,
) -> Option<WebHandle> {
    if !loaded.config.web.enabled {
        return None;
    }
    if loaded.secret_failed("web.token") {
        tracing::error!(
            "web.token DPAPI decryption failed; refusing to start web server with raw ciphertext"
        );
        return None;
    }
    start_web_server(&loaded.config.web, status, push_tx, read_history).await
}

async fn start_web_server(
    cfg: &WebConfig,
    status: Arc<RwLock<DaemonStatus>>,
    push_tx: broadcast::Sender<PushEvent>,
    history: Arc<Mutex<HistoryStore>>,
) -> Option<WebHandle> {
    let bind = if cfg.bind.trim().is_empty() {
        "127.0.0.1"
    } else {
        cfg.bind.trim()
    };
    let listener = match TcpListener::bind((bind, cfg.port)).await {
        Ok(l) => l,
        Err(err) => {
            tracing::error!(bind, port = cfg.port, error = %err, "failed to bind web dashboard listener");
            return None;
        }
    };
    let local_addr = listener.local_addr().ok();
    let port = local_addr.map_or(cfg.port, |a| a.port());
    let host = if bind.contains(':') {
        format!("[{bind}]")
    } else {
        bind.to_string()
    };
    let url = format!("http://{host}:{port}/");
    tracing::info!(url = %url, protected = !cfg.token.is_empty(), "web dashboard started");

    let (web_stop_tx, web_stop_rx) = watch::channel(false);
    let state =
        WebState::new(status, push_tx, history, cfg.token.clone()).with_stop(web_stop_rx.clone());
    let task = tokio::spawn(async move {
        if let Err(err) = serve_web(listener, state, web_stop_rx).await {
            tracing::error!(error = %err, "web server terminated with error");
        }
    });

    Some(WebHandle {
        url,
        stop_tx: web_stop_tx,
        task,
    })
}

fn handle_shutdown_intent(
    tick: &TickOutput,
    heartbeat_online: bool,
    supervisor: &SourceSupervisor,
    ctx: &mut RuntimeCtx,
    stop_rx: &watch::Receiver<bool>,
) {
    match tick.shutdown_intent {
        Some(ShutdownIntent::Start) => {
            let soc = tick.metrics.soc.map_or(0.0, |d| d.value);
            let mut preflight_rejected = false;
            let origin = ctx.origin;
            let policy = &ctx.policy;
            let engine = &ctx.engine;
            let notice = ctx.executor.schedule_shutdown(soc, &policy.scope, || {
                let check_ms = monotonic_ms(origin);
                let max_age = policy.shutdown_max_age_ms.min(30_000);
                let soc_fresh_ok = tick.metrics.soc.is_some_and(|d| {
                    check_ms
                        .checked_sub(d.at_ms)
                        .is_some_and(|age| age <= max_age)
                        && d.value <= policy.shutdown_soc
                });
                let grid_fresh_ok = tick
                    .observed
                    .oldest(&tick.metrics)
                    .is_some_and(|at| check_ms.checked_sub(at).is_some_and(|age| age <= max_age));
                let ok = !*stop_rx.borrow()
                    && !engine.is_manual_shutdown_suppressed()
                    && tick.source.can_authorize_shutdown()
                    && !heartbeat_online
                    && !supervisor.heartbeat_online(Instant::now())
                    && tick.observed.grid == Grid::Offline
                    && grid_fresh_ok
                    && soc_fresh_ok
                    && (!policy.only_on_outage || tick.outage_confirmed);
                if !ok {
                    preflight_rejected = true;
                }
                ok
            });
            if preflight_rejected {
                ctx.engine
                    .restore_display_grid(ctx.engine.current_confirmed_grid());
            }
            ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
            if let Some(n) = notice {
                emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, n);
            }
        }
        Some(ShutdownIntent::Cancel) => {
            let notice = ctx.executor.cancel_pending("市电已恢复", &ctx.policy.scope);
            ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
            if let Some(n) = notice {
                emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, n);
            }
        }
        None => {}
    }
}

fn cancel_on_heartbeat_if_needed(
    heartbeat_online: bool,
    supervisor: &SourceSupervisor,
    ctx: &mut RuntimeCtx,
) {
    let hb_online = heartbeat_online || supervisor.heartbeat_online(Instant::now());
    if hb_online && ctx.executor.is_latched() && ctx.policy.cancel_on_power_restored {
        if let Some(notice) = ctx
            .executor
            .cancel_pending("市电心跳已恢复", &ctx.policy.scope)
        {
            emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
        }
        ctx.engine.set_shutdown_latched(ctx.executor.is_latched());
    }
}

fn record_primary_failure(ctx: &mut RuntimeCtx, now_ms: u64, now_epoch: f64, local_hm: (u8, u8)) {
    if let Some(notice) = ctx.engine.record_read_failure(now_ms, Some(local_hm)) {
        emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
    }
    ctx.primary_snapshot.offline = ctx.engine.is_offline_display();
    ctx.primary_snapshot.fresh = false;
    if ctx.primary_snapshot.offline {
        ctx.primary_snapshot.grid_text = "通信中断".to_string();
    }
    ctx.primary_snapshot.shutdown_deadline_epoch =
        ctx.executor.status(now_epoch).active_deadline_epoch;
}

fn poll_extra_devices(
    supervisor: &mut SourceSupervisor,
    ctx: &mut RuntimeCtx,
    now_ms: u64,
    now_epoch: f64,
    local_hm: (u8, u8),
    local_now: &chrono::DateTime<Local>,
) {
    for worker in supervisor.extra_devices() {
        let wname = worker.name().to_string();
        let Some(state) = ctx.extra_states.iter_mut().find(|s| s.cfg.name == wname) else {
            continue;
        };
        match worker.read_cached(now_ms, ctx.policy.max_age_ms) {
            Some(reading) => {
                for frame in &reading.intervening {
                    let is_new = frame.latest().is_some_and(|at| match state.last_sample_ms {
                        None => true,
                        Some(prev) => at > prev,
                    });
                    if is_new {
                        let _ = state.engine.observe_intervening(
                            reading.channel,
                            *frame,
                            now_ms,
                            false,
                        );
                    }
                }
                state.last_sample_ms = Some(reading.received_at_ms);
                if let Ok(tick) = state.engine.tick(
                    reading.channel,
                    reading.metrics,
                    now_ms,
                    false,
                    Some(local_hm),
                ) {
                    for notice in &tick.notices {
                        emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice.clone());
                    }
                    state.snapshot = build_snapshot_fields(
                        state.cfg.sn.trim().to_string(),
                        state.cfg.name.clone(),
                        &tick,
                        &state.engine,
                        ctx.executor.status(now_epoch).active_deadline_epoch,
                        now_epoch,
                        local_now,
                    );
                    if tick.fresh {
                        if let Ok(store) = ctx.history.lock() {
                            let _ = store.insert_sample(&state.snapshot);
                        }
                    }
                }
            }
            None => {
                if let Some(notice) = state.engine.record_read_failure(now_ms, Some(local_hm)) {
                    emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
                }
                state.snapshot.offline = state.engine.is_offline_display();
                state.snapshot.fresh = false;
                if state.snapshot.offline {
                    state.snapshot.grid_text = "通信中断".to_string();
                }
            }
        }
    }
}

fn maybe_send_daily_digest(
    ctx: &RuntimeCtx,
    local_now: &chrono::DateTime<Local>,
    last_digest_date: &mut Option<NaiveDate>,
    now_epoch: f64,
) {
    let digest_hour = ctx.loaded.config.monitor.digest_hour;
    if digest_hour < 0 || local_now.hour() as i32 != digest_hour {
        return;
    }
    let today = local_now.date_naive();
    if *last_digest_date == Some(today) {
        return;
    }

    let dev_filter = (!ctx.primary_snapshot.device_id.trim().is_empty())
        .then_some(ctx.primary_snapshot.device_id.as_str());
    let text = match ctx.history.lock() {
        Ok(store) => match store.digest_text(dev_filter, 24.0, now_epoch) {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!(error = %err, "failed to build daily digest");
                return;
            }
        },
        Err(_) => return,
    };

    *last_digest_date = Some(today);
    let notice = Notice {
        scope: ctx.loaded.config.ecoflow.device_sn.trim().to_string(),
        kind: NoticeKind::Digest,
        level: NoticeLevel::Info,
        title: format!("📊 {} 每日供电日报", ctx.primary_snapshot.device_name),
        body: text,
        urgent: false,
    };
    emit_notice(&ctx.dispatcher, &ctx.history, &ctx.push_tx, notice);
}

async fn publish_status(ctx: &RuntimeCtx, active_source: Source, now_epoch: f64) {
    let status = DaemonStatus {
        version: VERSION.to_string(),
        pid: std::process::id(),
        uptime_secs: ctx.origin.elapsed().as_secs(),
        config_path: ctx.loaded.path.to_string_lossy().into_owned(),
        primary: ctx.primary_snapshot.clone(),
        extras: ctx
            .extra_states
            .iter()
            .map(|e| e.snapshot.clone())
            .collect(),
        shutdown: ctx.executor.status(now_epoch),
        active_source: active_source.label().to_string(),
        web_url: ctx.web_handle.as_ref().map(|w| w.url.clone()),
    };
    *ctx.shared_status.write().await = status.clone();
    let _ = ctx.push_tx.send(PushEvent::StatusUpdate(Box::new(status)));
}

fn emit_notice(
    dispatcher: &Arc<NotificationDispatcher>,
    history: &Arc<Mutex<HistoryStore>>,
    push_tx: &broadcast::Sender<PushEvent>,
    notice: Notice,
) {
    let now_ms = (unix_epoch_secs() * 1000.0).round() as i64;
    if let Ok(store) = history.lock() {
        if let Ok(ev) = store.insert_event(
            &notice.scope,
            notice_kind_str(notice.kind),
            notice_level_str(notice.level),
            &notice.title,
            &notice.body,
            now_ms,
        ) {
            let _ = push_tx.send(PushEvent::DeviceEvent(ev));
        }
    }
    let _ = dispatcher.submit(notice);
}

fn empty_snapshot(
    loaded: &LoadedConfig,
    source: Source,
    grid: Grid,
    shutdown_deadline_epoch: Option<f64>,
) -> LiveSnapshot {
    let device_name = if loaded.config.ecoflow.device_name_match.trim().is_empty() {
        "RIVER 3".to_string()
    } else {
        loaded.config.ecoflow.device_name_match.trim().to_string()
    };
    let device_id = if loaded.config.ecoflow.device_sn.trim().is_empty() {
        device_name.clone()
    } else {
        loaded.config.ecoflow.device_sn.trim().to_string()
    };
    LiveSnapshot {
        device_id,
        device_name,
        ts_epoch: unix_epoch_secs(),
        sample_at_ms: None,
        source,
        source_generation: 0,
        grid,
        observed_grid: Grid::Unknown,
        grid_text: grid.zh_text().to_string(),
        fresh: false,
        offline: false,
        outage_confirmed: false,
        soc: None,
        in_w: None,
        ac_in_w: None,
        pv_w: None,
        out_w: None,
        voltage: None,
        temp_c: None,
        batt_vol: None,
        charge: None,
        remain_min: None,
        remain_text: fmt_minutes(None),
        updated_local: String::new(),
        shutdown_deadline_epoch,
    }
}

fn snapshot_from_tick(
    loaded: &LoadedConfig,
    tick: &TickOutput,
    engine: &MonitorEngine,
    executor: &ShutdownExecutor,
    now_epoch: f64,
    local_now: &chrono::DateTime<Local>,
) -> LiveSnapshot {
    let device_name = if loaded.config.ecoflow.device_name_match.trim().is_empty() {
        "RIVER 3".to_string()
    } else {
        loaded.config.ecoflow.device_name_match.trim().to_string()
    };
    let device_id = if loaded.config.ecoflow.device_sn.trim().is_empty() {
        device_name.clone()
    } else {
        loaded.config.ecoflow.device_sn.trim().to_string()
    };
    build_snapshot_fields(
        device_id,
        device_name,
        tick,
        engine,
        executor.status(now_epoch).active_deadline_epoch,
        now_epoch,
        local_now,
    )
}

fn build_snapshot_fields(
    device_id: String,
    device_name: String,
    tick: &TickOutput,
    engine: &MonitorEngine,
    shutdown_deadline_epoch: Option<f64>,
    now_epoch: f64,
    local_now: &chrono::DateTime<Local>,
) -> LiveSnapshot {
    let offline = engine.is_offline_display();
    let remain_min = tick
        .estimated_remain_min
        .or_else(|| tick.metrics.remain_min.map(|d| d.value));
    LiveSnapshot {
        device_id,
        device_name,
        ts_epoch: now_epoch,
        sample_at_ms: tick.metrics.latest(),
        source: tick.source,
        source_generation: tick.generation,
        grid: tick.confirmed,
        observed_grid: tick.observed.grid,
        grid_text: if offline {
            "通信中断".to_string()
        } else {
            tick.confirmed.zh_text().to_string()
        },
        fresh: tick.fresh,
        offline,
        outage_confirmed: tick.outage_confirmed,
        soc: tick.metrics.soc.map(|d| d.value),
        in_w: tick.metrics.input_power(),
        ac_in_w: tick.metrics.ac_power.map(|d| d.value),
        pv_w: tick.metrics.solar.map(|d| d.value),
        out_w: tick.metrics.output.map(|d| d.value),
        voltage: tick.metrics.voltage.map(|d| d.value),
        temp_c: tick.metrics.temp_c.map(|d| d.value),
        batt_vol: tick.metrics.batt_vol.map(|d| d.value),
        charge: tick.metrics.charge.map(|d| d.value),
        remain_min,
        remain_text: fmt_minutes(remain_min),
        updated_local: local_now.format("%Y-%m-%d %H:%M:%S").to_string(),
        shutdown_deadline_epoch,
    }
}

fn persist_monitor_state(
    state_file: &Path,
    loaded: &LoadedConfig,
    snap: &LiveSnapshot,
    tick: &TickOutput,
    now_epoch: f64,
    last_grid_observed_epoch: Option<f64>,
) {
    let st = MonitorStateJson {
        grid_on: tick.confirmed.as_bool(),
        offline: Some(snap.offline),
        updated_at: Some(snap.updated_local.clone()),
        updated_ts: Some(now_epoch),
        grid_observed_at: last_grid_observed_epoch,
        device: Some(snap.device_name.clone()),
        sn: Some(loaded.config.ecoflow.device_sn.trim().to_string()),
        source: Some(tick.source.label().to_string()),
    };
    if let Err(err) = save_monitor_state(state_file, &st) {
        tracing::warn!(error = %err, "failed to persist monitor_state.json");
    }
}

fn write_stdout_line(line: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

fn unix_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn notice_kind_str(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Outage => "outage",
        NoticeKind::Recovery => "recovery",
        NoticeKind::LowBattery => "low_battery",
        NoticeKind::Offline => "offline",
        NoticeKind::Shutdown => "shutdown",
        NoticeKind::Digest => "digest",
        NoticeKind::Startup => "startup",
        NoticeKind::Test => "test",
    }
}

fn notice_level_str(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::Info => "info",
        NoticeLevel::Success => "success",
        NoticeLevel::Warning => "warning",
        NoticeLevel::Error => "error",
    }
}
