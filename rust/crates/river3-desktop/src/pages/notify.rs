use eframe::egui::{
    pos2, vec2, Align, Color32, CornerRadius, Layout, Sense, Stroke, StrokeKind, Ui,
};
use river3_ipc::IpcRequest;
use river3_storage::PushConfig;

use super::{card_gap, choice, number, page_header, section, string_list, text_field};
use crate::{
    icons::{labeled_button, Icon},
    ipc_client::Purpose,
    theme::{body_font, body_text, heading_font, heading_text, mono_text, ThemePalette, BENTO_GAP},
    widgets, Desktop,
};

const CHANNELS: [(&str, &str); 12] = [
    ("wecom", "企业微信"),
    ("dingtalk", "钉钉"),
    ("feishu", "飞书"),
    ("serverchan", "Server 酱"),
    ("pushplus", "PushPlus"),
    ("bark", "Bark"),
    ("ntfy", "ntfy"),
    ("telegram", "Telegram"),
    ("webhook", "Webhook"),
    ("smtp", "SMTP 邮件"),
    ("apprise", "Apprise"),
    ("console", "控制台"),
];

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    page_header(
        ui,
        palette,
        "通知告警",
        Some("本机 Toast、多通道推送配置与投递审计"),
        |ui| {
            app.save_button(ui);
        },
    );

    ui.add_enabled_ui(app.config_ready, |ui| {
        if ui.available_width() >= 760.0 {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = BENTO_GAP;
                ui.columns(2, |cols| {
                    cols[0].spacing_mut().item_spacing.x = 8.0;
                    cols[1].spacing_mut().item_spacing.x = 8.0;
                    toast_card(&mut cols[0], app, palette);
                    policy_card(&mut cols[1], app, palette);
                });
            });
        } else {
            toast_card(ui, app, palette);
            card_gap(ui);
            policy_card(ui, app, palette);
        }

        card_gap(ui);

        section(ui, palette, "推送渠道配置", None, |ui| {
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(vec2(172.0, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (idx, (name, title)) in CHANNELS.iter().enumerate() {
                        let enabled = app
                            .config
                            .push
                            .channels
                            .iter()
                            .any(|ch| ch.eq_ignore_ascii_case(name));
                        let selected = app.channel == idx;
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(172.0, 30.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            let fill = if selected {
                                palette.bg_elevated
                            } else if response.hovered() {
                                palette.bg_hover
                            } else {
                                Color32::TRANSPARENT
                            };
                            if fill != Color32::TRANSPARENT {
                                ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
                            }
                            if selected {
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(7),
                                    Stroke::new(1.0_f32, palette.border_hairline),
                                    StrokeKind::Inside,
                                );
                            }
                            let dot_center = pos2(rect.left() + 14.0, rect.center().y);
                            if enabled {
                                ui.painter()
                                    .circle_filled(dot_center, 3.5, palette.accent_ok);
                            } else {
                                ui.painter().circle_stroke(
                                    dot_center,
                                    3.5,
                                    Stroke::new(1.2_f32, palette.border_hairline),
                                );
                            }
                            let fg = if selected {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            };
                            let font = if selected {
                                heading_font(13.0)
                            } else {
                                body_font(13.0)
                            };
                            let galley =
                                ui.painter().layout_no_wrap((*title).to_string(), font, fg);
                            ui.painter().galley(
                                pos2(rect.left() + 26.0, rect.center().y - galley.size().y * 0.5),
                                galley,
                                fg,
                            );
                        }
                        if response.clicked() {
                            app.channel = idx;
                        }
                    }
                });

                let (sep_rect, _) = ui.allocate_exact_size(vec2(9.0, 393.0), Sense::hover());
                ui.painter().vline(
                    sep_rect.center().x,
                    sep_rect.y_range(),
                    Stroke::new(1.0_f32, palette.border_hairline),
                );

                ui.vertical(|ui| {
                    let (name, title) = CHANNELS[app.channel];
                    let push = &mut app.config.push;
                    let mut enabled = push.channels.iter().any(|ch| ch.eq_ignore_ascii_case(name));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(heading_text(title, 16.0, palette.text_primary));
                        widgets::semantic_pill(
                            ui,
                            palette,
                            if enabled { "已启用" } else { "未启用" },
                            if enabled {
                                palette.accent_ok
                            } else {
                                palette.text_muted
                            },
                            false,
                        );
                    });
                    if ui.checkbox(&mut enabled, "启用此渠道").changed() {
                        if enabled {
                            if !push.channels.iter().any(|ch| ch.eq_ignore_ascii_case(name)) {
                                push.channels.push(name.into());
                            }
                        } else {
                            push.channels.retain(|ch| !ch.eq_ignore_ascii_case(name));
                        }
                    }
                    ui.add_space(4.0);
                    channel_fields(ui, palette, push, name);
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let can_test = app.connected && !app.notify_pending;
                        ui.add_enabled_ui(can_test, |ui| {
                            let (tint, fill, border) = if can_test {
                                (
                                    palette.text_primary,
                                    palette.bg_elevated,
                                    palette.border_hairline,
                                )
                            } else {
                                (
                                    palette.text_muted,
                                    palette.bg_elevated,
                                    palette.border_hairline,
                                )
                            };
                            if labeled_button(ui, Icon::Bell, "测试当前渠道", tint, fill, border)
                                .on_hover_text("使用后台守护已加载的配置")
                                .clicked()
                            {
                                test(app, Some(name));
                            }
                            if labeled_button(
                                ui,
                                Icon::Activity,
                                "测试全部已启用渠道",
                                tint,
                                fill,
                                border,
                            )
                            .on_hover_text("使用后台守护已加载的配置")
                            .clicked()
                            {
                                test(app, None);
                            }
                        });
                    });
                });
            });
        });
    });

    card_gap(ui);

    widgets::card(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(heading_text("通知投递审计", 15.0, palette.text_primary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if labeled_button(
                    ui,
                    Icon::Refresh,
                    "刷新日志",
                    palette.text_primary,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    app.refresh_audit();
                }
            });
        });
        ui.add_space(8.0);
        if app.audit.is_empty() {
            ui.label(body_text("暂无投递记录", 13.0, palette.text_muted));
        }
        for (idx, entry) in app.audit.iter().enumerate() {
            if idx > 0 {
                let (line_rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                ui.painter().hline(
                    line_rect.x_range(),
                    line_rect.center().y,
                    Stroke::new(1.0_f32, palette.border_hairline),
                );
            }
            ui.push_id(entry.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    widgets::semantic_pill(
                        ui,
                        palette,
                        if entry.success { "成功" } else { "失败" },
                        if entry.success {
                            palette.accent_ok
                        } else {
                            palette.accent_danger
                        },
                        true,
                    );
                    ui.label(mono_text(&entry.time_local, 12.0, palette.text_secondary));
                    ui.label(heading_text(&entry.title, 13.5, palette.text_primary))
                        .on_hover_text(&entry.event_type);
                });
                ui.collapsing("投递详情", |ui| {
                    ui.label(body_text(&entry.body, 12.5, palette.text_secondary));
                    for result in &entry.results {
                        ui.label(mono_text(
                            format!("{} · {} · {}", result.channel, result.status, result.detail),
                            12.0,
                            palette.text_secondary,
                        ));
                    }
                });
            });
        }
    });
}

