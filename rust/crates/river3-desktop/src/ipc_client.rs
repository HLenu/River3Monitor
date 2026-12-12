use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use eframe::egui;
#[cfg(windows)]
use river3_ipc::PushEvent;
use river3_ipc::{DaemonStatus, EventRecord, IpcPayload, IpcRequest, NotifyAuditRecord};
use river3_storage::{Config, HistoryStore};
use river3_transport::setup::{check_source, has_cached_identity};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

/// Read-only API used by the support window. Unlike IpcClient, this never
/// loads credentials, starts the daemon, opens history, or subscribes to logs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HealthError {
    Missing,
    Unavailable,
}

#[cfg(windows)]
pub fn local_path(input: &Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    if !input.is_absolute() {
        return None;
    }
    match input.components().next() {
        Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            Some(input.to_path_buf())
        }
        _ => None,
    }
}

pub async fn inspect_status(path: &Path) -> Result<Box<DaemonStatus>, HealthError> {
    #[cfg(windows)]
    {
        let path = local_path(path).ok_or(HealthError::Unavailable)?;
        let pipe = river3_ipc::pipe_name_for_config(&path);
        let status = platform::inspect_status(&pipe).await?;
        let Some(reported) = local_path(Path::new(&status.config_path)) else {
            return Err(HealthError::Unavailable);
        };
        if status.pid == 0 || river3_ipc::pipe_name_for_config(&reported) != pipe {
            return Err(HealthError::Unavailable);
        }
        Ok(status)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(HealthError::Missing)
    }
}

#[cfg(windows)]
const RECORD_LIMIT: usize = 100;
pub const LOG_LIMIT: usize = 2000;
const RPC_RESULT_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Purpose {
    Refresh,
    Trend(usize, u64),
    Uptime(u64),
    History(usize, u64),
    Events,
    Audit,
    Cancel,
    Drill,
    Scan,
    Notify,
    Doctor,
    SwitchSource,
    Stop,
    StopAndExit,
}

