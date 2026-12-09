use eframe::egui::{self, RichText, Ui};
use river3_ipc::IpcRequest;

use super::{heading, number, section, string_list, text_field};
use crate::{ipc_client::Purpose, theme::Palette, Desktop};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &Palette, now: f64) {
    heading(ui, "电源保护");
    ui.add_enabled_ui(app.config_ready, |ui| {
        section(ui, palette, "低电量告警", |ui| {
            let monitor = &mut app.config.monitor;
            ui.horizontal_wrapped(|ui| {
                ui.label("电量阈值");
                let mut remove = None;
                for (index, tier) in monitor.low_battery_thresholds.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.add(egui::DragValue::new(tier).range(0.0..=100.0).suffix("%"));
                        if ui.small_button("×").on_hover_text("移除该阈值").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                if let Some(index) = remove {
                    monitor.low_battery_thresholds.remove(index);
                }
                if ui.small_button("添加").clicked() {
                    monitor.low_battery_thresholds.push(10.0);
                }
                if ui.small_button("重置").clicked() {
                    monitor.low_battery_thresholds = vec![50.0, 30.0, 20.0, 10.0];
                }
            });
            ui.checkbox(&mut monitor.auto_safe_threshold, "自动安全阈值");
            ui.checkbox(&mut monitor.low_battery_only_on_outage, "仅停电时告警");
            number(
                ui,
                "电量回差",
                &mut monitor.low_battery_hysteresis,
                0.0..=100.0,
                "%",
            );
            number(
                ui,
                "低电量重复间隔",
                &mut monitor.repeat_low_battery_minutes,
                0..=u64::MAX,
                " 分钟",
            );
            number(
                ui,
                "停电重复间隔",
                &mut monitor.repeat_outage_minutes,
                0..=u64::MAX,
                " 分钟",
            );
            text_field(ui, "静默时段 HH:MM-HH:MM", &mut monitor.quiet_hours, false);
            number(
                ui,
                "静默最低电量",
                &mut monitor.quiet_hours_min_soc,
                0.0..=100.0,
                "%",
            );
            number(
                ui,
                "日报小时（−1 禁用）",
                &mut monitor.digest_hour,
                -1..=23,
                "",
            );
        });

        section(ui, palette, "自动安全关机", |ui| {
            let monitor = &app.config.monitor;
            let confirmation_seconds = monitor
                .poll_seconds
                .saturating_mul(monitor.confirm_samples as u64);
            let safety = &mut app.config.safety;
            ui.checkbox(&mut safety.auto_shutdown, "启用自动关机");
            number(
                ui,
                "关机电量阈值",
                &mut safety.shutdown_at_soc,
                0.0..=100.0,
                "%",
            );
            number(
                ui,
                "关机宽限",
                &mut safety.grace_seconds,
                0..=u64::MAX,
                " 秒",
            );
            if safety.grace_seconds <= confirmation_seconds {
                ui.label(
                    RichText::new(format!(
                        "宽限时间未超过采样确认窗口（{confirmation_seconds} 秒）"
                    ))
                    .color(palette.amber),
                );
            }
            ui.checkbox(&mut safety.only_on_outage, "仅在确认停电后关机");
            ui.checkbox(&mut safety.dry_run, "模拟执行");
            ui.checkbox(&mut safety.cancel_on_power_restored, "市电恢复时取消关机");
            text_field(ui, "关机命令", &mut safety.command, false);
            text_field(ui, "取消关机命令", &mut safety.cancel_command, false);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        app.connected && !app.drill_pending,
                        egui::Button::new("触发演练 (Drill)"),
                    )
                    .clicked()
                {
                    app.drill_pending = app.rpc(Purpose::Drill, IpcRequest::TriggerDrill);
                }
                if ui
                    .add_enabled(app.can_cancel(now), egui::Button::new("紧急取消关机"))
                    .clicked()
                {
                    app.cancel_shutdown(now);
                }
            });
        });

        section(ui, palette, "UDP 心跳否决", |ui| {
            let heartbeat = &mut app.config.heartbeat;
            ui.checkbox(&mut heartbeat.enabled, "启用 UDP 心跳");
            number(ui, "端口", &mut heartbeat.port, 1..=u16::MAX, "");
            number(
                ui,
                "超时",
                &mut heartbeat.timeout_seconds,
                1..=u64::MAX,
                " 秒",
            );
            text_field(ui, "令牌", &mut heartbeat.token, true);
            string_list(ui, "允许的发送方", &mut heartbeat.allowed_senders, false);
        });

        section(ui, palette, "Web 局域网仪表板", |ui| {
            let web = &mut app.config.web;
            ui.checkbox(&mut web.enabled, "启用 Web 仪表板");
            text_field(ui, "绑定地址", &mut web.bind, false);
            number(ui, "端口", &mut web.port, 1..=u16::MAX, "");
            text_field(ui, "访问令牌", &mut web.token, true);
            if web.enabled {
                if let Ok(bind) = web.bind.trim().parse::<std::net::IpAddr>() {
                    let bind = if bind.is_unspecified() {
                        if bind.is_ipv4() {
                            std::net::Ipv4Addr::LOCALHOST.into()
                        } else {
                            std::net::Ipv6Addr::LOCALHOST.into()
                        }
                    } else {
                        bind
                    };
                    let address = std::net::SocketAddr::new(bind, web.port);
                    ui.hyperlink(format!("http://{address}/"));
                } else if web.bind.trim().eq_ignore_ascii_case("localhost") {
                    ui.hyperlink(format!("http://localhost:{}/", web.port));
                }
            }
        });
        app.save_button(ui);
    });
}
