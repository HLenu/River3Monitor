//! Headless River3Monitor V3 daemon runtime, OS shutdown executor, Named Pipe IPC server, and embedded Precision Web Dashboard.

pub mod doctor;
pub mod instance;
pub mod ipc_server;
pub mod runtime;
pub mod shutdown;
pub mod task_sched;
pub mod web;

pub use runtime::{run_daemon, DaemonOptions};