enum Command {
    Rpc(Purpose, IpcRequest),
    Start {
        expected_armed: bool,
    },
    LocalScan,
    RegisterLogon,
    Save(Box<Config>, SaveAction),
    Encrypt,
    Export {
        device_id: Option<String>,
        hours: f64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveAction {
    Store,
    Reload,
    Connect,
}

pub enum CommandResult {
    Reply(Purpose, Box<Result<IpcPayload, String>>),
    Saved(Result<String, String>),
    Registered(Result<String, String>),
    Encrypted(Result<String, String>),
    Message(Result<String, String>),
}

pub struct RpcResult {
    pub result: CommandResult,
    _slot: OwnedSemaphorePermit,
}

pub struct LogEntry {
    pub ts_epoch: f64,
    pub level: String,
    pub target: String,
    pub message: String,
}

pub type LoadedConfigResult = Result<(Box<Config>, Vec<String>, bool), String>;

#[derive(Default)]
pub struct UiInbox {
    wake_pending: bool,
    pub latest_status: Option<DaemonStatus>,
    pub connected: bool,
    pub reconnected: bool,
    pub device_events: VecDeque<EventRecord>,
    pub notify_audits: VecDeque<NotifyAuditRecord>,
    pub log_lines: VecDeque<LogEntry>,
    pub rpc_results: VecDeque<RpcResult>,
    pub config_reloaded: Option<(bool, Option<String>)>,
    pub config: Option<LoadedConfigResult>,
    pub background_error: Option<String>,
}

#[cfg(windows)]
fn push_bounded<T>(queue: &mut VecDeque<T>, item: T, limit: usize) {
    if queue.len() == limit {
        queue.pop_front();
    }
    queue.push_back(item);
}

#[derive(Clone)]
struct Updates {
    inbox: Arc<Mutex<UiInbox>>,
    ctx: egui::Context,
    root_hwnd: Option<isize>,
}

impl Updates {
    fn publish(&self, update: impl FnOnce(&mut UiInbox)) {
        // Queue at most one paint until the UI drains this batch. An ordinary
        // Winit invalidation alone may not run the hidden parent on Windows.
        let mut inbox = self.inbox.lock().unwrap();
        update(&mut inbox);
        if !inbox.wake_pending {
            inbox.wake_pending = true;
            drop(inbox);
            crate::tray::wake_root(&self.ctx, self.root_hwnd);
        }
    }

    #[cfg(windows)]
    fn push(&self, event: PushEvent) {
        self.publish(|inbox| match event {
            PushEvent::StatusUpdate(status) => inbox.latest_status = Some(*status),
            PushEvent::DeviceEvent(event) => {
                push_bounded(&mut inbox.device_events, event, RECORD_LIMIT);
            }
            PushEvent::NotifyResult(record) => {
                push_bounded(&mut inbox.notify_audits, record, RECORD_LIMIT);
            }
            PushEvent::LogLine {
                ts_epoch,
                level,
                target,
                message,
            } => {
                let entry = LogEntry {
                    ts_epoch,
                    level,
                    target,
                    message,
                };
                push_bounded(&mut inbox.log_lines, entry, LOG_LIMIT);
            }
            PushEvent::ConfigReloaded { ok, error } => {
                inbox.config_reloaded = Some((ok, error));
            }
        });
    }
}

pub struct IpcClient {
    alarm: tokio::sync::watch::Sender<tokio::time::Instant>,
    commands: mpsc::Sender<(Command, OwnedSemaphorePermit)>,
    inbox: Arc<Mutex<UiInbox>>,
    result_slots: Arc<Semaphore>,
}

impl IpcClient {
    pub fn new(path: PathBuf, ctx: egui::Context, root_hwnd: Option<isize>) -> Self {
        let (alarm, alarms) = tokio::sync::watch::channel(tokio::time::Instant::now());
        let (command_tx, command_rx) = mpsc::channel(32);
        let inbox = Arc::new(Mutex::new(UiInbox::default()));
        let updates = Updates {
            inbox: Arc::clone(&inbox),
            ctx,
            root_hwnd,
        };
        let setup_updates = updates.clone();
        let thread = std::thread::Builder::new()
            .name("river3-desktop-ipc".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(run(path, updates, command_rx, alarms)),
                    Err(error) => {
                        updates.publish(|inbox| inbox.config = Some(Err(error.to_string())));
                    }
                }
            });
        if let Err(error) = thread {
            setup_updates.publish(|inbox| inbox.config = Some(Err(error.to_string())));
        }
        Self {
            alarm,
            commands: command_tx,
            inbox,
            result_slots: Arc::new(Semaphore::new(RPC_RESULT_LIMIT)),
        }
    }

    // Keep a single replaceable deadline on the existing IPC event loop.
    // This also expires old tray readings during complete IPC silence.
    pub fn wake_after(&self, delay: std::time::Duration) {
        if let Some(when) = tokio::time::Instant::now().checked_add(delay) {
            let _ = self.alarm.send(when);
        }
    }

    pub fn drain(&self) -> UiInbox {
        let mut inbox = self.inbox.lock().unwrap();
        let pending = std::mem::take(&mut *inbox);
        inbox.connected = pending.connected;
        pending
    }

    pub fn send_rpc(&self, purpose: Purpose, request: IpcRequest) -> Result<(), String> {
        self.send(Command::Rpc(purpose, request))
    }

    pub fn start_daemon(&self, expected_armed: bool) -> Result<(), String> {
        self.send(Command::Start { expected_armed })
    }

    pub fn register_logon(&self) -> Result<(), String> {
        self.send(Command::RegisterLogon)
    }

    pub fn scan_local(&self) -> Result<(), String> {
        self.send(Command::LocalScan)
    }

    pub fn save(&self, config: Config, action: SaveAction) -> Result<(), String> {
        self.send(Command::Save(Box::new(config), action))
    }