fn toast_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(ui, palette, "Windows 原生通知", Some(Icon::Bell), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut app.config.push.windows_toast.enabled,
                "启用 Windows Toast",
            );
            let can_test = app.connected && !app.notify_pending;
            ui.add_enabled_ui(can_test, |ui| {
                let tint = if can_test {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                if labeled_button(
                    ui,
                    Icon::Bell,
                    "测试本机 Toast",
                    tint,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .on_hover_text("使用后台守护已加载的配置")
                .clicked()
                {
                    test(app, Some("windows_toast"));
                }
            });
        });
    });
}

fn policy_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "事件通知策略",
        Some(Icon::Sliders),
        |ui| {
            let monitor = &mut app.config.monitor;
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut monitor.notify_recovery, "市电恢复");
                ui.add_space(8.0);
                ui.checkbox(&mut monitor.notify_on_start, "守护启动");
            });
            number(
                ui,
                palette,
                "设备离线阈值 (0 禁用)",
                &mut monitor.notify_device_offline_after,
                0..=u32::MAX,
                " 次",
            );
        },
    );
}

fn test(app: &mut Desktop, channel: Option<&str>) {
    app.notify_pending = app.rpc(
        Purpose::Notify,
        IpcRequest::TestNotify {
            channel: channel.map(str::to_string),
        },
    );
}

fn channel_fields(ui: &mut Ui, palette: &ThemePalette, push: &mut PushConfig, name: &str) {
    match name {
        "wecom" => text_field(ui, palette, "Webhook 地址", &mut push.wecom.webhook, true),
        "dingtalk" => {
            text_field(
                ui,
                palette,
                "Webhook 地址",
                &mut push.dingtalk.webhook,
                true,
            );
            text_field(ui, palette, "安全关键词", &mut push.dingtalk.keyword, false);
        }
        "feishu" => text_field(ui, palette, "Webhook 地址", &mut push.feishu.webhook, true),
        "serverchan" => text_field(ui, palette, "SendKey", &mut push.serverchan.sendkey, true),
        "pushplus" => text_field(ui, palette, "Token", &mut push.pushplus.token, true),
        "bark" => {
            text_field(ui, palette, "服务器", &mut push.bark.server, false);
            text_field(ui, palette, "设备密钥", &mut push.bark.key, true);
            text_field(ui, palette, "提示音", &mut push.bark.sound, false);
            text_field(ui, palette, "通知级别", &mut push.bark.level, false);
        }
        "ntfy" => {
            text_field(ui, palette, "服务器", &mut push.ntfy.server, false);
            text_field(ui, palette, "主题", &mut push.ntfy.topic, false);
            text_field(ui, palette, "访问令牌", &mut push.ntfy.token, true);
            number(ui, palette, "优先级", &mut push.ntfy.priority, 1..=5, "");
        }
        "telegram" => {
            text_field(ui, palette, "Bot Token", &mut push.telegram.bot_token, true);
            text_field(ui, palette, "Chat ID", &mut push.telegram.chat_id, false);
        }
        "webhook" => {
            text_field(ui, palette, "URL", &mut push.webhook.url, true);
            choice(
                ui,
                palette,
                "HTTP 方法",
                &mut push.webhook.method,
                &["POST", "PUT"],
            );
        }
        "smtp" => {
            let smtp = &mut push.smtp;
            text_field(ui, palette, "服务器", &mut smtp.host, false);
            number(ui, palette, "端口", &mut smtp.port, 1..=u16::MAX, "");
            choice(
                ui,
                palette,
                "连接加密",
                &mut smtp.security,
                &["ssl", "starttls", "none"],
            );
            text_field(ui, palette, "用户名", &mut smtp.username, false);
            text_field(ui, palette, "密码", &mut smtp.password, true);
            text_field(ui, palette, "发件人", &mut smtp.from, false);
            text_field(ui, palette, "收件人", &mut smtp.to, false);
            text_field(ui, palette, "主题前缀", &mut smtp.subject_prefix, false);
        }
        "apprise" => string_list(ui, palette, "服务 URL", &mut push.apprise.urls, true),
        _ => {}
    }
}
