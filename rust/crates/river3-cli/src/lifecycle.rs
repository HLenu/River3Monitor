use std::path::Path;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use river3_core::runtime::fmt_minutes;
use river3_daemon::{
    instance::InstanceGuard,
    shutdown::{cancel_shutdown_manual, OsCommandRunner, ShutdownExecutor},
    task_sched::{
        install_autostart, query_autostart_status, register_for_setup, remove_for_setup,
        restart_autostart, uninstall_autostart, DEFAULT_TASK_NAME,
    },
};
use river3_ipc::{DaemonStatus, IpcPayload, IpcRequest};
use tokio::time::{self, Duration};

use crate::{
    ipc::{ipc_call, unavailable},
    load_config, print_json, quantity,
};

#[derive(Subcommand)]
pub(crate) enum DaemonAction {
    Start,
    Stop,
    Status,
    Reload,
    Install {
        /// Opt-in setup mode. Never overwrite a task or start a daemon.
        #[arg(long)]
        register_only: bool,
        #[arg(long, default_value = DEFAULT_TASK_NAME)]
        task_name: String,
    },
    Uninstall {
        /// Only unregister a task pointing to this installation and config.
        #[arg(long)]
        if_owned: bool,
        #[arg(long, default_value = DEFAULT_TASK_NAME)]
        task_name: String,
    },
    Restart {
        #[arg(long, default_value = DEFAULT_TASK_NAME)]
        task_name: String,
    },
}

pub(crate) async fn daemon(path: &Path, action: DaemonAction) -> Result<()> {
    match action {
        DaemonAction::Start => start(path).await,
        DaemonAction::Stop => stop(path).await,
        DaemonAction::Reload => match ipc_call(path, IpcRequest::ReloadConfig).await? {
            IpcPayload::Ack { message } => {
                println!("{message}");
                Ok(())
            }
            _ => bail!("unexpected response to ReloadConfig"),
        },
        DaemonAction::Status => {
            match running_call(path, IpcRequest::Ping).await? {
                Some(IpcPayload::Pong {
                    version,
                    pid,
                    uptime_secs,
                }) => {
                    println!(
                        "river3d {version}  PID {pid}  up {}",
                        fmt_minutes(Some(uptime_secs as f64 / 60.0))
                    );
                    show_status(ipc_call(path, IpcRequest::GetStatus).await?, false)?;
                }
                Some(_) => bail!("unexpected response to Ping"),
                None => {
                    let task = query_autostart_status(Some(DEFAULT_TASK_NAME));
                    println!("Daemon is stopped");
                    println!("Task {DEFAULT_TASK_NAME}  {}", task.state);
                    if let Some(target) = task.target {
                        println!("{target}");
                    }
                    if !task.detail.is_empty() {
                        println!("{}", task.detail);
                    }
                }
            }
            Ok(())
        }
        DaemonAction::Install {
            task_name,
            register_only,
        } => {
            let exe = std::env::current_exe()?;
            let daemon = exe.with_file_name("river3d.exe");
            let target = if daemon.is_file() { &daemon } else { &exe };
            let config_path = path
                .canonicalize()
                .with_context(|| format!("resolving {}", path.display()))?;
            if register_only {
                if !daemon.is_file() {
                    bail!("当前目录缺少后台程序。未注册登录任务。");
                }
                if setup_check(path) != 0 {
                    bail!("请先配置监控数据源并检查自动关机状态");
                }
                print_task_result(register_for_setup(target, &config_path, Some(&task_name)))
            } else {
                print_task_result(install_autostart(target, &config_path, Some(&task_name)))
            }
        }
        DaemonAction::Uninstall {
            task_name,
            if_owned,
        } => {
            if if_owned {
                let daemon = std::env::current_exe()?.with_file_name("river3d.exe");
                print_task_result(remove_for_setup(&daemon, path, Some(&task_name)))
            } else {
                print_task_result(uninstall_autostart(Some(&task_name)))
            }
        }
        DaemonAction::Restart { task_name } => {
            print_task_result(restart_autostart(Some(&task_name)))
        }
    }
}

/// Never start the daemon to learn whether a fresh installation is configured.
pub(crate) fn setup_check(path: &Path) -> u8 {
    let loaded = match river3_storage::Config::load(path) {
        Ok(data) if data.secret_warnings.is_empty() => data,
        _ => return 21,
    };
    if loaded.config.safety.auto_shutdown {
        return 22;
    }
    if river3_transport::setup::check_source(
        &loaded.config,
        river3_transport::setup::has_cached_identity(&loaded.base_dir),
    )
    .is_err()
    {
        return 20;
    }
    0
}

fn print_task_result(result: std::result::Result<String, String>) -> Result<()> {
    println!("{}", result.map_err(anyhow::Error::msg)?);
    Ok(())
}

