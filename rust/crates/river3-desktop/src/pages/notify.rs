use eframe::egui::{self, Align, Layout, RichText, Ui};
use river3_ipc::IpcRequest;
use river3_storage::PushConfig;

use super::{choice, heading, number, section, string_list, text_field};
use crate::{
    ipc_client::Purpose,
    theme::Palette,
    widgets::{self, card, mono},
    Desktop,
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

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    heading(ui, "通知告警");
    ui.add_enabled_ui(app.config_ready, |ui| {
        section(ui, palette, "Windows 原生通知", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut app.config.push.windows_toast.enabled,
                    "启用 Windows Toast",
                );
                if ui
                    .add_enabled(
                        app.connected && !app.notify_pending,
                        egui::Button::new("测试本机 Toast"),
                    )
                    .on_hover_text("使用后台守护已加载的配置")
                    .clicked()
                {
                    test(app, Some("windows_toast"));
                }
            });
        });
        card(palette).show(ui, |ui| {
            ui.label(RichText::new("通知渠道").size(16.0).strong());
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(156.0, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        for (idx, (name, title)) in CHANNELS.iter().enumerate() {
                            let enabled = app
                                .config
                                .push
                                .channels
                                .iter()
                                .any(|ch| ch.eq_ignore_ascii_case(name));
                            let text = format!("{}  {title}", if enabled { "●" } else { "○" });
                            if ui
                                .add_sized(
                                    [144.0, 26.0],
                                    egui::Button::new(text).selected(app.channel == idx),
                                )
                                .clicked()
                            {
                                app.channel = idx;
                            }
                        }
                    },
                );
                ui.separator();
                ui.vertical(|ui| {
                    let (name, title) = CHANNELS[app.channel];
                    ui.label(RichText::new(title).size(17.0).strong());
                    let push = &mut app.config.push;
                    let mut enabled = push.channels.iter().any(|ch| ch.eq_ignore_ascii_case(name));
                    if ui.checkbox(&mut enabled, "启用此渠道").changed() {
                        if enabled {
                            push.channels.push(name.into());
                        } else {
                            push.channels.retain(|ch| !ch.eq_ignore_ascii_case(name));
                        }
                    }
                    channel_fields(ui, push, name);
                    ui.horizontal_wrapped(|ui| {
                        let can_test = app.connected && !app.notify_pending;
                        if ui
                            .add_enabled(can_test, egui::Button::new("测试当前渠道"))
                            .on_hover_text("使用后台守护已加载的配置")
                            .clicked()
                        {
                            test(app, Some(name));
                        }
                        if ui
                            .add_enabled(can_test, egui::Button::new("测试全部已启用渠道"))
                            .on_hover_text("使用后台守护已加载的配置")
                            .clicked()
                        {
                            test(app, None);
                        }
                    });
                });
            });
        });

        section(ui, palette, "事件通知", |ui| {
            let monitor = &mut app.config.monitor;
            ui.checkbox(&mut monitor.notify_recovery, "市电恢复");
            ui.checkbox(&mut monitor.notify_on_start, "守护启动");
            number(
                ui,
                "设备离线告警阈值（0 禁用）",
                &mut monitor.notify_device_offline_after,
                0..=u32::MAX,
                " 次",
            );
            app.save_button(ui);
        });
    });

    section(ui, palette, "通知投递审计", |ui| {
        if ui.button("刷新日志").clicked() {
            app.refresh_audit();
        }
        if app.audit.is_empty() {
            ui.label(RichText::new("暂无投递记录").color(palette.text_muted));
        }
        for entry in &app.audit {
            ui.push_id(entry.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    widgets::badge(
                        ui,
                        palette,
                        if entry.success { "成功" } else { "失败" },
                        if entry.success {
                            palette.green
                        } else {
                            palette.red
                        },
                    );
                    ui.label(mono(&entry.time_local, 11.0, palette.text_muted));
                    ui.label(RichText::new(&entry.title).strong())
                        .on_hover_text(&entry.event_type);
                });
                ui.collapsing("投递详情", |ui| {
                    ui.label(&entry.body);
                    for result in &entry.results {
                        ui.label(format!(
                            "{} · {} · {}",
                            result.channel, result.status, result.detail
                        ));
                    }
                });
            });
            ui.separator();
        }
    });
}

fn test(app: &mut Desktop, channel: Option<&str>) {
    app.notify_pending = app.rpc(
        Purpose::Notify,
        IpcRequest::TestNotify {
            channel: channel.map(str::to_string),
        },
    );
}

fn channel_fields(ui: &mut Ui, push: &mut PushConfig, name: &str) {
    match name {
        "wecom" => text_field(ui, "Webhook 地址", &mut push.wecom.webhook, true),
        "dingtalk" => {
            text_field(ui, "Webhook 地址", &mut push.dingtalk.webhook, true);
            text_field(ui, "安全关键词", &mut push.dingtalk.keyword, false);
        }
        "feishu" => text_field(ui, "Webhook 地址", &mut push.feishu.webhook, true),
        "serverchan" => text_field(ui, "SendKey", &mut push.serverchan.sendkey, true),
        "pushplus" => text_field(ui, "Token", &mut push.pushplus.token, true),
        "bark" => {
            text_field(ui, "服务器", &mut push.bark.server, false);
            text_field(ui, "设备密钥", &mut push.bark.key, true);
            text_field(ui, "提示音", &mut push.bark.sound, false);
            text_field(ui, "通知级别", &mut push.bark.level, false);
        }
        "ntfy" => {
            text_field(ui, "服务器", &mut push.ntfy.server, false);
            text_field(ui, "主题", &mut push.ntfy.topic, false);
            text_field(ui, "访问令牌", &mut push.ntfy.token, true);
            number(ui, "优先级", &mut push.ntfy.priority, 1..=5, "");
        }
        "telegram" => {
            text_field(ui, "Bot Token", &mut push.telegram.bot_token, true);
            text_field(ui, "Chat ID", &mut push.telegram.chat_id, false);
        }
        "webhook" => {
            text_field(ui, "URL", &mut push.webhook.url, true);
            choice(ui, "HTTP 方法", &mut push.webhook.method, &["POST", "PUT"]);
        }
        "smtp" => {
            let smtp = &mut push.smtp;
            text_field(ui, "服务器", &mut smtp.host, false);
            number(ui, "端口", &mut smtp.port, 1..=u16::MAX, "");
            choice(
                ui,
                "连接加密",
                &mut smtp.security,
                &["ssl", "starttls", "none"],
            );
            text_field(ui, "用户名", &mut smtp.username, false);
            text_field(ui, "密码", &mut smtp.password, true);
            text_field(ui, "发件人", &mut smtp.from, false);
            text_field(ui, "收件人", &mut smtp.to, false);
            text_field(ui, "主题前缀", &mut smtp.subject_prefix, false);
        }
        "apprise" => string_list(ui, "服务 URL", &mut push.apprise.urls, true),
        _ => {}
    }
}
