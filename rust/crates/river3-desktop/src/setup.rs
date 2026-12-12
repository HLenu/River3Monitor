//! First-run guidance and a closed, non-identifying support vocabulary.
//! Never format credentials, device names, paths, logs or server errors in a support code.
use river3_core::{grid::Grid, monitor::Source};
use river3_daemon::task_sched::logon::Logon;
use river3_storage::Config;
use river3_transport::setup::{check_source, SetupIssue};
use river3_transport::supervisor::resolve_source;

use crate::Desktop;

pub fn unconfigured(cfg: &Config) -> bool {
    cfg.ecoflow.source.trim().eq_ignore_ascii_case("auto") && resolve_source(cfg).is_err()
}

// This is deliberately narrower than a generic configuration save. The guided
// action only starts a monitoring-only source that the owner has selected.
pub fn can_connect(cfg: &Config, cached_identity: bool) -> Result<(), &'static str> {
    if cfg.safety.auto_shutdown {
        return Err("快捷连接只用于监控。请先核对电源策略中的自动关机设置。");
    }
    let source = check_source(cfg, cached_identity).map_err(|issue| match issue {
        SetupIssue::Selection => "请选择数据源。使用蓝牙时，请先扫描并选择自己的设备。",
        SetupIssue::BindBleDevice => "请先在蓝牙工具中选中并绑定自己的设备。",
        SetupIssue::BleSerial => "请填写设备信息页中的序列号 SN，不要填写蓝牙名称。",
        SetupIssue::BleIdentity => "首次使用请在本机填写自己的 App 账号，或填写已有的用户 ID。",
        SetupIssue::BleIdentityFormat => "请检查蓝牙用户 ID 的格式。",
        SetupIssue::AppAccount => "请在本机填写 App 账号、密码和设备序列号，核对账号区域。",
        SetupIssue::OpenApiKeys => "请在本机填写自己的 OpenAPI 凭据。",
        SetupIssue::OpenApiHost => "请检查 OpenAPI 服务地址的格式。",
        SetupIssue::OpenApiSerial => "请检查 OpenAPI 设备序列号的格式。",
        SetupIssue::HeartbeatSender => "请检查心跳发送端 IP 地址的格式。",
    })?;
    if source == Source::Heartbeat {
        return Err("心跳需单独核对发送端。请使用常规保存并在系统诊断中启动。");
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub struct Check {
    pub state: char,
    pub count: u8,
    pub hint: &'static str,
}

impl Check {
    pub(super) fn new(state: char, hint: &'static str) -> Self {
        Self {
            state,
            count: 0,
            hint,
        }
    }
}

fn source_key(source: Option<Source>) -> char {
    match source {
        Some(Source::Ble) => 'B',
        Some(Source::Local) => 'L',
        Some(Source::App) => 'A',
        Some(Source::Public) => 'P',
        Some(Source::Heartbeat) => 'H',
        None => 'U',
    }
}

fn task_key(task: Option<Logon>) -> char {
    match task {
        Some(Logon::Enabled) => 'E',
        Some(Logon::Missing) => 'M',
        Some(Logon::Disabled) => 'D',
        Some(Logon::NoTrigger) => 'N',
        Some(Logon::WrongTarget) => 'T',
        Some(Logon::Unknown) => 'U',
        Some(Logon::NotChecked) | None => 'Q',
    }
}

pub(super) fn code(
    source: Option<Source>,
    check: Check,
    task: Option<Logon>,
    shutdown: Option<(bool, bool)>,
) -> String {
    let safety = match shutdown {
        Some((_, true)) => 'D',
        Some((true, false)) => 'A',
        Some((false, false)) => 'O',
        None => 'U',
    };
    format!(
        "R3S1-{}{}{}{}{safety}",
        source_key(source),
        check.state,
        task_key(task),
        check.count.min(3)
    )
}

pub(super) fn reading(
    status: Option<&river3_ipc::DaemonStatus>,
    view: &crate::live_display::View<'_>,
    count: u8,
) -> Check {
    let Some(sample) = view.live else {
        return match status {
            Some(s) if s.primary.offline => Check::new(
                'O',
                "设备离线。检查电源和数据源，蓝牙用户请关闭其他正在连接设备的客户端。",
            ),
            Some(s) if s.primary.sample_at_ms.is_some() => Check::new(
                'S',
                "样本已过期。请核对系统时钟、蓝牙或网络连接，等待新读数。",
            ),
            _ => Check::new('W', "后台已连接。正在等待首个设备样本。"),
        };
    };
    if sample.grid == Grid::Unknown || sample.observed_grid != sample.grid {
        return Check::new(
            'G',
            "已有读数，市电状态仍待确认。请核对数据源，等待判定稳定。",
        );
    }
    Check {
        state: 'R',
        count,
        hint: if count < 3 {
            "请等待读数自动更新。重复显示的同一条读数只计一次。"
        } else {
            "已收到 3 个不同时间的设备样本。请分别核对市电和自动关机状态。"
        },
    }
}

impl Desktop {
    pub(super) fn setup_check(&self) -> Check {
        if self.config_error.is_some() || !self.secret_warnings.is_empty() {
            return Check::new(
                'C',
                "配置无法完整读取。请用原 Windows 账户打开，保留原配置，暂停覆盖保存。",
            );
        }
        if !self.connected {
            return if self.config_ready && check_source(&self.config, self.cached_identity).is_err()
            {
                Check::new(
                    'F',
                    "数据源信息不完整。请在数据源与账号中查看连接检查，核对后再连接。",
                )
            } else if self.config.safety.auto_shutdown {
                Check::new(
                    'D',
                    "自动关机已启用。仅打开界面不会启动后台，请先核对电源策略。",
                )
            } else {
                Check::new(
                    'D',
                    "尚未连接后台。请先保存配置，核对自动关机设置，再在本页启动后台。",
                )
            };
        }
        reading(
            self.status.as_deref(),
            &self.live_view(),
            self.live_display.confirmed(),
        )
    }

    pub(super) fn support_code(&self, check: Check) -> String {
        let status = self.status.as_deref().filter(|_| self.connected);
        code(
            status
                .map(|s| s.primary.source)
                .or_else(|| resolve_source(&self.config).ok()),
            check,
            self.startup.state(),
            status.map(|s| (s.shutdown.armed, s.shutdown.dry_run)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_setup_requires_bound_device_and_identity_but_never_arms() {
        let mut draft = Config::default();
        assert!(unconfigured(&draft));
        assert!(can_connect(&draft, false).is_err());
        draft.ble.enabled = true;
        draft.ble.address = "fixture".into();
        draft.ecoflow.source = "ble".into();
        assert!(can_connect(&draft, false).is_err());
        draft.ecoflow.device_sn = "test_only_3".into();
        assert!(can_connect(&draft, false).is_err());
        assert_eq!(can_connect(&draft, true), Ok(()));
        draft.ble.user_id = "test_user".into();
        assert_eq!(can_connect(&draft, false), Ok(()));
        assert!(!draft.safety.auto_shutdown);
        draft.safety.auto_shutdown = true;
        assert!(can_connect(&draft, false).is_err());
    }

    #[test]
    fn support_code_has_no_user_controlled_text() {
        let ok = Check {
            state: 'R',
            count: 3,
            hint: "do-not-copy",
        };
        assert_eq!(
            code(
                Some(Source::Ble),
                ok,
                Some(Logon::Enabled),
                Some((false, false))
            ),
            "R3S1-BRE3O"
        );
        assert_eq!(
            code(None, Check::new('F', "private"), Some(Logon::Missing), None),
            "R3S1-UFM0U"
        );
        assert_eq!(
            code(
                Some(Source::Local),
                Check::new('S', "private"),
                Some(Logon::Unknown),
                Some((true, true))
            ),
            "R3S1-LSU0D"
        );
    }
}
