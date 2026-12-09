use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

use eframe::egui;
use river3_ipc::{IpcPayload, IpcRequest, PushEvent};
use river3_storage::{Config, HistoryStore};
use tokio::sync::mpsc as async_mpsc;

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
    Start,
    Save(Box<Config>),
    Encrypt,
    Export { device_id: Option<String>, hours: f64 },
}

pub enum Update {
    Config(Box<Config>, Vec<String>),
    ConfigError(String),
    Connected(bool),
    #[cfg_attr(not(windows), allow(dead_code))]
    Push(PushEvent),
    Reply(Purpose, Box<Result<IpcPayload, String>>),
    Saved(Result<Option<String>, String>),
    Encrypted(Result<String, String>),
    Message(Result<String, String>),
}

#[derive(Clone)]
struct Updates {
    tx: mpsc::Sender<Update>,
    ctx: egui::Context,
}

impl Updates {
    fn send(&self, update: Update) -> bool {
        if self.tx.send(update).is_err() {
            return false;
        }
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        true
    }
}

pub struct IpcClient {
    commands: async_mpsc::Sender<Command>,
    pub updates: mpsc::Receiver<Update>,
}

impl IpcClient {
    pub fn new(path: PathBuf, ctx: egui::Context) -> Self {
        let (command_tx, command_rx) = async_mpsc::channel(32);
        let (update_tx, update_rx) = mpsc::channel();
        let updates = Updates { tx: update_tx, ctx };
        let setup_updates = updates.clone();
        let thread = std::thread::Builder::new()
            .name("river3-desktop-ipc".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime.block_on(run(path, updates, command_rx)),
                    Err(error) => {
                        updates.send(Update::ConfigError(error.to_string()));
                    }
                }
            });
        if let Err(error) = thread {
            setup_updates.send(Update::ConfigError(error.to_string()));
        }
        Self { commands: command_tx, updates: update_rx }
    }

    pub fn send_rpc(&self, purpose: Purpose, request: IpcRequest) -> Result<(), String> {
        self.send(Command::Rpc(purpose, request))
    }

    pub fn start_daemon(&self) -> Result<(), String> {
        self.send(Command::Start)
    }

    pub fn save(&self, config: Config) -> Result<(), String> {
        self.send(Command::Save(Box::new(config)))
    }

    pub fn encrypt(&self) -> Result<(), String> {
        self.send(Command::Encrypt)
    }

    pub fn export(&self, device_id: Option<String>, hours: f64) -> Result<(), String> {
        self.send(Command::Export { device_id, hours })
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.commands.try_send(command).map_err(|error| match error {
            async_mpsc::error::TrySendError::Full(_) => "请求队列繁忙，请稍后重试".into(),
            async_mpsc::error::TrySendError::Closed(_) => "后台通信线程已退出".into(),
        })
    }
}