    pub fn encrypt(&self) -> Result<(), String> {
        self.send(Command::Encrypt)
    }

    pub fn export(&self, device_id: Option<String>, hours: f64) -> Result<(), String> {
        self.send(Command::Export { device_id, hours })
    }

    fn send(&self, command: Command) -> Result<(), String> {
        // Reserve a completion slot before accepting work so replies never
        // have to be evicted, even if the UI stops draining the inbox.
        let slot = Arc::clone(&self.result_slots)
            .try_acquire_owned()
            .map_err(|_| "请求队列繁忙，请稍后重试".to_owned())?;
        self.commands
            .try_send((command, slot))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => "请求队列繁忙，请稍后重试".into(),
                mpsc::error::TrySendError::Closed(_) => "后台通信线程已退出".into(),
            })
    }
}

async fn run(
    path: PathBuf,
    updates: Updates,
    mut commands: mpsc::Receiver<(Command, OwnedSemaphorePermit)>,
    mut alarms: tokio::sync::watch::Receiver<tokio::time::Instant>,
) {
    let config = match Config::load(&path) {
        Ok(loaded) => Ok((
            Box::new(loaded.config),
            loaded.secret_warnings,
            has_cached_identity(&loaded.base_dir),
        )),
        Err(error) if !is_missing(&error) => Err(format!("读取配置失败 · {error}")),
        Err(_) => Ok((Box::default(), Vec::new(), false)),
    };
    // Always listen for an existing process, even with incomplete configuration.
    let auto_start = config.as_ref().is_ok_and(|(cfg, warnings, cached)| {
        warnings.is_empty() && !cfg.safety.auto_shutdown && check_source(cfg, *cached).is_ok()
    });
    updates.publish(|inbox| inbox.config = Some(config));

    let pipe = river3_ipc::pipe_name_for_config(&path);
    let (reconnect, reconnect_rx) = tokio::sync::watch::channel(());
    let subscription = tokio::spawn(platform::subscribe(
        pipe.clone(),
        path.clone(),
        updates.clone(),
        reconnect_rx,
        auto_start,
    ));
    let mut jobs = tokio::task::JoinSet::new();
    let mut id = 1_u64;
    let mut deadline = None;

    loop {
        tokio::select! {
            changed = alarms.changed() => {
                if changed.is_err() { break; }
                deadline = Some(*alarms.borrow_and_update());
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                deadline = None;
                crate::tray::wake_root(&updates.ctx, updates.root_hwnd);
            }
            command = commands.recv(), if jobs.len() < 16 => {
                let Some((command, slot)) = command else { break };
                id = id.wrapping_add(1);
                let (path, pipe, updates, reconnect) = (
                    path.clone(), pipe.clone(), updates.clone(), reconnect.clone()
                );
                jobs.spawn(async move {
                    let result = execute(command, id, path, &pipe, &reconnect).await;
                    updates.publish(|inbox| inbox.rpc_results.push_back(RpcResult {
                        result,
                        _slot: slot,
                    }));
                });
            }
            result = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(Err(error)) = result {
                    updates.publish(|inbox| inbox.background_error = Some(error.to_string()));
                }
            }
        }
    }
    subscription.abort();
}

fn is_missing(error: &river3_storage::StorageError) -> bool {
    matches!(error, river3_storage::StorageError::Io(error)
        if error.kind() == std::io::ErrorKind::NotFound)
}

async fn file_job<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|error| error.to_string())?
}

fn history_store(path: &Path) -> Result<(HistoryStore, PathBuf), String> {
    let loaded = Config::load(path).map_err(|error| error.to_string())?;
    let db_path = loaded.resolve_path(&loaded.config.monitor.db_file);
    std::fs::metadata(&db_path).map_err(|error| format!("{} · {error}", db_path.display()))?;
    let store = HistoryStore::open(&db_path).map_err(|error| error.to_string())?;
    Ok((store, loaded.base_dir))
}

