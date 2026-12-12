use std::path::Path;

use anyhow::Result;
use river3_core::grid::Grid;
use river3_daemon::task_sched::logon::{check_bounded, Logon};
use river3_ipc::{DaemonStatus, IpcPayload, IpcRequest};
use serde_json::json;

use crate::{
    ipc::{ipc_call, unavailable},
    print_json,
    storage::now_epoch,
};

const SCHEMA: &str = "river3.health.v1";
const MAX_CLOCK_SKEW_SECS: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Healthy,
    IpcUnavailable,
    IpcError,
    TelemetryUnhealthy,
    ShutdownNotConfigured,
    StartupMissing,
    StartupInvalid,
    StartupUnknown,
}

impl Readiness {
    fn key(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::IpcUnavailable => "ipc_unavailable",
            Self::IpcError => "ipc_error",
            Self::TelemetryUnhealthy => "telemetry_unhealthy",
            Self::ShutdownNotConfigured => "shutdown_not_configured",
            Self::StartupMissing => "startup_missing",
            Self::StartupInvalid => "startup_invalid",
            Self::StartupUnknown => "startup_unknown",
        }
    }

    fn exit(self) -> u8 {
        match self {
            Self::Healthy => 0,
            Self::IpcUnavailable => 10,
            Self::IpcError => 11,
            Self::TelemetryUnhealthy => 12,
            Self::ShutdownNotConfigured => 13,
            Self::StartupMissing => 14,
            Self::StartupInvalid => 15,
            Self::StartupUnknown => 16,
        }
    }
}

fn startup_key(task: Logon) -> &'static str {
    match task {
        Logon::Enabled => "enabled",
        Logon::Missing => "missing",
        Logon::Disabled => "disabled",
        Logon::NoTrigger => "no_enabled_logon_trigger",
        Logon::WrongTarget => "invalid_target",
        Logon::Unknown => "query_failed",
        Logon::NotChecked => "not_checked",
    }
}

// Report current monitoring failures first. Keep registration visible in all cases.
fn overall(live: Readiness, reason: &'static str, task: Logon) -> (Readiness, &'static str) {
    if live != Readiness::Healthy {
        return (live, reason);
    }
    let state = match task {
        Logon::Missing => Readiness::StartupMissing,
        Logon::Disabled | Logon::NoTrigger | Logon::WrongTarget => Readiness::StartupInvalid,
        Logon::Unknown => Readiness::StartupUnknown,
        Logon::Enabled | Logon::NotChecked => return (live, reason),
    };
    (state, startup_key(task))
}

fn registration(path: &Path, name: Option<&str>) -> Logon {
    let Some(name) = name else {
        return Logon::NotChecked;
    };
    check_bounded(name, path)
}

// sample_at_ms and uptime_secs share a monotonic origin. Uptime is truncated to
// whole seconds at publication. Add snapshot age for a conservative estimate.
fn sample_age(status: &DaemonStatus, now: f64) -> Option<f64> {
    let ms = status.primary.sample_at_ms?;
    let delta = status.uptime_secs as f64 - ms as f64 / 1000.0;
    let snapshot_age = now - status.primary.ts_epoch;
    if delta <= -1.0
        || !snapshot_age.is_finite()
        || status.primary.ts_epoch <= 0.0
        || snapshot_age < -MAX_CLOCK_SKEW_SECS
    {
        return None;
    }
    Some(delta.max(0.0) + snapshot_age.max(0.0))
}

fn telemetry_issue(status: &DaemonStatus, now: f64, max_age: u64) -> Option<&'static str> {
    let sample = &status.primary;
    if sample.sample_at_ms.is_none() {
        return Some("no_sample");
    }
    if sample.offline {
        return Some("device_offline");
    }
    if !sample.fresh {
        return Some("device_data_stale");
    }
    let age = now - sample.ts_epoch;
    if !age.is_finite() || sample.ts_epoch <= 0.0 || age < -MAX_CLOCK_SKEW_SECS {
        return Some("snapshot_clock_invalid");
    }
    if age > max_age as f64 {
        return Some("snapshot_stale");
    }
    match sample_age(status, now) {
        None => return Some("sample_clock_invalid"),
        Some(secs) if secs > max_age as f64 => return Some("sample_stale"),
        _ => {}
    }
    if sample.grid == Grid::Unknown || sample.observed_grid == Grid::Unknown {
        return Some("mains_unknown");
    }
    if sample.grid != sample.observed_grid {
        return Some("mains_transition_pending");
    }
    None
}

