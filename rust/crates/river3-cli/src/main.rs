#![forbid(unsafe_code)]

mod diagnostics;
mod health;
mod ipc;
mod lifecycle;
mod replay;
mod storage;
mod telemetry;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use river3_daemon::{run_daemon, DaemonOptions};
use river3_storage::{encrypt_config_file, Config, LoadedConfig};
use river3_transport::heartbeat::send_heartbeat_loop;

#[derive(Parser)]
#[command(name = "river3", version, about = "River3Monitor V3")]
struct Cli {
    #[arg(
        short,
        long,
        global = true,
        value_name = "PATH",
        default_value = "config.toml"
    )]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the monitor in the foreground.
    Run(RunArgs),
    /// Manage the background monitor and its scheduled task.
    Daemon {
        #[command(subcommand)]
        action: Option<lifecycle::DaemonAction>,
    },
    /// Read-only setup preflight. 20 no source, 21 unreadable, 22 shutdown policy needs owner review.
    SetupCheck,
    /// Show the latest monitor status.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Check live monitor readiness without starting it or triggering shutdown.
    Health {
        #[arg(long)]
        json: bool,
        /// Maximum age in seconds for both the snapshot and the estimated sample age.
        #[arg(long, default_value_t = 45, value_parser = clap::value_parser!(u64).range(1..=3600))]
        max_snapshot_age: u64,
        /// Also require real automatic shutdown to be configured (does not test execution).
        #[arg(long)]
        require_shutdown_configured: bool,
        /// Exact Windows task name to verify against this config.
        #[arg(long, default_value = river3_daemon::task_sched::DEFAULT_TASK_NAME)]
        task_name: String,
        /// Limit this check to live telemetry, skipping Windows task verification.
        #[arg(long, conflicts_with = "task_name")]
        telemetry_only: bool,
    },
    /// Stream monitor updates and device events.
    Watch,
    /// Check the configured telemetry source or scan for BLE devices.
    Probe {
        #[arg(long)]
        ble: bool,
        #[arg(long)]
        no_notify: bool,
    },
    /// Scan for or read an EcoFlow BLE device.
    Ble {
        #[command(subcommand)]
        action: BleAction,
    },
    /// Cancel a pending shutdown.
    CancelShutdown,
    /// Simulate a low-battery shutdown.
    Drill,
    /// Send a test notification.
    TestNotify {
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        channel: Option<String>,
    },
    /// Summarize or export recorded samples.
    History {
        #[arg(long, default_value_t = 24.0)]
        hours: f64,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        export: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Diagnose the configuration and host.
    Doctor {
        #[arg(long)]
        fix: bool,
        #[arg(long)]
        no_notify: bool,
        #[arg(long)]
        json: bool,
    },
    /// Protect or decrypt configuration secrets.
    EncryptConfig {
        #[arg(long)]
        decrypt: bool,
    },
    /// Migrate V2 configuration and CSV history.
    Migrate {
        /// Check config and CSV in memory, without changing files, tasks or the running monitor.
        #[arg(long, conflicts_with = "log_file")]
        check_only: bool,
        /// Optional path to write migration status and failure diagnostics.
        #[arg(long, value_name = "PATH")]
        log_file: Option<PathBuf>,
    },
    /// Send UDP heartbeats.
    HeartbeatSend {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 9999)]
        port: u16,
        #[arg(long, default_value_t = 60)]
        seconds: u64,
        #[arg(long, default_value_t = 1.0)]
        interval: f64,
        #[arg(long, default_value = "")]
        token: String,
    },
    /// Replay timestamped CSV metrics from stdin.
    Replay {
        #[arg(long)]
        simulate_shutdown: bool,
    },
    /// Replay timestamped MQTT or BLE packets from stdin.
    ReplayFrames,
    /// Run offline checks.
    Selftest,
    /// Measure local processing performance.
    Bench {
        #[arg(long, default_value_t = 50_000, value_parser = clap::value_parser!(u64).range(1..))]
        iterations: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Default)]
struct RunArgs {
    #[arg(short, long)]
    verbose: bool,
    #[arg(long, default_value_t = true)]
    stdout_status: bool,
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    no_ipc: bool,
}