async fn execute(
    command: Command,
    id: u64,
    path: PathBuf,
    pipe: &str,
    reconnect: &tokio::sync::watch::Sender<()>,
) -> CommandResult {
    match command {
        Command::Rpc(purpose, request) => {
            let result = platform::rpc(pipe, id, &request).await;
            let result = match (result, request) {
                // Persisted records remain available if the daemon is stopped or an
                // older IPC peer fails to encode the list payload.
                (Err(rpc_error), IpcRequest::QueryEvents { device_id, limit }) => {
                    query_database(path, rpc_error, move |store| {
                        store
                            .query_events(device_id.as_deref(), limit)
                            .map(IpcPayload::Events)
                    })
                    .await
                }
                (Err(rpc_error), IpcRequest::QueryNotifyAudit { limit }) => {
                    query_database(path, rpc_error, move |store| {
                        store.query_notify_audit(limit).map(IpcPayload::NotifyAudit)
                    })
                    .await
                }
                (
                    Err(rpc_error),
                    IpcRequest::QueryHistory {
                        device_id,
                        hours,
                        max_points,
                    },
                ) => {
                    query_database(path, rpc_error, move |store| {
                        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                        store
                            .query_history(device_id.as_deref(), hours, max_points, now)
                            .map(IpcPayload::History)
                    })
                    .await
                }
                (result, _) => result,
            };
            CommandResult::Reply(purpose, Box::new(result))
        }
        Command::Start { expected_armed } => {
            let result = platform::start_if_needed(pipe, &path, expected_armed).await;
            let _ = reconnect.send(());
            CommandResult::Message(result)
        }
        Command::RegisterLogon => CommandResult::Registered(
            file_job(move || {
                let loaded = Config::load(&path).map_err(|_| "无法读取配置".to_owned())?;
                if !loaded.secret_warnings.is_empty()
                    || loaded.config.safety.auto_shutdown
                    || check_source(&loaded.config, has_cached_identity(&loaded.base_dir)).is_err()
                {
                    return Err("请核对凭据、数据源和自动关机策略。未注册登录任务。".to_owned());
                }
                let daemon = std::env::current_exe()
                    .map_err(|_| "找不到安装目录".to_owned())?
                    .with_file_name("river3d.exe");
                if !daemon.is_file() {
                    return Err("当前目录缺少后台程序。请检查原安装包。".to_owned());
                }
                river3_daemon::task_sched::register_for_setup(&daemon, &path, None)
            })
            .await,
        ),
        Command::LocalScan => {
            // A user gesture only. Scan advertisements without connecting or writing.
            let scan = river3_transport::ble::scan_ble_devices(std::time::Duration::from_secs(8));
            let result = match tokio::time::timeout(std::time::Duration::from_secs(24), scan).await
            {
                Ok(Ok(devices)) => Ok(IpcPayload::BleScan(
                    devices
                        .into_iter()
                        .map(|d| river3_ipc::BleDeviceInfo {
                            name: d.name,
                            address: d.address,
                            rssi: d.rssi,
                            is_ecoflow: d.is_ecoflow,
                        })
                        .collect(),
                )),
                Ok(Err(_)) => Err("无法扫描。请检查 Windows 蓝牙开关、适配器和应用权限。".into()),
                Err(_) => Err("扫描超时。请检查蓝牙适配器后重试。".into()),
            };
            CommandResult::Reply(Purpose::Scan, Box::new(result))
        }
        Command::Save(config, action) => {
            let destination = path.clone();
            let saved = file_job(move || {
                config.validate().map_err(|error| error.to_string())?;
                if action == SaveAction::Connect {
                    let cached = destination.parent().is_some_and(has_cached_identity);
                    crate::setup::can_connect(&config, cached).map_err(str::to_owned)?;
                }
                match Config::load(&destination) {
                    Ok(old) if !old.secret_warnings.is_empty() => {
                        return Err("有凭据无法读取。请用原 Windows 账户打开，以免覆盖配置。".into())
                    }
                    Ok(old) if action == SaveAction::Connect && old.config.safety.auto_shutdown => {
                        return Err("磁盘配置启用了自动关机。请先检查电源策略。".into())
                    }
                    Err(error) if !is_missing(&error) => {
                        return Err("原配置无法读取，已取消保存。".into())
                    }
                    _ => {}
                }
                Config::save_atomic(&destination, &config, true, true)
                    .map_err(|error| error.to_string())
            })
            .await;
            let result = match (saved, action) {
                (Err(error), _) => Err(error),
                (Ok(()), SaveAction::Store) => Ok("配置已保存。后台未连接。".into()),
                (Ok(()), SaveAction::Reload) => platform::rpc(pipe, id, &IpcRequest::ReloadConfig)
                    .await
                    .map(|_| "配置已保存并重载，请核对最新采样。".into())
                    .map_err(|_| "已保存，但后台重载失败。请检查系统诊断。".into()),
                (Ok(()), SaveAction::Connect) => {
                    let launch = platform::start_if_needed(pipe, &path, false).await;
                    let _ = reconnect.send(());
                    launch
                        .map(|_| "已保存，正在连接。请在系统诊断核对数据源和 3 次新采样。".into())
                        .map_err(|_| "已保存，后台启动失败。请检查系统诊断。".into())
                }
            };
            CommandResult::Saved(result)
        }
        Command::Encrypt => CommandResult::Encrypted(
            file_job(move || {
                let count = river3_storage::encrypt_config_file(&path, false)
                    .map_err(|error| error.to_string())?;
                Ok(format!("已加密 {count} 项凭据"))
            })
            .await,
        ),
        Command::Export { device_id, hours } => CommandResult::Message(
            file_job(move || {
                let (store, base_dir) = history_store(&path)?;
                let name = format!(
                    "river3-history-{}.csv",
                    chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")
                );
                let target = base_dir.join(name);
                let count = store
                    .export_csv(&target, device_id.as_deref(), Some(hours))
                    .map_err(|error| error.to_string())?;
                Ok(format!("已导出 {count} 条记录 · {}", target.display()))
            })
            .await,
        ),
    }
}

