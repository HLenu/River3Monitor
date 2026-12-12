//! Comprehensive 7-point self-diagnosis and optional maintenance cleanup (`doctor`).

use crate::instance::InstanceGuard;
use crate::task_sched::{
    logon::{check_bounded, Logon},
    DEFAULT_TASK_NAME,
};
use river3_core::monitor::Source;
use river3_ipc::{DoctorCheck, DoctorReport};
use river3_notify::send_test_notify;
use river3_storage::config::{Config, LoadedConfig};
use river3_storage::secrets::{available as dpapi_available, DPAPI_PREFIX};
use river3_storage::sqlite::HistoryStore;
use river3_transport::ble::scan_ble_devices;
use river3_transport::local_ups::read_local_ups;
use river3_transport::supervisor::resolve_source;
use river3_transport::unix_secs;
use std::path::Path;
use std::time::{Duration, SystemTime};

const AGED_DUMP_MAX_AGE: Duration = Duration::from_secs(7 * 86_400);
const BLE_SCAN_TIMEOUT: Duration = Duration::from_secs(4);

/// Runs all 7 diagnostic checks (`config`, `source`, `storage`, `ble`, `notify`, `autostart`, `instance`).
pub async fn run_doctor(loaded: &LoadedConfig, fix: bool, send_notify: bool) -> DoctorReport {
    let mut checks = Vec::with_capacity(7);

    checks.push(check_config(loaded));

    let resolved_source = resolve_source(&loaded.config);
    checks.push(check_source(loaded, &resolved_source));
    checks.push(check_storage(loaded, fix));
    checks.push(check_ble(loaded, &resolved_source).await);
    checks.push(check_notify(loaded, send_notify).await);
    let path = loaded.path.clone();
    let registration = tokio::task::spawn_blocking(move || check_bounded(DEFAULT_TASK_NAME, &path))
        .await
        .unwrap_or(Logon::Unknown);
    checks.push(check_autostart(registration));
    checks.push(check_instance(loaded));

    let passed = checks.iter().filter(|c| c.status == "OK").count();
    let warned = checks.iter().filter(|c| c.status == "WARN").count();
    let failed = checks.iter().filter(|c| c.status == "FAIL").count();

    DoctorReport {
        passed,
        warned,
        failed,
        checks,
    }
}

fn mk_check(name: &str, status: &str, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_string(),
        status: status.to_string(),
        detail: detail.into(),
    }
}

fn check_config(loaded: &LoadedConfig) -> DoctorCheck {
    if !loaded.path.is_file() {
        return mk_check(
            "config",
            "FAIL",
            format!("配置文件不存在: {}", loaded.path.display()),
        );
    }
    if !loaded.secret_warnings.is_empty() {
        return mk_check(
            "config",
            "FAIL",
            format!("DPAPI 密钥解密失败: {}", loaded.secret_warnings.join("; ")),
        );
    }
    if cfg!(windows)
        && dpapi_available()
        && has_plaintext_secret_on_disk(&loaded.path, &loaded.config)
    {
        return mk_check(
            "config",
            "WARN",
            "检测到配置文件包含明文密钥，建议执行 encrypt-config 使用 Windows DPAPI 加密",
        );
    }
    mk_check(
        "config",
        "OK",
        format!("配置文件有效: {}", loaded.path.display()),
    )
}

fn has_plaintext_secret_on_disk(path: &Path, cfg: &Config) -> bool {
    let Ok(raw_text) = std::fs::read_to_string(path) else {
        return false;
    };
    let active_lines: Vec<&str> = raw_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && line.contains('='))
        .collect();

    let mut secrets: Vec<&str> = vec![
        &cfg.ecoflow.app_password,
        &cfg.ecoflow.access_key,
        &cfg.ecoflow.secret_key,
        &cfg.push.smtp.password,
        &cfg.push.wecom.webhook,
        &cfg.push.dingtalk.webhook,
        &cfg.push.feishu.webhook,
        &cfg.push.serverchan.sendkey,
        &cfg.push.pushplus.token,
        &cfg.push.bark.key,
        &cfg.push.ntfy.token,
        &cfg.push.telegram.bot_token,
        &cfg.push.webhook.url,
        &cfg.web.token,
        &cfg.heartbeat.token,
    ];
    for url in &cfg.push.apprise.urls {
        secrets.push(url);
    }

    secrets.into_iter().any(|val| {
        let trimmed = val.trim();
        !trimmed.is_empty()
            && !trimmed.starts_with(DPAPI_PREFIX)
            && active_lines.iter().any(|line| line.contains(trimmed))
    })
}