fn classify(
    status: &DaemonStatus,
    now: f64,
    max_age: u64,
    require_shutdown_configured: bool,
) -> (Readiness, &'static str) {
    if let Some(issue) = telemetry_issue(status, now, max_age) {
        return (Readiness::TelemetryUnhealthy, issue);
    }
    if require_shutdown_configured && (status.shutdown.dry_run || !status.shutdown.armed) {
        return (
            Readiness::ShutdownNotConfigured,
            "shutdown_disabled_or_dry_run",
        );
    }
    (Readiness::Healthy, "reading_is_fresh")
}

pub(crate) async fn check(
    path: &Path,
    as_json: bool,
    max_age: u64,
    require_shutdown_configured: bool,
    task_name: Option<&str>,
) -> Result<u8> {
    let task = registration(path, task_name);
    // Deliberately no offline history fallback, configuration mutation or start/drill request.
    let reply = ipc_call(path, IpcRequest::GetStatus).await;
    let now = now_epoch();
    let (result, reason, status) = match reply {
        Ok(IpcPayload::Status(status))
            if river3_ipc::pipe_name_for_config(Path::new(&status.config_path))
                != river3_ipc::pipe_name_for_config(path) =>
        {
            (Readiness::IpcError, "config_mismatch", None)
        }
        Ok(IpcPayload::Status(status)) => {
            let (result, reason) = classify(&status, now, max_age, require_shutdown_configured);
            (result, reason, Some(status))
        }
        Ok(_) => (Readiness::IpcError, "unexpected_reply", None),
        Err(err) if unavailable(&err) => (Readiness::IpcUnavailable, "no_local_ipc_endpoint", None),
        Err(_) => (Readiness::IpcError, "cannot_read_status", None),
    };
    let live = result;
    let (result, reason) = overall(live, reason, task);
    let sample_secs = status.as_ref().and_then(|s| sample_age(s, now));
    let snapshot_age = status.as_ref().and_then(|s| {
        let age = now - s.primary.ts_epoch;
        (s.primary.ts_epoch > 0.0 && age.is_finite() && age >= -MAX_CLOCK_SKEW_SECS)
            .then_some(age.max(0.0))
    });
    if as_json {
        print_json(&json!({
            "schema": SCHEMA,
            "state": result.key(),
            "startup": startup_key(task),
            "live_state": if live == Readiness::ShutdownNotConfigured { "healthy" } else { live.key() },
            "sample_at_ms": status.as_ref().and_then(|s| s.primary.sample_at_ms),
            "sample_age_estimate_secs": sample_secs,
            "reason": reason,
            "exit_code": result.exit(),
            "daemon_pid": status.as_ref().map(|s| s.pid),
            "snapshot_age_secs": snapshot_age,
            "source": status.as_ref().map(|s| &s.active_source),
            "grid": status.as_ref().map(|s| &s.primary.grid),
            "shutdown_config": status.as_ref().map(|s| json!({
                "enabled": s.shutdown.armed,
                "dry_run": s.shutdown.dry_run,
            })),
        }))?;
    } else {
        let message = match result {
            Readiness::Healthy if task == Logon::NotChecked => "采样正常，未检查自启",
            Readiness::Healthy => "运行正常",
            Readiness::StartupMissing => "自启缺失，当前仍在采样",
            Readiness::StartupInvalid => "自启失效，当前仍在采样",
            Readiness::StartupUnknown => "自启状态无法确认，当前仍在采样",
            Readiness::IpcUnavailable => "服务未运行或配置路径不匹配（未找到本地管道）",
            Readiness::IpcError => "无法读取服务状态",
            Readiness::TelemetryUnhealthy
                if matches!(reason, "mains_unknown" | "mains_transition_pending") =>
            {
                "市电状态待确认"
            }
            Readiness::TelemetryUnhealthy => "无新样本或样本时间异常",
            Readiness::ShutdownNotConfigured => "自动关机未启用或处于演练模式",
        };
        println!("{message} ({reason})");
        let label = match task {
            Logon::Enabled => "已启用，登录触发器和配置路径匹配",
            Logon::Missing => "任务缺失",
            Logon::Disabled => "任务已禁用",
            Logon::NoTrigger => "没有启用的登录触发器",
            Logon::WrongTarget => "启动命令或配置路径不匹配",
            Logon::Unknown => "无法确认，请检查任务计划程序和访问权限",
            Logon::NotChecked => "未检查",
        };
        println!("登录自启：{label}");
        if let Some(age) = sample_secs {
            println!("最近样本：约 {age:.1} 秒前");
        }
        if let Some(s) = status {
            println!(
                "PID {}  ·  {}  ·  {}",
                s.pid,
                s.active_source,
                s.primary.grid.zh_text()
            );
            if let Some(age) = snapshot_age {
                println!("状态快照：{age:.1} 秒前");
            }
            println!(
                "自动关机配置：{}（仅显示设置，未测试执行）",
                match (s.shutdown.armed, s.shutdown.dry_run) {
                    (false, _) => "关闭",
                    (true, true) => "演练模式",
                    (true, false) => "启用",
                }
            );
        }
    }
    Ok(result.exit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_snapshot_cannot_hide_old_or_impossible_sample_clock() {
        let mut s = fixture();
        s.uptime_secs = 66;
        assert_eq!(telemetry_issue(&s, 1000.0, 45), Some("sample_stale"));
        s.uptime_secs = 65;
        assert_eq!(telemetry_issue(&s, 1000.0, 45), None);
        s.primary.sample_at_ms = Some(65_999);
        assert_eq!(telemetry_issue(&s, 1000.0, 45), None);
        s.primary.sample_at_ms = Some(66_000);
        assert_eq!(
            telemetry_issue(&s, 1000.0, 45),
            Some("sample_clock_invalid")
        );
    }

    #[test]
    fn task_losses_cannot_hide_behind_live_ipc_or_replace_a_live_failure() {
        for (task, code) in [
            (Logon::Enabled, 0),
            (Logon::Missing, 14),
            (Logon::Disabled, 15),
            (Logon::NoTrigger, 15),
            (Logon::WrongTarget, 15),
            (Logon::Unknown, 16),
        ] {
            assert_eq!(
                overall(Readiness::Healthy, "reading_is_fresh", task)
                    .0
                    .exit(),
                code
            );
            for bad in [
                Readiness::IpcUnavailable,
                Readiness::IpcError,
                Readiness::TelemetryUnhealthy,
            ] {
                assert_eq!(overall(bad, "fixture", task), (bad, "fixture"));
            }
        }
        assert_eq!(startup_key(Logon::Unknown), "query_failed");
    }

    fn fixture() -> DaemonStatus {
        serde_json::from_str(include_str!("../tests/fixtures/health-status.json")).unwrap()
    }

    #[test]
    fn startup_without_a_sample_never_reports_healthy() {
        let mut s = fixture();
        s.primary.sample_at_ms = None;
        assert_eq!(
            classify(&s, 1000.0, 45, false),
            (Readiness::TelemetryUnhealthy, "no_sample")
        );
    }

    #[test]
    fn rejects_old_or_inconsistent_readings_but_accepts_confirmed_outage() {
        let mut s = fixture();
        assert_eq!(classify(&s, 1045.0, 45, false).0, Readiness::Healthy);
        assert_eq!(telemetry_issue(&s, 1045.001, 45), Some("snapshot_stale"));
        assert_eq!(
            telemetry_issue(&s, 994.0, 45),
            Some("snapshot_clock_invalid")
        );
        s.primary.fresh = false;
        assert_eq!(telemetry_issue(&s, 1000.0, 45), Some("device_data_stale"));
        s.primary.fresh = true;
        s.primary.offline = true;
        assert_eq!(telemetry_issue(&s, 1000.0, 45), Some("device_offline"));
        s.primary.offline = false;
        s.primary.observed_grid = Grid::Unknown;
        assert_eq!(telemetry_issue(&s, 1000.0, 45), Some("mains_unknown"));
        s.primary.observed_grid = Grid::Offline;
        assert_eq!(
            telemetry_issue(&s, 1000.0, 45),
            Some("mains_transition_pending")
        );
        s.primary.grid = Grid::Offline;
        assert_eq!(classify(&s, 1000.0, 45, false).0, Readiness::Healthy);
    }

    #[test]
    fn read_only_monitoring_and_shutdown_configuration_are_independent() {
        let mut s = fixture();
        assert_eq!(
            classify(&s, 1000.0, 45, true).0,
            Readiness::ShutdownNotConfigured
        );
        s.shutdown.armed = true;
        s.shutdown.dry_run = true;
        assert_eq!(
            classify(&s, 1000.0, 45, true).0,
            Readiness::ShutdownNotConfigured
        );
        assert_eq!(classify(&s, 1000.0, 45, false).0, Readiness::Healthy);
        s.shutdown.dry_run = false;
        assert_eq!(classify(&s, 1000.0, 45, true).0, Readiness::Healthy);
    }
}