async fn query_database(
    path: PathBuf,
    rpc_error: String,
    query: impl FnOnce(HistoryStore) -> Result<IpcPayload, river3_storage::StorageError>
        + Send
        + 'static,
) -> Result<IpcPayload, String> {
    file_job(move || {
        let (store, _) = history_store(&path)?;
        query(store).map_err(|error| error.to_string())
    })
    .await
    .map_err(|db_error| format!("{rpc_error} · {db_error}"))
}

#[cfg(windows)]
fn spawn_detached_daemon(config_path: &Path, expected_armed: bool) -> Result<(), String> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};

    // A draft in the editor cannot authorize a different on-disk launch.
    let loaded = Config::load(config_path).map_err(|_| "请先保存可读取的配置。")?;
    if !loaded.secret_warnings.is_empty()
        || loaded.config.safety.auto_shutdown != expected_armed
        || check_source(&loaded.config, has_cached_identity(&loaded.base_dir)).is_err()
    {
        return Err(
            "磁盘配置与连接要求不符。请核对凭据、数据源与自动关机设置，保存后再启动。".into(),
        );
    }
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let daemon = exe.with_file_name("river3d.exe");
    let cli = exe.with_file_name("river3.exe");
    let mut command = if daemon.is_file() {
        Command::new(daemon)
    } else if cli.is_file() {
        let mut command = Command::new(cli);
        command.arg("run");
        command
    } else {
        return Err("程序目录中找不到 river3d.exe 或 river3.exe".into());
    };
    command
        .args([std::ffi::OsStr::new("--config"), config_path.as_os_str()])
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动守护失败 · {error}"))
}