fn check_source(
    loaded: &LoadedConfig,
    resolved: &Result<Source, river3_transport::TransportError>,
) -> DoctorCheck {
    let source = match resolved {
        Ok(src) => *src,
        Err(err) => {
            return mk_check("source", "FAIL", format!("无法解析采集源: {err}"));
        }
    };

    let eco = &loaded.config.ecoflow;
    let sn_missing = eco.device_sn.trim().is_empty();
    let has_app_creds = !eco.app_email.trim().is_empty() && !eco.app_password.is_empty();
    let has_pub_creds = !eco.access_key.trim().is_empty() && !eco.secret_key.trim().is_empty();

    match source {
        Source::Ble => {
            if sn_missing {
                mk_check("source", "FAIL", "BLE 模式缺少必需的 ecoflow.device_sn")
            } else {
                mk_check(
                    "source",
                    "OK",
                    format!("已选择源: ble（SN: {}）", eco.device_sn.trim()),
                )
            }
        }
        Source::App => {
            if !has_app_creds {
                mk_check(
                    "source",
                    "FAIL",
                    "App MQTT 模式缺少 app_email 或 app_password",
                )
            } else if sn_missing {
                mk_check(
                    "source",
                    "FAIL",
                    "App MQTT 模式缺少必需的 ecoflow.device_sn",
                )
            } else {
                mk_check(
                    "source",
                    "OK",
                    format!("已选择源: app（SN: {}）", eco.device_sn.trim()),
                )
            }
        }
        Source::Public => {
            if !has_pub_creds {
                mk_check(
                    "source",
                    "FAIL",
                    "OpenAPI 模式缺少 access_key 或 secret_key",
                )
            } else if sn_missing {
                mk_check(
                    "source",
                    "WARN",
                    "已选择源: public（未指定 device_sn，将自动匹配设备列表）",
                )
            } else {
                mk_check(
                    "source",
                    "OK",
                    format!("已选择源: public（SN: {}）", eco.device_sn.trim()),
                )
            }
        }
        Source::Local => {
            if !cfg!(windows) {
                mk_check("source", "FAIL", "local 模式仅支持 Windows 系统")
            } else {
                match read_local_ups(0) {
                    Ok((metrics, _)) if metrics.latest().is_some() => {
                        mk_check("source", "OK", "Windows 本地 UPS 电池状态可读")
                    }
                    Ok(_) => mk_check(
                        "source",
                        "WARN",
                        "Windows 本地电源 API 可用，但未检测到电池/UPS 数据",
                    ),
                    Err(err) => mk_check("source", "FAIL", format!("读取本地 UPS 失败: {err}")),
                }
            }
        }
        Source::Heartbeat => {
            if loaded.config.heartbeat.port == 0 {
                mk_check("source", "FAIL", "heartbeat.port 无效")
            } else {
                mk_check(
                    "source",
                    "OK",
                    format!(
                        "已选择源: heartbeat（UDP 端口 {}）",
                        loaded.config.heartbeat.port
                    ),
                )
            }
        }
    }
}

fn check_storage(loaded: &LoadedConfig, fix: bool) -> DoctorCheck {
    let db_path = loaded.resolve_path(&loaded.config.monitor.db_file);
    let state_path = loaded.resolve_path(&loaded.config.monitor.state_file);

    let store = match HistoryStore::open(&db_path) {
        Ok(s) => s,
        Err(err) => {
            return mk_check(
                "storage",
                "FAIL",
                format!("无法打开 SQLite 数据库 {}: {err}", db_path.display()),
            );
        }
    };

    if let Some(state_dir) = state_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Err(err) = std::fs::create_dir_all(state_dir) {
            return mk_check(
                "storage",
                "FAIL",
                format!("无法创建状态目录 {}: {err}", state_dir.display()),
            );
        }
        let probe = state_dir.join(format!(".doctor_probe_{}.tmp", std::process::id()));
        if let Err(err) = std::fs::write(&probe, b"ok") {
            return mk_check(
                "storage",
                "FAIL",
                format!("状态目录不可写 {}: {err}", state_dir.display()),
            );
        }
        let _ = std::fs::remove_file(&probe);
    }

    let now_epoch = unix_secs() as f64;
    let rows = match store.query_history(None, 0.0, 1, now_epoch) {
        Ok(resp) => resp.summary.rows,
        Err(err) => {
            return mk_check("storage", "FAIL", format!("SQLite 查询失败: {err}"));
        }
    };

    if !fix {
        return mk_check(
            "storage",
            "OK",
            format!(
                "SQLite 正常（{}，共 {rows} 条采样），状态目录可写",
                db_path.display()
            ),
        );
    }

    let now_ms = (now_epoch * 1000.0).round() as i64;
    let pruned = store
        .prune_older_than(loaded.config.monitor.retention_days, now_ms)
        .unwrap_or(0);

    let logs_dir = loaded
        .resolve_path(&loaded.config.monitor.log_file)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| loaded.resolve_path("logs"));
    let cleaned = clean_aged_v2_dumps(&logs_dir);

    mk_check(
        "storage",
        "OK",
        format!(
            "SQLite 正常（共 {rows} 条采样）；fix 已清理过期数据库记录 {pruned} 条、旧版临时文件 {cleaned} 个"
        ),
    )
}