async fn running_call(path: &Path, request: IpcRequest) -> Result<Option<IpcPayload>> {
    match ipc_call(path, request).await {
        Ok(payload) => Ok(Some(payload)),
        Err(error) if unavailable(&error) && !InstanceGuard::is_instance_active(path) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
async fn start(path: &Path) -> Result<()> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    // If another instance (e.g. just launched by Task Scheduler during `daemon install`)
    // already holds the instance lock, wait up to 3s for its Named Pipe to become ready.
    if InstanceGuard::is_instance_active(path) {
        let ready = time::timeout(Duration::from_secs(3), async {
            loop {
                match ipc_call(path, IpcRequest::Ping).await {
                    Ok(IpcPayload::Pong { pid, .. }) => return Ok(Some(pid)),
                    Ok(_) => bail!("unexpected response to Ping"),
                    Err(error)
                        if unavailable(&error) && InstanceGuard::is_instance_active(path) =>
                    {
                        time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(error) if unavailable(&error) => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
        })
        .await;
        if let Ok(Ok(Some(pid))) = ready {
            println!("Daemon already running  PID {pid}");
            return Ok(());
        }
    }

    match running_call(path, IpcRequest::Ping).await? {
        Some(IpcPayload::Pong { pid, .. }) => {
            println!("Daemon already running  PID {pid}");
            return Ok(());
        }
        Some(_) => bail!("unexpected response to Ping"),
        None => {}
    }

    let exe = std::env::current_exe()?.with_file_name("river3d.exe");
    let mut child = Command::new(&exe)
        .arg("--config")
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    let pid = child.id();
    time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(status) = child.try_wait()? {
                bail!("river3d PID {pid} exited before becoming ready ({status})");
            }
            match ipc_call(path, IpcRequest::Ping).await {
                Ok(IpcPayload::Pong { pid: ready_pid, .. }) if ready_pid == pid => return Ok(()),
                Ok(IpcPayload::Pong { pid: ready_pid, .. }) => {
                    bail!("PID {ready_pid} acquired the daemon pipe while starting PID {pid}");
                }
                Ok(_) => bail!("unexpected response to Ping"),
                Err(error) if unavailable(&error) => time::sleep(Duration::from_millis(50)).await,
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .with_context(|| format!("river3d PID {pid} did not answer Ping within 3 seconds"))??;
    println!("Daemon started  PID {pid}");
    Ok(())
}

#[cfg(not(windows))]
async fn start(_path: &Path) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "detached river3d requires Windows",
    )
    .into())
}

async fn stop(path: &Path) -> Result<()> {
    let Some(payload) = running_call(path, IpcRequest::StopDaemon).await? else {
        println!("Daemon is already stopped");
        return Ok(());
    };
    let IpcPayload::Ack { .. } = payload else {
        bail!("unexpected response to StopDaemon");
    };
    time::timeout(Duration::from_secs(10), async {
        loop {
            if !InstanceGuard::is_instance_active(path) {
                match ipc_call(path, IpcRequest::Ping).await {
                    Err(error) if unavailable(&error) => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(_) => {}
                }
            }
            time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("daemon did not stop within 10 seconds")??;
    println!("Daemon stopped");
    Ok(())
}

pub(crate) async fn status(path: &Path, json: bool) -> Result<()> {
    match running_call(path, IpcRequest::GetStatus).await? {
        Some(payload) => show_status(payload, json),
        None => crate::storage::offline_status(&load_config(path)?, json),
    }
}

fn show_status(payload: IpcPayload, json: bool) -> Result<()> {
    let IpcPayload::Status(status) = payload else {
        bail!("unexpected response to GetStatus");
    };
    if json {
        print_json(&serde_json::to_value(&status)?)?;
    } else {
        print_live(&status);
    }
    Ok(())
}

pub(crate) fn print_live(status: &DaemonStatus) {
    for snapshot in std::iter::once(&status.primary).chain(&status.extras) {
        let health = if snapshot.offline {
            "offline"
        } else if snapshot.fresh {
            "live"
        } else {
            "stale"
        };
        println!(
            "{}  [{} · {health}]  Grid {}  SOC {}  In {}  Out {}  Runtime {}",
            snapshot.device_name,
            snapshot.source.label(),
            snapshot.grid.as_str(),
            quantity(snapshot.soc, "%"),
            quantity(snapshot.in_w, " W"),
            quantity(snapshot.out_w, " W"),
            fmt_minutes(snapshot.remain_min)
        );
    }
    if let Some(deadline) = status.shutdown.active_deadline_epoch {
        println!(
            "Shutdown in {:.0}s",
            (deadline - crate::storage::now_epoch()).max(0.0)
        );
    }
}

pub(crate) async fn cancel(path: &Path) -> Result<()> {
    if let Some(payload) = running_call(path, IpcRequest::CancelShutdown).await? {
        return print_ack(payload);
    }
    let loaded = load_config(path)?;
    let state = loaded.resolve_path(&loaded.config.monitor.state_file);
    print_task_result(cancel_shutdown_manual(
        &state,
        &loaded.config.safety,
        &OsCommandRunner,
    ))
}

pub(crate) async fn drill(path: &Path) -> Result<()> {
    if let Some(payload) = running_call(path, IpcRequest::TriggerDrill).await? {
        return print_ack(payload);
    }
    let loaded = load_config(path)?;
    let mut safety = loaded.config.safety;
    safety.dry_run = true;

    // Startup reconciliation may cancel an existing lease. Give the drill isolated state.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let state_dir =
        std::env::temp_dir().join(format!("river3-drill-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&state_dir)?;
    let executor = ShutdownExecutor::new(
        state_dir.join("monitor_state.json"),
        safety,
        std::sync::Arc::new(OsCommandRunner),
    );
    let notice = executor.trigger_manual_drill(None, &loaded.config.ecoflow.device_sn);
    std::fs::remove_dir(&state_dir)?;
    println!("{}\n{}", notice.title, notice.body);
    Ok(())
}

fn print_ack(payload: IpcPayload) -> Result<()> {
    match payload {
        IpcPayload::Ack { message } => {
            println!("{message}");
            Ok(())
        }
        _ => bail!("expected daemon acknowledgement"),
    }
}