#[cfg(windows)]
mod platform {
    use super::{spawn_detached_daemon, IpcPayload, IpcRequest, Path, PathBuf, PushEvent, Updates};
    use river3_ipc::{decode_ndjson, encode_ndjson, RpcEnvelope, RpcReply};
    use std::{io, time::Duration};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
        net::windows::named_pipe::{ClientOptions, NamedPipeClient},
        sync::{watch, Mutex},
        time::{sleep, timeout, Instant},
    };
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY};

    type PipeLines = Lines<BufReader<NamedPipeClient>>;

    const STARTUP_WINDOW: Duration = Duration::from_secs(8);
    static LAST_LAUNCH: Mutex<Option<Instant>> = Mutex::const_new(None);

    fn open(pipe: &str) -> io::Result<NamedPipeClient> {
        ClientOptions::new().open(pipe)
    }

    async fn send(
        mut client: NamedPipeClient,
        id: u64,
        request: &IpcRequest,
    ) -> Result<PipeLines, String> {
        let line = encode_ndjson(&RpcEnvelope {
            id,
            request: request.clone(),
        })
        .map_err(|error| error.to_string())?;
        client
            .write_all(line.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        Ok(BufReader::new(client).lines())
    }

    async fn read_line(lines: &mut PipeLines) -> Result<Option<String>, String> {
        lines.next_line().await.map_err(|error| error.to_string())
    }

    fn reply(line: &str, id: u64) -> Result<IpcPayload, String> {
        let reply: RpcReply = decode_ndjson(line).map_err(|error| error.to_string())?;
        if reply.id != id {
            return Err("守护响应编号不匹配".into());
        }
        if reply.ok {
            Ok(reply.payload)
        } else {
            Err(reply.error.unwrap_or_else(|| "守护拒绝了请求".into()))
        }
    }

    pub(super) async fn inspect_status(
        pipe: &str,
    ) -> Result<Box<river3_ipc::DaemonStatus>, super::HealthError> {
        use super::HealthError::{Missing, Unavailable};
        // Report an absent local endpoint separately from a busy or denied one.
        // A file-not-found response never enters the normal client's launch path.
        let client = open(pipe).map_err(|error| {
            if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                Missing
            } else {
                Unavailable
            }
        })?;
        timeout(Duration::from_secs(3), async {
            let mut lines = send(client, 1, &IpcRequest::GetStatus)
                .await
                .map_err(|_| Unavailable)?;
            let line = read_line(&mut lines)
                .await
                .map_err(|_| Unavailable)?
                .ok_or(Unavailable)?;
            match reply(&line, 1) {
                Ok(IpcPayload::Status(status)) => Ok(Box::new(status)),
                _ => Err(Unavailable),
            }
        })
        .await
        .unwrap_or(Err(Unavailable))
    }

    pub(super) async fn rpc(
        pipe: &str,
        id: u64,
        request: &IpcRequest,
    ) -> Result<IpcPayload, String> {
        let seconds = match request {
            IpcRequest::ScanBle { timeout_secs } => timeout_secs.saturating_add(15),
            IpcRequest::TestNotify { .. } | IpcRequest::RunDoctor { .. } => 180,
            _ => 12,
        };
        timeout(Duration::from_secs(seconds), async {
            let client = loop {
                match open(pipe) {
                    Ok(client) => break client,
                    Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                        sleep(Duration::from_millis(80)).await;
                    }
                    Err(error)
                        if matches!(request, IpcRequest::StopDaemon)
                            && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) =>
                    {
                        let starting = LAST_LAUNCH
                            .lock()
                            .await
                            .is_some_and(|launched| launched.elapsed() < STARTUP_WINDOW);
                        if starting {
                            sleep(Duration::from_millis(200)).await;
                        } else {
                            return Ok(IpcPayload::Ack {
                                message: "后台守护已停止".into(),
                            });
                        }
                    }
                    Err(error) => return Err(format!("无法连接后台守护 · {error}")),
                }
            };
            let mut lines = send(client, id, request).await?;
            let line = read_line(&mut lines).await?.ok_or("后台守护在响应前断开")?;
            reply(&line, id)
        })
        .await
        .map_err(|_| "守护请求超时".to_owned())?
    }

    pub(super) async fn start_if_needed(
        pipe: &str,
        config_path: &Path,
        expected_armed: bool,
    ) -> Result<String, String> {
        let mut last_launch = LAST_LAUNCH.lock().await;
        match open(pipe) {
            Ok(_) => return Ok("后台守护已运行".into()),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                return Ok("后台守护已运行".into());
            }
            Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
            Err(error) => return Err(format!("检查后台守护失败 · {error}")),
        }
        if last_launch.is_some_and(|launched| launched.elapsed() < STARTUP_WINDOW) {
            return Ok("后台守护正在启动…".into());
        }
        let path = config_path.to_path_buf();
        super::file_job(move || spawn_detached_daemon(&path, expected_armed)).await?;
        *last_launch = Some(Instant::now());
        Ok("已启动后台守护进程，正在等待连接…".into())
    }

    async fn handshake(
        client: NamedPipeClient,
    ) -> Result<(PipeLines, river3_ipc::DaemonStatus), String> {
        let mut lines = send(client, 1, &IpcRequest::Subscribe).await?;
        let line = read_line(&mut lines).await?.ok_or("订阅前连接已关闭")?;
        match reply(&line, 1)? {
            IpcPayload::Subscribed(status) => Ok((lines, status)),
            _ => Err("后台守护未确认订阅".into()),
        }
    }

    pub(super) async fn subscribe(
        pipe: String,
        config_path: PathBuf,
        updates: Updates,
        mut reconnect: watch::Receiver<()>,
        mut startup: bool,
    ) {
        let mut delay = Duration::from_millis(300);
        loop {
            match open(&pipe) {
                Ok(client) => {
                    if let Ok(Ok((mut lines, status))) =
                        timeout(Duration::from_secs(5), handshake(client)).await
                    {
                        delay = Duration::from_millis(300);
                        updates.publish(|inbox| {
                            inbox.latest_status = Some(status);
                            inbox.connected = true;
                            inbox.reconnected = true;
                        });
                        while let Ok(Some(line)) = read_line(&mut lines).await {
                            if let Ok(event) = decode_ndjson::<PushEvent>(&line) {
                                updates.push(event);
                            }
                        }
                        updates.publish(|inbox| inbox.connected = false);
                    }
                }
                Err(error)
                    if startup && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) =>
                {
                    if let Err(error) = start_if_needed(&pipe, &config_path, false).await {
                        updates.publish(|inbox| inbox.background_error = Some(error));
                    }
                }
                Err(_) => {}
            }
            startup = false;
            tokio::select! {
                () = sleep(delay) => delay = (delay * 2).min(Duration::from_secs(15)),
                result = reconnect.changed() => {
                    if result.is_err() {
                        return;
                    }
                    delay = Duration::from_millis(300);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{IpcPayload, IpcRequest, Path, PathBuf, Updates};

    const UNAVAILABLE: &str = "后台守护通信需要 Windows Named Pipe";

    pub(super) async fn subscribe(
        _pipe: String,
        _config_path: PathBuf,
        updates: Updates,
        _reconnect: tokio::sync::watch::Receiver<()>,
        _startup: bool,
    ) {
        updates.publish(|inbox| inbox.connected = false);
    }

    pub(super) async fn rpc(
        _pipe: &str,
        _id: u64,
        _request: &IpcRequest,
    ) -> Result<IpcPayload, String> {
        Err(UNAVAILABLE.into())
    }

    pub(super) async fn start_if_needed(
        _pipe: &str,
        _config_path: &Path,
        _expected_armed: bool,
    ) -> Result<String, String> {
        Err(UNAVAILABLE.into())
    }
}
