use eframe::egui::{
    self, frame::Prepared, Align, Color32, CornerRadius, Layout, Margin, Stroke, Ui,
};
use river3_ipc::IpcRequest;

use super::{card_gap, number, page_header, prepare_section, string_list, text_field};
use crate::{
    icons::{self, icon_16, labeled_button, Icon},
    ipc_client::Purpose,
    theme::{body_text, mono_text, ThemePalette, BENTO_GAP},
    Desktop,
};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette, now: f64) {
    page_header(
        ui,
        palette,
        "电源保护",
        Some("低电量阈值、自动安全关机与辅助心跳否决"),
        |ui| {
            app.save_button(ui);
        },
    );

    ui.add_enabled_ui(app.config_ready, |ui| {
        card_pair(
            ui,
            app,
            |ui, app| low_battery_card(ui, app, palette),
            |ui, app| auto_shutdown_card(ui, app, palette, now),
        );
        card_gap(ui);
        card_pair(
            ui,
            app,
            |ui, app| heartbeat_card(ui, app, palette),
            |ui, app| web_card(ui, app, palette),
        );
    });
}

// Measure the actual contents once (including wrapped thresholds and warnings),
// then paint both frames at the taller height. No repeated widget interactions.
fn card_pair(
    ui: &mut Ui,
    app: &mut Desktop,
    left: impl FnOnce(&mut Ui, &mut Desktop) -> Prepared,
    right: impl FnOnce(&mut Ui, &mut Desktop) -> Prepared,
) {
    if ui.available_width() < 860.0 {
        left(ui, app).end(ui);
        card_gap(ui);
        right(ui, app).end(ui);
        return;
    }
    ui.scope(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = BENTO_GAP;
        ui.columns_const(|[a, b]| {
            a.spacing_mut().item_spacing.x = spacing;
            b.spacing_mut().item_spacing.x = spacing;
            let mut first = left(a, app);
            let mut second = right(b, app);
            // set_min_height starts at the current cursor, after all controls.
            // Extend the measured rectangles to one absolute bottom edge.
            let bottom = first
                .content_ui
                .min_rect()
                .bottom()
                .max(second.content_ui.min_rect().bottom());
            for card in [&mut first, &mut second] {
                let mut bounds = card.content_ui.min_rect();
                bounds.max.y = bottom;
                card.content_ui.expand_to_include_rect(bounds);
            }
            first.end(a);
            second.end(b);
        });
    });
}

fn threshold_chip(ui: &mut Ui, index: usize, tier: &mut f64, palette: &ThemePalette) -> bool {
    // The entire chip must fit before egui chooses a row. Keep the field and
    // its remove button together, including the frame's stroke and padding.
    let frame = egui::Frame::new()
        .fill(palette.bg_elevated)
        .stroke(Stroke::new(1.0_f32, palette.border_hairline))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(5, 2));
    let field_width = if tier.fract() == 0.0 { 48.0 } else { 62.0 };
    let gap = 4.0;
    let close_size = 18.0;
    let size = egui::vec2(field_width + gap + close_size, ui.spacing().interact_size.y)
        + frame.total_margin().sum();
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.push_id(index, |ui| {
            frame
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.allocate_ui(
                        egui::vec2(field_width, ui.spacing().interact_size.y),
                        |ui| {
                            ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);
                            ui.spacing_mut().button_padding.x = 4.0;
                            ui.spacing_mut().interact_size.x = field_width;
                            ui.add(egui::DragValue::new(tier).range(0.0..=100.0).suffix("%"));
                        },
                    );
                    icons::icon_button(
                        ui,
                        Icon::Close,
                        11.0,
                        close_size,
                        palette.text_secondary,
                        false,
                        Color32::TRANSPARENT,
                        palette.pill_bg(palette.accent_danger),
                        palette.accent_danger,
                        None,
                        "移除该阈值",
                    )
                    .clicked()
                })
                .inner
        })
        .inner
    })
    .inner
}

fn low_battery_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) -> Prepared {
    prepare_section(ui, palette, "低电量告警", Some(Icon::Bell), |ui| {
        let monitor = &mut app.config.monitor;
        ui.horizontal(|ui| {
            ui.label(body_text("电量阈值", 13.0, palette.text_secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if labeled_button(
                    ui,
                    Icon::RotateCcw,
                    "重置",
                    palette.text_secondary,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    monitor.low_battery_thresholds = vec![50.0, 30.0, 20.0, 10.0];
                }
                if labeled_button(
                    ui,
                    Icon::Plus,
                    "添加",
                    palette.text_primary,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    monitor.low_battery_thresholds.push(10.0);
                }
            });
        });
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (index, tier) in monitor.low_battery_thresholds.iter_mut().enumerate() {
                if threshold_chip(ui, index, tier, palette) {
                    remove = Some(index);
                }
            }
        });
        if let Some(index) = remove {
            monitor.low_battery_thresholds.remove(index);
        }
        ui.checkbox(&mut monitor.auto_safe_threshold, "自动安全阈值");
        ui.checkbox(&mut monitor.low_battery_only_on_outage, "仅停电时告警");
        number(
            ui,
            palette,
            "电量回差",
            &mut monitor.low_battery_hysteresis,
            0.0..=100.0,
            "%",
        );
        number(
            ui,
            palette,
            "低电量重复间隔",
            &mut monitor.repeat_low_battery_minutes,
            0..=u64::MAX,
            " 分钟",
        );
        number(
            ui,
            palette,
            "停电重复间隔",
            &mut monitor.repeat_outage_minutes,
            0..=u64::MAX,
            " 分钟",
        );
        text_field(
            ui,
            palette,
            "静默时段 HH:MM-HH:MM",
            &mut monitor.quiet_hours,
            false,
        );
        number(
            ui,
            palette,
            "静默最低电量",
            &mut monitor.quiet_hours_min_soc,
            0.0..=100.0,
            "%",
        );
        number(
            ui,
            palette,
            "日报小时 (-1 禁用)",
            &mut monitor.digest_hour,
            -1..=23,
            "",
        );
    })
}

