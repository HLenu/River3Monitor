//! Lean entrypoint for `river3d.exe` headless UPS monitoring daemon.

use clap::Parser;
use river3_daemon::{run_daemon, DaemonOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "river3d",
    version,
    about = "River3Monitor V3 headless UPS monitoring daemon"
)]
struct Cli {
    /// Path to TOML configuration file.
    #[arg(long, default_value = "config.toml", value_name = "PATH")]
    config: PathBuf,

    /// Enable verbose debug logging.
    #[arg(short, long)]
    verbose: bool,

    /// Emit `river3_status` v1 NDJSON lines to stdout on each fresh tick.
    #[arg(long)]
    stdout_status: bool,

    /// Force dry-run shutdown mode regardless of config file setting.
    #[arg(long)]
    dry_run: bool,

    /// Disable Windows Named Pipe IPC server.
    #[arg(long)]
    no_ipc: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let opts = DaemonOptions {
        config_path: cli.config,
        verbose: cli.verbose,
        stdout_status: cli.stdout_status,
        dry_run_override: cli.dry_run,
        enable_ipc: !cli.no_ipc,
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("river3d: failed to initialize tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    match rt.block_on(run_daemon(opts)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("river3d: {err:#}");
            ExitCode::from(1)
        }
    }
}
