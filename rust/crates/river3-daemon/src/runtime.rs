//! Full headless River3Monitor V3 daemon runtime, tick orchestrator, IPC RPC handler, and lifecycle manager.

use crate::doctor::run_doctor;
use crate::instance::InstanceGuard;
use crate::ipc_server::{IpcServer, RpcHandler};
use crate::shutdown::{cancel_shutdown_manual, OsCommandRunner, ShutdownExecutor};
use crate::web::{serve_web, WebState};
use chrono::{Local, NaiveDate, Timelike};
use river3_core::alerts::{Notice, NoticeKind, NoticeLevel};
use river3_core::grid::Grid;
use river3_core::monitor::{LiveSnapshot, MonitorEngine, Policy, ShutdownIntent, Source, TickOutput};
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
const RESTORE_MAX_AGE_SECS: f64 = 600.0;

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

    for warn in &loaded.secret_warnings {
        tracing::warn!(warning = %warn, "DPAPI secret warning during config load");
    }

    let db_path = loaded.resolve_path(&loaded.config.monitor.db_file);
    let history = Arc::new(Mutex::new(HistoryStore::open(&db_path)?));
    import_v2_csv_if_needed(&loaded, &history);

    let origin = Instant::now();
    let mut policy = loaded.to_core_policy()?;
    let mut engine = MonitorEngine::new(policy.clone())?;
    let state_file = loaded.resolve_path(&loaded.config.monitor.state_file);
    restore_initial_display_grid(&loaded, &state_file, &mut engine);

    let mut extra_states = build_extra_states(&policy, &loaded.config.devices);

    let mut executor = ShutdownExecutor::new(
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

    let Some(mut supervisor) = start_supervisor_with_retry(&loaded, origin, &mut stop_rx).await?
    else {
        dispatcher.shutdown(Duration::from_secs(5)).await;
        return Ok(());
    };

    let initial_source = supervisor.primary_source();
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
        primary: initial_primary,
        extras: extra_states.iter().map(|e| e.snapshot.clone()).collect(),
        shutdown: executor.status(unix_epoch_secs()),
        active_source: initial_source.label().to_string(),
        web_url: None,
    };

    let shared_status = Arc::new(RwLock::new(initial_status));
    let current_config = Arc::new(RwLock::new(loaded.clone()));

    let mut web_handle = if loaded.config.web.enabled {
        start_web_server(
            &loaded.config.web,
            Arc::clone(&shared_status),
            push_tx.clone(),
            Arc::clone(&history),
        )
        .await
    } else {
        None
    };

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

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    let mut next_tick = tokio::time::Instant::now();
    let mut last_prune = Instant::now();
    let mut last_digest_date: Option<NaiveDate> = None;
    let mut stdout_broken = false;
    let mut primary_snapshot = shared_status.read().await.primary.clone();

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
                let outcome = handle_runtime_command(
                    cmd.request,
                    &mut loaded,
                    opts.dry_run_override,
                    &state_file,
                    &mut policy,
                    &mut engine,
                    &mut extra_states,
                    &mut executor,
                    &mut supervisor,
                    &dispatcher,
                    &history,
                    &push_tx,
                    &shared_status,
                    &current_config,
                    &mut web_handle,
                    &mut primary_snapshot,
                    origin,
                )
                .await;
                let _ = cmd.reply.send(outcome);
            }
            _ = tokio::time::sleep_until(next_tick) => {
                let now_ms = monotonic_ms(origin);
                let now_epoch = unix_epoch_secs();
                let local_now = Local::now();
                let local_hm = (local_now.hour() as u8, local_now.minute() as u8);
                let shutdown_armed = loaded.config.safety.auto_shutdown || executor.is_latched();

                match supervisor
                    .read_primary(now_ms, policy.max_age_ms, shutdown_armed)
                    .await
                {
                    Ok((Some(reading), heartbeat_online)) => {
                        for frame in &reading.intervening {
                            if let Err(err) = engine.observe_intervening(
                                reading.channel,
                                *frame,
                                now_ms,
                                heartbeat_online,
                            ) {
                                tracing::debug!(error = %err, "intervening frame rejected");
                            }
                        }

                        match engine.tick(
                            reading.channel,
                            reading.metrics,
                            now_ms,
                            heartbeat_online,
                            Some(local_hm),
                        ) {
                            Ok(tick) => {
                                for notice in &tick.notices {
                                    emit_notice(&dispatcher, &history, &push_tx, notice.clone());
                                }

                                handle_shutdown_intent(
                                    &tick,
                                    heartbeat_online,
                                    &policy,
                                    &mut engine,
                                    &mut executor,
                                    &dispatcher,
                                    &history,
                                    &push_tx,
                                    &stop_rx,
                                );

                                primary_snapshot = snapshot_from_tick(
                                    &loaded,
                                    &tick,
                                    &engine,
                                    &executor,
                                    now_epoch,
                                    &local_now,
                                );

                                if tick.fresh {
                                    if let Ok(store) = history.lock() {
                                        if let Err(err) = store.insert_sample(&primary_snapshot) {
                                            tracing::warn!(error = %err, "failed to insert primary sample");
                                        }
                                    }
                                    persist_monitor_state(
                                        &state_file,
                                        &loaded,
                                        &primary_snapshot,
                                        &tick,
                                        now_epoch,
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
                    Ok((None, _)) => {
                        record_primary_failure(
                            &mut engine,
                            &mut primary_snapshot,
                            now_ms,
                            now_epoch,
                            local_hm,
                            &executor,
                            &dispatcher,
                            &history,
                            &push_tx,
                        );
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "primary telemetry read error");
                        record_primary_failure(
                            &mut engine,
                            &mut primary_snapshot,
                            now_ms,
                            now_epoch,
                            local_hm,
                            &executor,
                            &dispatcher,
                            &history,
                            &push_tx,
                        );
                    }
                }

                poll_extra_devices(
                    &mut supervisor,
                    &mut extra_states,
                    &policy,
                    &executor,
                    &dispatcher,
                    &history,
                    &push_tx,
                    now_ms,
                    now_epoch,
                    local_hm,
                    &local_now,
                )
                .await;

                maybe_send_daily_digest(
                    &loaded,
                    &primary_snapshot,
                    &history,
                    &dispatcher,
                    &push_tx,
                    &local_now,
                    &mut last_digest_date,
                    now_epoch,
                );

                if last_prune.elapsed() >= PRUNE_INTERVAL {
                    let now_ms_i64 = (now_epoch * 1000.0).round() as i64;
                    if let Ok(store) = history.lock() {
                        match store.prune_older_than(loaded.config.monitor.retention_days, now_ms_i64)
                        {
                            Ok(pruned) if pruned > 0 => {
                                tracing::info!(pruned, "pruned expired SQLite history rows");
                            }
                            Ok(_) => {}
                            Err(err) => tracing::warn!(error = %err, "SQLite retention prune failed"),
                        }
                    }
                    last_prune = Instant::now();
                }

                publish_status(
                    &shared_status,
                    &push_tx,
                    &loaded,
                    &primary_snapshot,
                    &extra_states,
                    &executor,
                    supervisor.primary_source(),
                    web_handle.as_ref().map(|w| w.url.clone()),
                    origin,
                    now_epoch,
                )
                .await;

                let fast_tick = supervisor.heartbeat_online(Instant::now())
                    || loaded.config.safety.auto_shutdown
                    || executor.is_latched();
                let interval = if fast_tick {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(loaded.config.monitor.poll_seconds.max(3))
                };
                next_tick = tokio::time::Instant::now() + interval;
            }
        }
    }

    let _ = stop_tx.send(true);
    if let Some(wh) = web_handle.take() {
        wh.stop().await;
    }
    if let Some(handle) = ipc_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }
    supervisor.stop_all().await;
    dispatcher.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

struct DaemonRpcHandler {
    origin: Instant,
    status: Arc<RwLock<DaemonStatus>>,
    config: Arc<RwLock<LoadedConfig>>,
    history: Arc<Mutex<HistoryStore>>,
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
                    let history = Arc::clone(&self.history);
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
                    let history = Arc::clone(&self.history);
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
                    let history = Arc::clone(&self.history);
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

#[allow(clippy::too_many_arguments)]
async fn handle_runtime_command(
    req: IpcRequest,
    loaded: &mut LoadedConfig,
    dry_run_override: bool,
    state_file: &Path,
    policy: &mut Policy,
    engine: &mut MonitorEngine,
    extra_states: &mut [ExtraDeviceState],
    executor: &mut ShutdownExecutor,
    supervisor: &mut SourceSupervisor,
    dispatcher: &Arc<NotificationDispatcher>,
    history: &Arc<Mutex<HistoryStore>>,
    push_tx: &broadcast::Sender<PushEvent>,
    shared_status: &Arc<RwLock<DaemonStatus>>,
    current_config: &Arc<RwLock<LoadedConfig>>,
    web_handle: &mut Option<WebHandle>,
    primary_snapshot: &mut LiveSnapshot,
    origin: Instant,
) -> Result<IpcPayload, String> {
    let now_epoch = unix_epoch_secs();
    match req {
        IpcRequest::ReloadConfig => {
            let mut new_loaded = match Config::load(&loaded.path) {
                Ok(cfg) => cfg,
                Err(err) => {
                    let _ = push_tx.send(PushEvent::ConfigReloaded {
                        ok: false,
                        error: Some(err.to_string()),
                    });
                    return Err(format!("reload config failed: {err}"));
                }
            };
            if dry_run_override {
                new_loaded.config.safety.dry_run = true;
            }
            let new_policy = match new_loaded.to_core_policy() {
                Ok(p) => p,
                Err(err) => {
                    let _ = push_tx.send(PushEvent::ConfigReloaded {
                        ok: false,
                        error: Some(err.to_string()),
                    });
                    return Err(format!("invalid policy: {err}"));
                }
            };
            if let Err(err) = engine.update_policy(new_policy.clone()) {
                let _ = push_tx.send(PushEvent::ConfigReloaded {
                    ok: false,
                    error: Some(err.to_string()),
                });
                return Err(format!("update policy failed: {err}"));
            }
            for extra in extra_states.iter_mut() {
                let ep = extra_policy(&new_policy, &extra.cfg);
                if let Err(err) = extra.engine.update_policy(ep) {
                    tracing::warn!(device = %extra.cfg.name, error = %err, "failed to update extra device policy");
                }
            }

            if let Some(notice) = executor.update_config(new_loaded.config.safety.clone()) {
                emit_notice(dispatcher, history, push_tx, notice);
            }
            engine.set_shutdown_latched(executor.is_latched());

            dispatcher.update_config(
                new_loaded.config.push.clone(),
                new_loaded.effective_channels(),
            );

            if new_loaded.config.web != loaded.config.web {
                if let Some(old_web) = web_handle.take() {
                    old_web.stop().await;
                }
                if new_loaded.config.web.enabled {
                    *web_handle = start_web_server(
                        &new_loaded.config.web,
                        Arc::clone(shared_status),
                        push_tx.clone(),
                        Arc::clone(history),
                    )
                    .await;
                }
            }

            if !new_loaded
                .config
                .ecoflow
                .source
                .eq_ignore_ascii_case(&loaded.config.ecoflow.source)
            {
                if let Err(err) = supervisor
                    .switch_source(&new_loaded.config.ecoflow.source)
                    .await
                {
                    tracing::warn!(error = %err, "source switch during config reload failed");
                }
            }

            *policy = new_policy;
            *loaded = new_loaded.clone();
            *current_config.write().await = new_loaded;

            publish_status(
                shared_status,
                push_tx,
                loaded,
                primary_snapshot,
                extra_states,
                executor,
                supervisor.primary_source(),
                web_handle.as_ref().map(|w| w.url.clone()),
                origin,
                now_epoch,
            )
            .await;

            let _ = push_tx.send(PushEvent::ConfigReloaded {
                ok: true,
                error: None,
            });
            Ok(IpcPayload::Ack {
                message: "configuration reloaded".to_string(),
            })
        }
        IpcRequest::CancelShutdown => {
            let scope = policy.scope.clone();
            let result_msg = if executor.status(now_epoch).active_deadline_epoch.is_some() {
                let notice = executor.cancel_pending("用户手动取消", &scope);
                engine.set_shutdown_latched(executor.is_latched());
                if let Some(n) = notice {
                    let failed = n.level == NoticeLevel::Error;
                    let detail = if n.body.is_empty() {
                        n.title.clone()
                    } else {
                        n.body.clone()
                    };
                    emit_notice(dispatcher, history, push_tx, n);
                    if failed {
                        return Err(detail);
                    }
                    Ok("shutdown countdown cancelled".to_string())
                } else {
                    Ok("no active owned shutdown countdown".to_string())
                }
            } else {
                let res = cancel_shutdown_manual(state_file, &loaded.config.safety, &OsCommandRunner);
                engine.set_shutdown_latched(false);
                res
            };

            publish_status(
                shared_status,
                push_tx,
                loaded,
                primary_snapshot,
                extra_states,
                executor,
                supervisor.primary_source(),
                web_handle.as_ref().map(|w| w.url.clone()),
                origin,
                now_epoch,
            )
            .await;

            result_msg.map(|message| IpcPayload::Ack { message })
        }
        IpcRequest::TriggerDrill => {
            let notice = executor.trigger_manual_drill(primary_snapshot.soc, &policy.scope);
            emit_notice(dispatcher, history, push_tx, notice);
            Ok(IpcPayload::Ack {
                message: "shutdown drill triggered".to_string(),
            })
        }
        IpcRequest::SwitchSource { source } => {
            supervisor
                .switch_source(&source)
                .await
                .map_err(|e| format!("switch source failed: {e}"))?;
            loaded.config.ecoflow.source = source.trim().to_ascii_lowercase();
            *current_config.write().await = loaded.clone();

            publish_status(
                shared_status,
                push_tx,
                loaded,
                primary_snapshot,
                extra_states,
                executor,
                supervisor.primary_source(),
                web_handle.as_ref().map(|w| w.url.clone()),
                origin,
                now_epoch,
            )
            .await;

            Ok(IpcPayload::Ack {
                message: format!("switched source to {}", supervisor.primary_source().label()),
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
) {
    let Ok(Some(st)) = load_monitor_state(state_file) else {
        return;
    };
    let expected_sn = loaded.config.ecoflow.device_sn.trim();
    let recorded_sn = st.sn.as_deref().map(str::trim).unwrap_or("");
    if recorded_sn != expected_sn {
        return;
    }

    let expected_src = resolve_source(&loaded.config)
        .map(|s| s.label().to_string())
        .unwrap_or_else(|_| loaded.config.ecoflow.source.trim().to_ascii_lowercase());
    let src_matches = st
        .source
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(&expected_src));
    if !src_matches || st.offline == Some(true) {
        return;
    }

    let now_epoch = unix_epoch_secs();
    let fresh = st
        .updated_ts
        .is_some_and(|ts| ts.is_finite() && (now_epoch - ts).abs() < RESTORE_MAX_AGE_SECS);
    if !fresh {
        return;
    }

    if let Some(grid_on) = st.grid_on {
        engine.restore_display_grid(if grid_on {
            Grid::Online
        } else {
            Grid::Offline
        });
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

async fn start_supervisor_with_retry(
    loaded: &LoadedConfig,
    origin: Instant,
    stop_rx: &mut watch::Receiver<bool>,
) -> anyhow::Result<Option<SourceSupervisor>> {
    let mut backoff = Duration::from_secs(5);
    loop {
        match SourceSupervisor::start(&loaded.config, origin).await {
            Ok(sup) => return Ok(Some(sup)),
            Err(err @ TransportError::Config(_)) | Err(err @ TransportError::Unsupported(_)) => {
                return Err(err.into());
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    retry_secs = backoff.as_secs(),
                    "initial telemetry source startup failed; retrying"
                );
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            return Ok(None);
                        }
                    }
                    _ = tokio::signal::ctrl_c() => {
                        return Ok(None);
                    }
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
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

    let (stop_tx, stop_rx) = watch::channel(false);
    let state = WebState::new(status, push_tx, history, cfg.token.clone());
    let task = tokio::spawn(async move {
        if let Err(err) = serve_web(listener, state, stop_rx).await {
            tracing::error!(error = %err, "web server terminated with error");
        }
    });

    Some(WebHandle {
        url,
        stop_tx,
        task,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_shutdown_intent(
    tick: &TickOutput,
    heartbeat_online: bool,
    policy: &Policy,
    engine: &mut MonitorEngine,
    executor: &mut ShutdownExecutor,
    dispatcher: &Arc<NotificationDispatcher>,
    history: &Arc<Mutex<HistoryStore>>,
    push_tx: &broadcast::Sender<PushEvent>,
    stop_rx: &watch::Receiver<bool>,
) {
    match tick.shutdown_intent {
        Some(ShutdownIntent::Start) => {
            let soc = tick.metrics.soc.map_or(0.0, |d| d.value);
            let notice = executor.schedule_shutdown(soc, &policy.scope, || {
                !*stop_rx.borrow()
                    && tick.source.can_authorize_shutdown()
                    && !heartbeat_online
                    && tick.observed.grid == Grid::Offline
                    && (tick.grid_fresh || tick.soc_fresh)
                    && soc <= policy.shutdown_soc
                    && (!policy.only_on_outage || tick.outage_confirmed)
            });
            engine.set_shutdown_latched(executor.is_latched());
            if let Some(n) = notice {
                emit_notice(dispatcher, history, push_tx, n);
            }
        }
        Some(ShutdownIntent::Cancel) => {
            let notice = executor.cancel_pending("市电已恢复", &policy.scope);
            engine.set_shutdown_latched(executor.is_latched());
            if let Some(n) = notice {
                emit_notice(dispatcher, history, push_tx, n);
            }
        }
        None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn record_primary_failure(
    engine: &mut MonitorEngine,
    primary_snapshot: &mut LiveSnapshot,
    now_ms: u64,
    now_epoch: f64,
    local_hm: (u8, u8),
    executor: &ShutdownExecutor,
    dispatcher: &Arc<NotificationDispatcher>,
    history: &Arc<Mutex<HistoryStore>>,
    push_tx: &broadcast::Sender<PushEvent>,
) {
    if let Some(notice) = engine.record_read_failure(now_ms, Some(local_hm)) {
        emit_notice(dispatcher, history, push_tx, notice);
    }
    primary_snapshot.offline = engine.is_offline_display();
    primary_snapshot.fresh = false;
    if primary_snapshot.offline {
        primary_snapshot.grid_text = "通信中断".to_string();
    }
    primary_snapshot.shutdown_deadline_epoch = executor.status(now_epoch).active_deadline_epoch;
}

#[allow(clippy::too_many_arguments)]
async fn poll_extra_devices(
    supervisor: &mut SourceSupervisor,
    extra_states: &mut [ExtraDeviceState],
    base_policy: &Policy,
    executor: &ShutdownExecutor,
    dispatcher: &Arc<NotificationDispatcher>,
    history: &Arc<Mutex<HistoryStore>>,
    push_tx: &broadcast::Sender<PushEvent>,
    now_ms: u64,
    now_epoch: f64,
    local_hm: (u8, u8),
    local_now: &chrono::DateTime<Local>,
) {
    for worker in supervisor.extra_devices() {
        let wname = worker.name().to_string();
        let Some(state) = extra_states.iter_mut().find(|s| s.cfg.name == wname) else {
            continue;
        };
        match worker.poll(now_ms, base_policy.max_age_ms).await {
            Ok(Some(reading)) => {
                for frame in &reading.intervening {
                    let _ = state
                        .engine
                        .observe_intervening(reading.channel, *frame, now_ms, false);
                }
                if let Ok(tick) =
                    state
                        .engine
                        .tick(reading.channel, reading.metrics, now_ms, false, Some(local_hm))
                {
                    for notice in &tick.notices {
                        emit_notice(dispatcher, history, push_tx, notice.clone());
                    }
                    state.snapshot = build_snapshot_fields(
                        state.cfg.sn.trim().to_string(),
                        state.cfg.name.clone(),
                        &tick,
                        &state.engine,
                        executor.status(now_epoch).active_deadline_epoch,
                        now_epoch,
                        local_now,
                    );
                    if tick.fresh {
                        if let Ok(store) = history.lock() {
                            let _ = store.insert_sample(&state.snapshot);
                        }
                    }
                }
            }
            Ok(None) | Err(_) => {
                if let Some(notice) = state.engine.record_read_failure(now_ms, Some(local_hm)) {
                    emit_notice(dispatcher, history, push_tx, notice);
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

#[allow(clippy::too_many_arguments)]
fn maybe_send_daily_digest(
    loaded: &LoadedConfig,
    primary_snapshot: &LiveSnapshot,
    history: &Arc<Mutex<HistoryStore>>,
    dispatcher: &Arc<NotificationDispatcher>,
    push_tx: &broadcast::Sender<PushEvent>,
    local_now: &chrono::DateTime<Local>,
    last_digest_date: &mut Option<NaiveDate>,
    now_epoch: f64,
) {
    let digest_hour = loaded.config.monitor.digest_hour;
    if digest_hour < 0 || local_now.hour() as i32 != digest_hour {
        return;
    }
    let today = local_now.date_naive();
    if *last_digest_date == Some(today) {
        return;
    }

    let dev_filter = (!primary_snapshot.device_id.trim().is_empty())
        .then_some(primary_snapshot.device_id.as_str());
    let text = match history.lock() {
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
        scope: loaded.config.ecoflow.device_sn.trim().to_string(),
        kind: NoticeKind::Digest,
        level: NoticeLevel::Info,
        title: format!("📊 {} 每日供电日报", primary_snapshot.device_name),
        body: text,
        urgent: false,
    };
    emit_notice(dispatcher, history, push_tx, notice);
}

#[allow(clippy::too_many_arguments)]
async fn publish_status(
    shared_status: &Arc<RwLock<DaemonStatus>>,
    push_tx: &broadcast::Sender<PushEvent>,
    loaded: &LoadedConfig,
    primary_snapshot: &LiveSnapshot,
    extra_states: &[ExtraDeviceState],
    executor: &ShutdownExecutor,
    active_source: Source,
    web_url: Option<String>,
    origin: Instant,
    now_epoch: f64,
) {
    let status = DaemonStatus {
        version: VERSION.to_string(),
        pid: std::process::id(),
        uptime_secs: origin.elapsed().as_secs(),
        config_path: loaded.path.to_string_lossy().into_owned(),
        primary: primary_snapshot.clone(),
        extras: extra_states.iter().map(|e| e.snapshot.clone()).collect(),
        shutdown: executor.status(now_epoch),
        active_source: active_source.label().to_string(),
        web_url,
    };
    *shared_status.write().await = status.clone();
    let _ = push_tx.send(PushEvent::StatusUpdate(Box::new(status)));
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
) {
    let st = MonitorStateJson {
        grid_on: tick.confirmed.as_bool(),
        offline: Some(snap.offline),
        updated_at: Some(snap.updated_local.clone()),
        updated_ts: Some(now_epoch),
        grid_observed_at: Some(now_epoch),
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