async fn run(path: PathBuf, updates: Updates, mut commands: async_mpsc::Receiver<Command>) {
    match Config::load(&path) {
        Ok(loaded) => {
            updates.send(Update::Config(Box::new(loaded.config), loaded.secret_warnings));
        }
        Err(error) if !is_missing(&error) => {
            updates.send(Update::ConfigError(format!("读取配置失败 · {error}")));
        }
        Err(_) => {
            updates.send(Update::Config(Box::default(), Vec::new()));
        }
    }

    let pipe = river3_ipc::pipe_name_for_config(&path);
    let (reconnect, reconnect_rx) = tokio::sync::watch::channel(());
    let subscription = tokio::spawn(platform::subscribe(
        pipe.clone(),
        path.clone(),
        updates.clone(),
        reconnect_rx,
    ));
    let mut jobs = tokio::task::JoinSet::new();
    let mut id = 1_u64;

    loop {
        tokio::select! {
            command = commands.recv(), if jobs.len() < 16 => {
                let Some(command) = command else { break };
                id = id.wrapping_add(1);
                let (path, pipe, updates, reconnect) = (
                    path.clone(), pipe.clone(), updates.clone(), reconnect.clone()
                );
                jobs.spawn(async move {
                    let update = execute(command, id, path, &pipe, &reconnect).await;
                    updates.send(update);
                });
            }
            result = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(Err(error)) = result {
                    updates.send(Update::Message(Err(error.to_string())));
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
    tokio::task::spawn_blocking(job).await.map_err(|error| error.to_string())?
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
) -> Update {
    match command {
        Command::Rpc(purpose, request) => {
            let result = platform::rpc(pipe, id, &request).await;
            let result = match (result, request) {
                // Persisted records remain available if the daemon is stopped or an
                // older IPC peer fails to encode the list payload.
                (Err(rpc_error), IpcRequest::QueryEvents { device_id, limit }) => {
                    query_database(path, rpc_error, move |store| {
                        store.query_events(device_id.as_deref(), limit).map(IpcPayload::Events)
                    }).await
                }
                (Err(rpc_error), IpcRequest::QueryNotifyAudit { limit }) => {
                    query_database(path, rpc_error, move |store| {
                        store.query_notify_audit(limit).map(IpcPayload::NotifyAudit)
                    }).await
                }
                (Err(rpc_error), IpcRequest::QueryHistory { device_id, hours, max_points }) => {
                    query_database(path, rpc_error, move |store| {
                        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                        store.query_history(device_id.as_deref(), hours, max_points, now)
                            .map(IpcPayload::History)
                    }).await
                }
                (result, _) => result,
            };
            Update::Reply(purpose, Box::new(result))
        }
        Command::Start => {
            let result = platform::start_if_needed(pipe, &path).await;
            let _ = reconnect.send(());
            Update::Message(result)
        }
        Command::Save(config) => {
            let saved = file_job(move || {
                config.validate().map_err(|error| error.to_string())?;
                Config::save_atomic(&path, &config, true, true).map_err(|error| error.to_string())
            }).await;
            let result = match saved {
                Ok(()) => Ok(platform::rpc(pipe, id, &IpcRequest::ReloadConfig).await.err()),
                Err(error) => Err(error),
            };
            Update::Saved(result)
        }
        Command::Encrypt => Update::Encrypted(file_job(move || {
            let count = river3_storage::encrypt_config_file(&path, false)
                .map_err(|error| error.to_string())?;
            Ok(format!("已加密 {count} 项凭据"))
        }).await),
        Command::Export { device_id, hours } => Update::Message(file_job(move || {
            let (store, base_dir) = history_store(&path)?;
            let name = format!("river3-history-{}.csv", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f"));
            let target = base_dir.join(name);
            let count = store.export_csv(&target, device_id.as_deref(), Some(hours))
                .map_err(|error| error.to_string())?;
            Ok(format!("已导出 {count} 条记录 · {}", target.display()))
        }).await),
    }
}

async fn query_database(
    path: PathBuf,
    rpc_error: String,
    query: impl FnOnce(HistoryStore) -> Result<IpcPayload, river3_storage::StorageError> + Send + 'static,
) -> Result<IpcPayload, String> {
    file_job(move || {
        let (store, _) = history_store(&path)?;
        query(store).map_err(|error| error.to_string())
    }).await.map_err(|db_error| format!("{rpc_error} · {db_error}"))
}

#[cfg(windows)]
pub fn spawn_detached_daemon(config_path: &Path) -> Result<(), String> {
    use std::{os::windows::process::CommandExt, process::{Command, Stdio}};
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};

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
    command.args([std::ffi::OsStr::new("--config"), config_path.as_os_str()])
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
    use super::{spawn_detached_daemon, IpcPayload, IpcRequest, Path, PathBuf, PushEvent, Update, Updates};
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
        let line = encode_ndjson(&RpcEnvelope { id, request: request.clone() })
            .map_err(|error| error.to_string())?;
        client.write_all(line.as_bytes()).await.map_err(|error| error.to_string())?;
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

    pub(super) async fn rpc(pipe: &str, id: u64, request: &IpcRequest) -> Result<IpcPayload, String> {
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
                    Err(error) if matches!(request, IpcRequest::StopDaemon)
                        && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) =>
                    {
                        let starting = LAST_LAUNCH.lock().await
                            .is_some_and(|launched| launched.elapsed() < STARTUP_WINDOW);
                        if starting {
                            sleep(Duration::from_millis(200)).await;
                        } else {
                            return Ok(IpcPayload::Ack { message: "后台守护已停止".into() });
                        }
                    }
                    Err(error) => return Err(format!("无法连接后台守护 · {error}")),
                }
            };
            let mut lines = send(client, id, request).await?;
            let line = read_line(&mut lines).await?.ok_or("后台守护在响应前断开")?;
            reply(&line, id)
        }).await.map_err(|_| "守护请求超时".to_owned())?
    }

    pub(super) async fn start_if_needed(pipe: &str, config_path: &Path) -> Result<String, String> {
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
        super::file_job(move || spawn_detached_daemon(&path)).await?;
        *last_launch = Some(Instant::now());
        Ok("已启动后台守护进程，正在等待连接…".into())
    }

    async fn handshake(client: NamedPipeClient) -> Result<(PipeLines, river3_ipc::DaemonStatus), String> {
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
    ) {
        let mut startup = true;
        let mut delay = Duration::from_millis(300);
        loop {
            match open(&pipe) {
                Ok(client) => {
                    if let Ok(Ok((mut lines, status))) =
                        timeout(Duration::from_secs(5), handshake(client)).await
                    {
                        delay = Duration::from_millis(300);
                        if !updates.send(Update::Push(PushEvent::StatusUpdate(Box::new(status))))
                            || !updates.send(Update::Connected(true))
                        {
                            return;
                        }
                        while let Ok(Some(line)) = read_line(&mut lines).await {
                            if let Ok(event) = decode_ndjson::<PushEvent>(&line) {
                                if !updates.send(Update::Push(event)) {
                                    return;
                                }
                            }
                        }
                        if !updates.send(Update::Connected(false)) {
                            return;
                        }
                    }
                }
                Err(error) if startup && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {
                    if let Err(error) = start_if_needed(&pipe, &config_path).await {
                        updates.send(Update::Message(Err(error)));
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
    use super::{IpcPayload, IpcRequest, Path, PathBuf, Update, Updates};

    const UNAVAILABLE: &str = "后台守护通信需要 Windows Named Pipe";

    pub(super) async fn subscribe(
        _pipe: String,
        _config_path: PathBuf,
        updates: Updates,
        _reconnect: tokio::sync::watch::Receiver<()>,
    ) {
        updates.send(Update::Connected(false));
    }

    pub(super) async fn rpc(_pipe: &str, _id: u64, _request: &IpcRequest) -> Result<IpcPayload, String> {
        Err(UNAVAILABLE.into())
    }

    pub(super) async fn start_if_needed(_pipe: &str, _config_path: &Path) -> Result<String, String> {
        Err(UNAVAILABLE.into())
    }
}