fn clean_aged_v2_dumps(logs_dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(logs_dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_v2_dump_filename(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now
            .duration_since(modified)
            .is_ok_and(|age| age > AGED_DUMP_MAX_AGE)
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

fn is_v2_dump_filename(name: &str) -> bool {
    (name.starts_with("quota_dump_") && name.ends_with(".json"))
        || name == "ble_result.json"
        || name == "_ble_scan.json"
        || (name.starts_with("_gui_") && name.ends_with(".toml"))
        || name == "smtp_received.json"
}

async fn check_ble(
    loaded: &LoadedConfig,
    resolved: &Result<Source, river3_transport::TransportError>,
) -> DoctorCheck {
    let explicit_ble = matches!(resolved, Ok(Source::Ble));
    let auto_mode = loaded
        .config
        .ecoflow
        .source
        .trim()
        .eq_ignore_ascii_case("auto");

    if !loaded.config.ble.enabled && !explicit_ble && !auto_mode {
        return mk_check("ble", "OK", "BLE 未启用且当前源非 BLE，跳过蓝牙扫描");
    }

    match scan_ble_devices(BLE_SCAN_TIMEOUT).await {
        Ok(devices) => {
            let ecoflow_count = devices.iter().filter(|d| d.is_ecoflow).count();
            if ecoflow_count > 0 {
                mk_check(
                    "ble",
                    "OK",
                    format!(
                        "扫描到 {} 个蓝牙设备，其中 {} 个疑似 EcoFlow 设备",
                        devices.len(),
                        ecoflow_count
                    ),
                )
            } else if InstanceGuard::is_instance_active(&loaded.path) {
                mk_check(
                    "ble",
                    "OK",
                    format!(
                        "蓝牙适配器可用（扫描到 {} 个设备）；当前监控进程已连接设备时 River 3 会停止 BLE 广播",
                        devices.len()
                    ),
                )
            } else {
                mk_check(
                    "ble",
                    "WARN",
                    format!("扫描到 {} 个蓝牙设备，但未发现 EcoFlow 设备", devices.len()),
                )
            }
        }
        Err(err) => {
            let status = if explicit_ble { "FAIL" } else { "WARN" };
            mk_check("ble", status, format!("蓝牙扫描不可用或超时: {err}"))
        }
    }
}

async fn check_notify(loaded: &LoadedConfig, send_notify: bool) -> DoctorCheck {
    let channels = loaded.effective_channels();
    if channels.is_empty() {
        return mk_check("notify", "WARN", "未启用任何推送通知通道");
    }
    if !send_notify {
        return mk_check(
            "notify",
            "OK",
            format!("已启用通道: {}", channels.join(", ")),
        );
    }

    let rec = send_test_notify(
        &loaded.config.push,
        &channels,
        None,
        "River3Monitor V3 Doctor 自检",
        "这是一条自检测试通知，用于验证推送通道连通性。",
    )
    .await;

    if rec.success {
        mk_check(
            "notify",
            "OK",
            format!("测试通知发送成功（通道: {}）", channels.join(", ")),
        )
    } else {
        let failures: Vec<String> = rec
            .results
            .iter()
            .filter(|r| r.status != "ok")
            .map(|r| format!("{}: {}", r.channel, r.detail))
            .collect();
        mk_check(
            "notify",
            "WARN",
            format!("部分或全部测试推送失败: {}", failures.join("; ")),
        )
    }
}

fn check_autostart(result: Logon) -> DoctorCheck {
    let msg = match result {
        Logon::Enabled => "当前用户的登录任务已启用。请另外核对后台和采样。",
        Logon::Missing => "未找到登录任务。只手动监控时可保留现状。",
        Logon::Disabled => "登录任务已禁用。",
        Logon::NoTrigger => "没有适用于当前用户的有效登录触发器。",
        Logon::WrongTarget => "请核对任务运行账户、程序及配置路径。",
        Logon::Unknown | Logon::NotChecked => "无法核实登录任务，请检查权限。",
    };
    mk_check(
        "autostart",
        if result == Logon::Enabled {
            "OK"
        } else {
            "WARN"
        },
        msg,
    )
}

fn check_instance(loaded: &LoadedConfig) -> DoctorCheck {
    if InstanceGuard::is_instance_active(&loaded.path) {
        mk_check("instance", "OK", "已发现实例锁。采样状态请另行核对。")
    } else {
        mk_check(
            "instance",
            "WARN",
            "未发现运行中的监控实例，或无法核实实例状态。",
        )
    }
}