#[derive(Subcommand)]
enum BleAction {
    Scan {
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u64).range(1..))]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    Read {
        #[arg(long)]
        sn: Option<String>,
        #[arg(long)]
        address: Option<String>,
        #[arg(long, default_value = "EF-R3")]
        name: String,
        #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u64).range(1..))]
        seconds: u64,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match execute(Cli::parse()).await {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("river3: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn execute(cli: Cli) -> Result<u8> {
    if let Command::Migrate {
        check_only: true, ..
    } = &cli.command
    {
        return Ok(storage::check_migration(&cli.config));
    }
    if matches!(&cli.command, Command::SetupCheck) {
        let code = lifecycle::setup_check(&cli.config);
        println!(
            "{}",
            match code {
                0 => "configured",
                20 => "setup_required",
                22 => "review_shutdown_policy",
                _ => "configuration_unavailable",
            }
        );
        return Ok(code);
    }
    if let Command::Health {
        json,
        max_snapshot_age,
        require_shutdown_configured,
        task_name,
        telemetry_only,
    } = &cli.command
    {
        return health::check(
            &cli.config,
            *json,
            *max_snapshot_age,
            *require_shutdown_configured,
            (!*telemetry_only).then_some(task_name.as_str()),
        )
        .await;
    }
    execute_ordinary(cli).await.map(|()| 0)
}

async fn execute_ordinary(cli: Cli) -> Result<()> {
    let path = &cli.config;
    match cli.command {
        Command::Run(args) => foreground(cli.config, &args).await,
        // Task Scheduler invokes the registered image as `daemon --config ...`.
        Command::Daemon { action: None } => foreground(cli.config, &RunArgs::default()).await,
        Command::Daemon {
            action: Some(action),
        } => lifecycle::daemon(path, action).await,
        Command::Status { json } => lifecycle::status(path, json).await,
        Command::Health { .. } | Command::SetupCheck => {
            unreachable!("preflight checks run before ordinary commands")
        }
        Command::Watch => ipc::watch(path).await,
        Command::Probe { ble: true, .. } => {
            let loaded = load_config(path)?;
            telemetry::scan(8, false, Some(&loaded.resolve_path("state/ble_scan.json"))).await
        }
        Command::Probe { no_notify, .. } => telemetry::probe(&load_config(path)?, no_notify).await,
        Command::Ble {
            action: BleAction::Scan { timeout, json },
        } => telemetry::scan(timeout, json, None).await,
        Command::Ble {
            action:
                BleAction::Read {
                    sn,
                    address,
                    name,
                    seconds,
                },
        } => {
            let loaded = load_config(path)?;
            telemetry::read_ble(
                &loaded,
                sn.as_deref(),
                address.as_deref(),
                Some(&name),
                seconds,
            )
            .await
        }
        Command::CancelShutdown => lifecycle::cancel(path).await,
        Command::Drill => lifecycle::drill(path).await,
        Command::TestNotify { channel } => {
            let loaded = load_config(path)?;
            ensure!(
                channel
                    .as_deref()
                    .is_none_or(|name| !name.trim().is_empty()),
                "--channel must not be blank"
            );
            ensure!(
                telemetry::notify(
                    &loaded,
                    channel.as_deref(),
                    "River3Monitor test",
                    "Test notification from River3Monitor V3."
                )
                .await,
                "no notification was delivered"
            );
            Ok(())
        }
        Command::History {
            hours,
            device,
            export,
            json,
        } => storage::history(
            &load_config(path)?,
            hours,
            device.as_deref(),
            export.as_deref(),
            json,
        ),
        Command::Doctor {
            fix,
            no_notify,
            json,
        } => {
            let loaded = load_config(path)?;
            let report = river3_daemon::doctor::run_doctor(&loaded, fix, !no_notify).await;
            if json {
                print_json(&serde_json::to_value(&report)?)?;
            } else {
                for check in &report.checks {
                    println!(
                        "{:<5}  {:<24} {}",
                        check.status.to_ascii_uppercase(),
                        check.name,
                        check.detail
                    );
                }
                println!(
                    "{} OK  {} WARN  {} FAIL",
                    report.passed, report.warned, report.failed
                );
            }
            ensure!(report.failed == 0, "{} doctor checks failed", report.failed);
            Ok(())
        }
        Command::EncryptConfig { decrypt } => {
            let count = encrypt_config_file(path, decrypt)?;
            let action = if decrypt { "Decrypted" } else { "Encrypted" };
            println!("{action} {count} secrets");
            Ok(())
        }
        Command::Migrate {
            check_only: true, ..
        } => unreachable!("handled before ordinary commands"),
        Command::Migrate {
            check_only: false,
            log_file,
        } => storage::migrate_with_log(path, log_file.as_deref()),
        Command::HeartbeatSend {
            host,
            port,
            seconds,
            interval,
            token,
        } => heartbeat_send(&host, port, seconds, interval, &token).await,
        Command::Replay { simulate_shutdown } => replay::run(false, simulate_shutdown),
        Command::ReplayFrames => replay::run(true, false),
        Command::Selftest => diagnostics::selftest(),
        Command::Bench { iterations, json } => diagnostics::bench(iterations, json),
    }
}

async fn foreground(config_path: PathBuf, args: &RunArgs) -> Result<()> {
    run_daemon(DaemonOptions {
        config_path,
        verbose: args.verbose,
        stdout_status: args.stdout_status,
        dry_run_override: args.dry_run,
        enable_ipc: !args.no_ipc,
    })
    .await
}

async fn heartbeat_send(
    host: &str,
    port: u16,
    seconds: u64,
    interval: f64,
    token: &str,
) -> Result<()> {
    let interval = Duration::try_from_secs_f64(interval).context("invalid heartbeat interval")?;
    ensure!(!interval.is_zero(), "heartbeat interval must be positive");
    let target = tokio::net::lookup_host((host, port))
        .await?
        .next()
        .context("host resolved to no addresses")?;
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let send = send_heartbeat_loop(
        target,
        Some(token),
        interval,
        Duration::from_secs(seconds),
        receiver,
    );
    tokio::pin!(send);
    let count = tokio::select! {
        result = &mut send => result?,
        signal = tokio::signal::ctrl_c() => {
            signal?;
            let _ = stop.send(true);
            send.await?
        }
    };
    println!("Sent {count} heartbeats to {target}");
    Ok(())
}

fn load_config(path: &Path) -> Result<LoadedConfig> {
    Config::load(path).with_context(|| format!("loading {}", path.display()))
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn quantity(value: Option<f64>, unit: &str) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value:.1}{unit}"))
}