fn auto_shutdown_card(
    ui: &mut Ui,
    app: &mut Desktop,
    palette: &ThemePalette,
    now: f64,
) -> Prepared {
    prepare_section(ui, palette, "自动安全关机", Some(Icon::Zap), |ui| {
        let confirmation_seconds = app
            .config
            .monitor
            .poll_seconds
            .saturating_mul(app.config.monitor.confirm_samples as u64);
        let safety = &mut app.config.safety;
        ui.checkbox(&mut safety.auto_shutdown, "启用自动关机");
        number(
            ui,
            palette,
            "关机电量阈值",
            &mut safety.shutdown_at_soc,
            0.0..=100.0,
            "%",
        );
        number(
            ui,
            palette,
            "关机宽限",
            &mut safety.grace_seconds,
            0..=u64::MAX,
            " 秒",
        );
        if safety.grace_seconds <= confirmation_seconds {
            egui::Frame::new()
                .fill(palette.pill_bg(palette.accent_warn))
                .stroke(Stroke::new(
                    1.0_f32,
                    palette.pill_border(palette.accent_warn),
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(icon_16(Icon::AlertTriangle, palette.accent_warn));
                        ui.label(body_text(
                            format!("宽限时间未超过采样确认窗口 ({confirmation_seconds} 秒)"),
                            12.5,
                            palette.pill_fg(palette.accent_warn),
                        ));
                    });
                });
        }
        ui.checkbox(&mut safety.only_on_outage, "仅在确认停电后关机");
        ui.checkbox(&mut safety.dry_run, "模拟执行");
        ui.checkbox(&mut safety.cancel_on_power_restored, "市电恢复时取消关机");
        text_field(ui, palette, "关机命令", &mut safety.command, false);
        text_field(
            ui,
            palette,
            "取消关机命令",
            &mut safety.cancel_command,
            false,
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let can_drill = app.connected && !app.drill_pending;
            ui.add_enabled_ui(can_drill, |ui| {
                let (tint, fill, border) = if can_drill {
                    (
                        palette.pill_fg(palette.accent_warn),
                        palette.pill_bg(palette.accent_warn),
                        palette.pill_border(palette.accent_warn),
                    )
                } else {
                    (
                        palette.text_muted,
                        palette.bg_elevated,
                        palette.border_hairline,
                    )
                };
                if labeled_button(
                    ui,
                    Icon::AlertTriangle,
                    "触发演练 (Drill)",
                    tint,
                    fill,
                    border,
                )
                .clicked()
                {
                    app.drill_pending = app.rpc(Purpose::Drill, IpcRequest::TriggerDrill);
                }
            });

            let can_cancel = app.can_cancel(now);
            ui.add_enabled_ui(can_cancel, |ui| {
                let (tint, fill, border) = if can_cancel {
                    (
                        palette.alert_btn_fg(),
                        palette.alert_btn_bg(),
                        palette.accent_danger,
                    )
                } else {
                    (
                        palette.text_muted,
                        palette.bg_elevated,
                        palette.border_hairline,
                    )
                };
                if labeled_button(ui, Icon::Close, "紧急取消关机", tint, fill, border).clicked()
                {
                    app.cancel_shutdown(now);
                }
            });
        });
    })
}

fn heartbeat_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) -> Prepared {
    prepare_section(
        ui,
        palette,
        "UDP 心跳否决",
        Some(Icon::ShieldCheck),
        |ui| {
            let heartbeat = &mut app.config.heartbeat;
            ui.checkbox(&mut heartbeat.enabled, "启用 UDP 心跳");
            number(ui, palette, "端口", &mut heartbeat.port, 1..=u16::MAX, "");
            number(
                ui,
                palette,
                "超时",
                &mut heartbeat.timeout_seconds,
                1..=u64::MAX,
                " 秒",
            );
            text_field(ui, palette, "令牌", &mut heartbeat.token, true);
            string_list(
                ui,
                palette,
                "允许的发送方",
                &mut heartbeat.allowed_senders,
                false,
            );
        },
    )
}

fn web_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) -> Prepared {
    prepare_section(
        ui,
        palette,
        "Web 局域网仪表板",
        Some(Icon::Activity),
        |ui| {
            let web = &mut app.config.web;
            ui.checkbox(&mut web.enabled, "启用 Web 仪表板");
            text_field(ui, palette, "绑定地址", &mut web.bind, false);
            number(ui, palette, "端口", &mut web.port, 1..=u16::MAX, "");
            text_field(ui, palette, "访问令牌", &mut web.token, true);
            if web.enabled {
                let url = if let Ok(bind) = web.bind.trim().parse::<std::net::IpAddr>() {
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
                    Some(format!("http://{address}/"))
                } else if web.bind.trim().eq_ignore_ascii_case("localhost") {
                    Some(format!("http://localhost:{}/", web.port))
                } else {
                    None
                };
                if let Some(url) = url {
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(palette.bg_elevated)
                        .stroke(Stroke::new(1.0_f32, palette.border_hairline))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(body_text("访问地址", 12.5, palette.text_secondary));
                                ui.hyperlink_to(mono_text(&url, 12.5, palette.accent_output), &url);
                            });
                        });
                }
            }
        },
    )
}
