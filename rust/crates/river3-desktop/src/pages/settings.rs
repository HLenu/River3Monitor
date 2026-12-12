use std::cmp::Ordering;

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Layout, Margin, Rect, Sense, Stroke,
    StrokeKind, Ui,
};
use river3_ipc::{BleDeviceInfo, IpcRequest};

use super::{card_gap, choice, form_row_label, number, page_header, section, text_field};
use crate::{
    icons::{self, labeled_button, Icon},
    ipc_client::Purpose,
    theme::{body_text, heading_text, mono_text, ThemePalette, BENTO_GAP},
    widgets, Desktop,
};

const SOURCES: [&str; 6] = ["auto", "ble", "app", "public", "local", "heartbeat"];
const TABS: [&str; 5] = [
    "数据源与账号",
    "蓝牙工具",
    "系统诊断",
    "外观与托盘",
    "运行日志",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BleSort {
    Name,
    Address,
    Rssi,
    EcoFlow,
}

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    page_header(ui, palette, "设置与工具", None, |ui| {
        ui.horizontal(|ui| {
            if let Some(idx) =
                widgets::segmented_control(ui, palette, "settings-tabs", &TABS, app.settings_tab)
            {
                app.settings_tab = idx;
            }
        });
    });

    match app.settings_tab {
        0 => source(ui, app, palette),
        1 => bluetooth(ui, app, palette),
        2 => diagnostics(ui, app, palette),
        3 => appearance(ui, app, palette),
        _ => logs(ui, app, palette),
    }
}

pub(super) fn first_run(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    let quick = palette.pill_fg(palette.accent_ok);
    widgets::card_with_margin(palette,Margin::same(24)).show(ui,|ui|{
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            widgets::semantic_pill(ui,palette,"个人免费版",palette.accent_output,false);
            ui.label(body_text("无需激活",13.0,palette.text_secondary));
        });
        ui.add_space(12.0);
        ui.label(heading_text("连接你的 RIVER 3",28.0,palette.text_primary));
        ui.label(body_text("尚未接入设备。先选择连接方式，再核对实时读数。新配置默认关闭自动关机。",15.0,palette.text_secondary));
        ui.add_space(20.0);
        ui.columns(2,|cols| {
            for (idx, icon, name, hint, action, tab) in [
                (0,Icon::Bluetooth,"蓝牙直连","适合在设备旁使用。打开电脑蓝牙，暂时断开其他客户端。","前往蓝牙扫描",1),
                (1,Icon::Sliders,"已有账号或其他数据源","使用 App 云端、OpenAPI、Windows 电池或局域网心跳。","选择数据源",0),
            ] {
                let col=&mut cols[idx];
                let accent=if idx==0 {palette.accent_ok}else{palette.accent_output};
                egui::Frame::new().fill(palette.bg_elevated).inner_margin(Margin::same(18)).corner_radius(10)
                    .show(col,|ui|{
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui|{
                            ui.add(icons::image(icon,20.0,palette.pill_fg(accent)));
                            ui.label(heading_text(name,16.0,palette.text_primary));
                        });
                        ui.add_space(4.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(),42.0),Layout::top_down(Align::Min),|ui|{
                            ui.label(body_text(hint,13.0,palette.text_secondary));
                        });
                        ui.add_space(6.0);
                        if labeled_button(ui,icon,action,palette.pill_fg(accent),palette.pill_bg(accent),palette.pill_border(accent)).clicked(){
                            app.settings_tab=tab;
                            app.navigate(crate::Page::Settings);
                        }
                    });
            }
        });
        ui.add_space(12.0);
        ui.label(body_text("首次获取蓝牙用户 ID 可能需要联网登录 EcoFlow 账号。请只在本机填写自己的设备和账号信息。",13.0,palette.text_secondary));
    });
    card_gap(ui);
    section(
        ui,
        palette,
        "首次连接要核对什么",
        Some(Icon::ShieldCheck),
        |ui| {
            for (n, title, detail) in [
                (
                    "01",
                    "核对设备",
                    "选中自己的设备，按需填写序列号。点击「保存并连接」后再检查读数。",
                ),
                (
                    "02",
                    "确认采样",
                    "在「系统诊断」确认收到 3 个新样本，核对市电状态。请勿拔电测试。",
                ),
                (
                    "03",
                    "按需设置自启",
                    "希望下次登录继续监控时，再启用登录自启。自动关机始终单独设置。",
                ),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(mono_text(n, 13.0, quick));
                    ui.add_sized(
                        [106.0, 24.0],
                        egui::Label::new(heading_text(title, 14.0, palette.text_primary))
                            .halign(Align::Min),
                    );
                    ui.label(body_text(detail, 13.0, palette.text_secondary));
                });
            }
            ui.add_space(8.0);
            if ui
                .link("以前用过或遇到问题？查看系统诊断与售后码")
                .clicked()
            {
                app.settings_tab = 2;
                app.navigate(crate::Page::Settings);
            }
        },
    );
}

fn source(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    if !app.connected && app.config_ready {
        section(ui, palette, "连接检查", Some(Icon::Activity), |ui| {
            let ready = crate::setup::can_connect(&app.config, app.cached_identity);
            let note = ready
                .err()
                .unwrap_or("信息已填写。保存并连接后，请等待 3 次连续新采样。");
            ui.label(body_text(
                note,
                13.0,
                if ready.is_ok() {
                    palette.text_secondary
                } else {
                    palette.accent_warn
                },
            ));
            if app
                .config
                .ecoflow
                .source
                .trim()
                .eq_ignore_ascii_case("local")
            {
                ui.label(body_text("local 读取 Windows 电池状态，可能对应笔记本内置电池。请核对设备，勿据此直接启用自动关机。", 13.0, palette.accent_warn));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("蓝牙工具").clicked() {
                    app.settings_tab = 1;
                }
                let enabled = ready.is_ok() && app.secret_warnings.is_empty() && !app.file_pending;
                if ui
                    .add_enabled(enabled, egui::Button::new("保存并连接"))
                    .clicked()
                {
                    app.submit_config(crate::ipc_client::SaveAction::Connect);
                    app.settings_tab = 2;
                }
                app.save_button(ui);
            });
        });
        card_gap(ui);
    }
    ui.add_enabled_ui(app.config_ready, |ui| {
        if ui.available_width() >= 860.0 {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = BENTO_GAP;
                ui.columns(2, |cols| {
                    cols[0].spacing_mut().item_spacing.x = 8.0;
                    cols[1].spacing_mut().item_spacing.x = 8.0;

                    source_device_card(&mut cols[0], app, palette);
                    card_gap(&mut cols[0]);
                    monitor_sampling_card(&mut cols[0], app, palette);

                    app_account_card(&mut cols[1], app, palette);
                    card_gap(&mut cols[1]);
                    openapi_card(&mut cols[1], app, palette);
                });
            });
        } else {
            source_device_card(ui, app, palette);
            card_gap(ui);
            monitor_sampling_card(ui, app, palette);
            card_gap(ui);
            app_account_card(ui, app, palette);
            card_gap(ui);
            openapi_card(ui, app, palette);
        }

        card_gap(ui);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                app.save_button(ui);
            });
        });
    });
}

fn source_caption(key: &str) -> &str {
    match key {
        "auto" => "自动选择 · auto",
        "ble" => "蓝牙直连 · ble",
        "app" => "App 云端 · app",
        "public" => "OpenAPI · public",
        "local" => "Windows 电池 · local",
        "heartbeat" => "局域网心跳 · heartbeat",
        _ => "请重新选择",
    }
}

fn source_device_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "数据源与设备",
        Some(Icon::Sliders),
        |ui| {
            let ecoflow = &mut app.config.ecoflow;
            ui.horizontal(|ui| {
                form_row_label(ui, palette, "数据源");
                egui::ComboBox::from_id_salt("river3-source")
                    .width(214.0)
                    .selected_text(body_text(
                        source_caption(&ecoflow.source),
                        13.0,
                        palette.text_primary,
                    ))
                    .show_ui(ui, |ui| {
                        for key in SOURCES {
                            ui.selectable_value(
                                &mut ecoflow.source,
                                key.to_owned(),
                                source_caption(key),
                            );
                        }
                    });
            });
            text_field(ui, palette, "设备序列号", &mut ecoflow.device_sn, false);
            text_field(
                ui,
                palette,
                "蓝牙 MAC 地址",
                &mut app.config.ble.address,
                false,
            );
            text_field(
                ui,
                palette,
                "蓝牙用户 ID（可选）",
                &mut app.config.ble.user_id,
                true,
            );
            ui.label(body_text("蓝牙直连时，留空用户 ID 会先检查本机缓存，首次可能要用 App 账号联网获取。自动选择可切换到云端。", 12.5, palette.text_secondary));
            ui.add_space(4.0);
            ui.add_enabled_ui(app.connected, |ui| {
                let tint = if app.connected {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                if labeled_button(
                    ui,
                    Icon::Refresh,
                    "立即切换数据源",
                    tint,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    let source = app.config.ecoflow.source.clone();
                    app.rpc(Purpose::SwitchSource, IpcRequest::SwitchSource { source });
                }
            });
        },
    );
}

fn monitor_sampling_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(ui, palette, "监控采样", Some(Icon::Activity), |ui| {
        let monitor = &mut app.config.monitor;
        number(
            ui,
            palette,
            "采样间隔",
            &mut monitor.poll_seconds,
            1..=u64::MAX,
            " 秒",
        );
        number(
            ui,
            palette,
            "确认采样数",
            &mut monitor.confirm_samples,
            1..=(u32::MAX as usize),
            " 次",
        );
        choice(
            ui,
            palette,
            "市电判定规则",
            &mut monitor.grid_rule,
            &["auto", "voltage", "power", "charge"],
        );
        number(
            ui,
            palette,
            "电池容量",
            &mut monitor.capacity_wh,
            0.001..=f64::MAX,
            " Wh",
        );
    });
}

fn app_account_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(ui, palette, "EcoFlow App 账号", Some(Icon::Lock), |ui| {
        let ecoflow = &mut app.config.ecoflow;
        text_field(ui, palette, "邮箱", &mut ecoflow.app_email, false);
        text_field(ui, palette, "密码", &mut ecoflow.app_password, true);
        text_field(ui, palette, "区号", &mut ecoflow.app_area_code, false);
        text_field(ui, palette, "App API 主机", &mut ecoflow.app_host, false);
    });
}

fn openapi_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(ui, palette, "EcoFlow OpenAPI", Some(Icon::Zap), |ui| {
        let ecoflow = &mut app.config.ecoflow;
        text_field(ui, palette, "Access Key", &mut ecoflow.access_key, true);
        text_field(ui, palette, "Secret Key", &mut ecoflow.secret_key, true);
        text_field(ui, palette, "API 主机", &mut ecoflow.host, false);
    });
}

fn bluetooth(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "蓝牙设备扫描",
        Some(Icon::Bluetooth),
        |ui| {
            let scan_label = if app.scan_pending {
                "正在扫描…"
            } else {
                "扫描周边蓝牙设备"
            };
            if !app.connected {
                ui.label(body_text(
                    "后台未连接。点击后将在本机扫描约 8 秒。请核对自己的设备后再绑定。",
                    13.0,
                    palette.text_secondary,
                ));
            }
            let can_scan = !app.scan_pending && !app.file_pending;
            ui.add_enabled_ui(can_scan, |ui| {
                let tint = if can_scan {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                if labeled_button(
                    ui,
                    Icon::Bluetooth,
                    scan_label,
                    tint,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    app.ble_devices.clear();
                    app.ble_selected = None;
                    app.scan_pending = if app.connected {
                        app.rpc(Purpose::Scan, IpcRequest::ScanBle { timeout_secs: 8 })
                    } else {
                        match app.client.scan_local() {
                            Ok(()) => true,
                            Err(error) => {
                                app.tell(Err(error));
                                false
                            }
                        }
                    };
                }
            });

            ui.add_space(6.0);
            let avail_w = ui.available_width().max(480.0);
            let col_w = [
                (avail_w * 0.36).max(140.0),
                (avail_w * 0.30).max(150.0),
                (avail_w * 0.16).max(80.0),
                (avail_w * 0.18).max(90.0),
            ];

            // Sortable header row
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (idx, (field, label)) in [
                    (BleSort::Name, "名称"),
                    (BleSort::Address, "MAC"),
                    (BleSort::Rssi, "RSSI"),
                    (BleSort::EcoFlow, "EcoFlow"),
                ]
                .into_iter()
                .enumerate()
                {
                    let active = app.ble_sort == field;
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(col_w[idx], 28.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        if response.hovered() {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(6), palette.bg_hover);
                        }
                        let fg = if active {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        let mut text_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(vec2(10.0, 0.0)))
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        text_ui.spacing_mut().item_spacing.x = 4.0;
                        text_ui.label(heading_text(label, 12.5, fg));
                        if active {
                            let arrow = if app.ble_desc {
                                Icon::ArrowDown
                            } else {
                                Icon::ArrowUp
                            };
                            text_ui.add(icons::image(arrow, 13.0, palette.accent_output));
                        }
                    }
                    if response.clicked() {
                        if app.ble_sort == field {
                            app.ble_desc = !app.ble_desc;
                        } else {
                            app.ble_sort = field;
                            app.ble_desc = matches!(field, BleSort::Rssi | BleSort::EcoFlow);
                        }
                    }
                }
            });

            let (hdr_sep, _) = ui.allocate_exact_size(vec2(avail_w, 4.0), Sense::hover());
            ui.painter().hline(
                hdr_sep.x_range(),
                hdr_sep.center().y,
                Stroke::new(1.0_f32, palette.border_hairline),
            );

            let mut devices: Vec<_> = app.ble_devices.iter().collect();
            devices.sort_by(|a, b| compare_ble(a, b, app.ble_sort, app.ble_desc));

            for device in devices {
                let selected = app.ble_selected.as_deref() == Some(device.address.as_str());
                let name = if device.name.is_empty() {
                    "未命名"
                } else {
                    device.name.as_str()
                };
                let (rect, response) = ui.allocate_exact_size(vec2(avail_w, 34.0), Sense::click());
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
                        let bar = Rect::from_min_max(
                            pos2(rect.left() + 3.0, rect.top() + 7.0),
                            pos2(rect.left() + 6.0, rect.bottom() - 7.0),
                        );
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(2), palette.accent_ok);
                    }

                    let mut x = rect.left();
                    let name_rect = Rect::from_min_size(
                        pos2(x + 12.0, rect.top()),
                        vec2(col_w[0] - 14.0, rect.height()),
                    );
                    let mut c0 = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(name_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    c0.add(
                        egui::Label::new(body_text(
                            name,
                            13.0,
                            if selected {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            },
                        ))
                        .truncate()
                        .selectable(false),
                    );
                    x += col_w[0];

                    let mac_rect = Rect::from_min_size(
                        pos2(x + 10.0, rect.top()),
                        vec2(col_w[1] - 12.0, rect.height()),
                    );
                    let mut c1 = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(mac_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    c1.add(
                        egui::Label::new(mono_text(&device.address, 12.5, palette.text_secondary))
                            .selectable(false),
                    );
                    x += col_w[1];

                    let rssi_rect = Rect::from_min_size(
                        pos2(x + 10.0, rect.top()),
                        vec2(col_w[2] - 12.0, rect.height()),
                    );
                    let mut c2 = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rssi_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    let rssi_str = device
                        .rssi
                        .map_or_else(|| "—".into(), |n| format!("{n} dBm"));
                    c2.add(
                        egui::Label::new(mono_text(rssi_str, 12.5, palette.text_primary))
                            .selectable(false),
                    );
                    x += col_w[2];

                    let eco_rect = Rect::from_min_size(
                        pos2(x + 10.0, rect.top()),
                        vec2(col_w[3] - 12.0, rect.height()),
                    );
                    let mut c3 = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(eco_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    if device.is_ecoflow {
                        widgets::semantic_pill(
                            &mut c3,
                            palette,
                            "EcoFlow",
                            palette.accent_ok,
                            false,
                        );
                    } else {
                        c3.add(
                            egui::Label::new(body_text("—", 12.5, palette.text_muted))
                                .selectable(false),
                        );
                    }
                }
                if response.clicked() {
                    app.ble_selected = Some(device.address.clone());
                }
            }

            if app.ble_devices.is_empty() && !app.scan_pending {
                ui.add_space(4.0);
                ui.label(body_text("暂无扫描结果", 13.0, palette.text_muted));
            }

            ui.add_space(8.0);
            let selected = app
                .ble_devices
                .iter()
                .find(|device| app.ble_selected.as_ref() == Some(&device.address))
                .map(|device| (device.address.clone(), device.name.clone()));
            let can_bind =
                app.config_ready && !app.scan_pending && !app.file_pending && selected.is_some();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(can_bind, |ui| {
                    let tint = if can_bind {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    };
                    if labeled_button(
                        ui,
                        Icon::Bluetooth,
                        "绑定选中设备到配置",
                        tint,
                        palette.bg_elevated,
                        palette.border_hairline,
                    )
                    .clicked()
                    {
                        if let Some((address, name)) = &selected {
                            let first = !app.connected && crate::setup::unconfigured(&app.config);
                            app.config.ble.address.clone_from(address);
                            app.config.ble.name.clone_from(name);
                            app.config.ble.enabled = true;
                            if first {
                                app.config.ecoflow.source = "ble".into();
                                app.settings_tab = 0;
                            }
                            app.message = Some((
                                false,
                                "已写入草稿。请核对数据源、设备序列号和身份，再保存。".into(),
                            ));
                        }
                    }
                });
                app.save_button(ui);
            });
        },
    );
}

fn compare_ble(a: &BleDeviceInfo, b: &BleDeviceInfo, sort: BleSort, desc: bool) -> Ordering {
    let ordering = match sort {
        BleSort::Name => a.name.cmp(&b.name),
        BleSort::Address => a.address.cmp(&b.address),
        BleSort::Rssi => a.rssi.cmp(&b.rssi),
        BleSort::EcoFlow => a.is_ecoflow.cmp(&b.is_ecoflow),
    };
    (if desc { ordering.reverse() } else { ordering }).then_with(|| a.address.cmp(&b.address))
}

fn diagnostics(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "监控验收与自助排查",
        Some(Icon::Activity),
        |ui| {
            let check = app.setup_check();
            let code = app.support_code(check);
            let view = app.live_view();
            let source = view.live.map_or("—", |s| s.source.label());
            let safety = match app.status.as_deref().filter(|_| app.connected) {
                None => "未知",
                Some(s) if s.shutdown.dry_run => "演练模式",
                Some(s) if s.shutdown.armed => "已启用",
                _ => "关闭",
            };
            ui.horizontal_wrapped(|ui| {
                let tint = if check.count == 3 {
                    palette.accent_ok
                } else {
                    palette.accent_warn
                };
                widgets::semantic_pill(ui, palette, view.label, tint, true);
                ui.label(body_text(
                    format!(
                        "数据源 {source}    连续采样 {}/3    {}    自动关机 {safety}",
                        check.count,
                        view.age_text()
                    ),
                    13.0,
                    palette.text_primary,
                ));
            });
            ui.label(body_text(check.hint, 13.0, palette.text_secondary));
            ui.label(body_text(
                format!("{}  ·  {}", app.startup.label(), app.startup.detail()),
                13.0,
                if app.startup.healthy() {
                    palette.text_secondary
                } else {
                    palette.accent_warn
                },
            ));
            if app.startup.state() == Some(river3_daemon::task_sched::logon::Logon::Missing) {
                ui.horizontal_wrapped(|ui| {
                    let allowed = check.count == 3
                        && !app.file_pending
                        && !app.registering
                        && app.config_ready
                        && !app.config.safety.auto_shutdown
                        && app
                            .status
                            .as_ref()
                            .is_some_and(|s| !s.shutdown.armed && !s.shutdown.dry_run);
                    if ui
                        .add_enabled(allowed, egui::Button::new("启用登录自启"))
                        .clicked()
                    {
                        match app.client.register_logon() {
                            Ok(()) => app.registering = true,
                            Err(error) => app.tell(Err(error)),
                        }
                    }
                    ui.label(body_text(
                        "可选。只在监控模式连续采样 3 次后注册当前用户的登录任务。",
                        12.5,
                        palette.text_secondary,
                    ));
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(mono_text(&code, 14.0, palette.text_primary));
                if ui
                    .add_enabled(!app.startup.busy(), egui::Button::new("重新检查自启"))
                    .on_hover_text("只读检查当前登录任务，不会启动、注册或修复任务。")
                    .clicked()
                {
                    app.startup.refresh();
                    ui.ctx().request_repaint();
                }
                if ui.button("复制售后码").clicked() {
                    ui.ctx().copy_text(code.clone());
                    app.message =
                        Some((false, "已复制售后码。提交前请确认仅包含上方短码。".into()));
                }
                if !app.connected && ui.link("检查数据源").clicked() {
                    app.settings_tab = 0;
                }
            });
            ui.label(body_text("只复制上面的状态码，不含姓名、序列号、账号、设备地址和日志。不要发送完整配置或历史记录。", 12.5, palette.text_muted));
        },
    );
    card_gap(ui);
    section(ui, palette, "系统体检", Some(Icon::ShieldCheck), |ui| {
        ui.horizontal_wrapped(|ui| {
            let can_doctor = app.connected && !app.doctor_pending;
            ui.add_enabled_ui(can_doctor, |ui| {
                let tint = if can_doctor {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                for (icon, label, fix) in [
                    (Icon::ShieldCheck, "开始体检", false),
                    (Icon::Sliders, "体检并自动修复", true),
                ] {
                    if labeled_button(
                        ui,
                        icon,
                        label,
                        tint,
                        palette.bg_elevated,
                        palette.border_hairline,
                    )
                    .clicked()
                    {
                        app.run_doctor(fix);
                    }
                }
            });
            let can_encrypt =
                !app.file_pending && app.config_ready && app.secret_warnings.is_empty();
            ui.add_enabled_ui(can_encrypt, |ui| {
                let tint = if can_encrypt {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                if labeled_button(
                    ui,
                    Icon::Lock,
                    "加密配置文件凭据",
                    tint,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    app.encrypt_config();
                }
            });
        });

        if app.doctor_pending {
            ui.add_space(4.0);
            ui.label(body_text("正在体检…", 13.0, palette.text_secondary));
        }

        if let Some(report) = &app.doctor {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                widgets::semantic_pill(
                    ui,
                    palette,
                    &format!("{} 通过", report.passed),
                    palette.accent_ok,
                    true,
                );
                widgets::semantic_pill(
                    ui,
                    palette,
                    &format!("{} 警告", report.warned),
                    palette.accent_warn,
                    true,
                );
                widgets::semantic_pill(
                    ui,
                    palette,
                    &format!("{} 失败", report.failed),
                    palette.accent_danger,
                    true,
                );
            });
            ui.add_space(6.0);

            for (idx, check) in report.checks.iter().enumerate() {
                if idx > 0 {
                    let (line_rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
                    ui.painter().hline(
                        line_rect.x_range(),
                        line_rect.center().y,
                        Stroke::new(1.0_f32, palette.border_hairline),
                    );
                }
                let status_upper = check.status.to_ascii_uppercase();
                let color = match status_upper.as_str() {
                    "OK" | "PASS" => palette.accent_ok,
                    "WARN" | "WARNING" => palette.accent_warn,
                    "FAIL" | "ERROR" => palette.accent_danger,
                    _ => palette.text_muted,
                };
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(84.0, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            widgets::semantic_pill(ui, palette, &status_upper, color, false);
                        },
                    );
                    ui.allocate_ui_with_layout(
                        vec2(180.0, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(heading_text(
                                    &check.name,
                                    13.0,
                                    palette.text_primary,
                                ))
                                .wrap(),
                            );
                        },
                    );
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(body_text(
                                &check.detail,
                                12.5,
                                palette.text_secondary,
                            ))
                            .wrap(),
                        );
                    });
                });
            }
        }
    });

    card_gap(ui);

    section(
        ui,
        palette,
        "后台守护进程",
        Some(Icon::Activity),
        |ui| {
            if let Some(status) = app.status.as_ref().filter(|_| app.connected) {
                ui.label(mono_text(
                    format!(
                        "v{}  ·  PID {}  ·  {} s",
                        status.version, status.pid, status.uptime_secs
                    ),
                    12.5,
                    palette.text_secondary,
                ));
                ui.add_space(4.0);
            }
            ui.horizontal_wrapped(|ui| {
                let can_start = app.can_start();
                if !app.connected && !can_start {
                    ui.label(body_text(
                        "请先完成数据源检查并保存配置。",
                        13.0,
                        palette.text_secondary,
                    ));
                }
                ui.add_enabled_ui(can_start, |ui| {
                    let (tint, fill, border) = if can_start {
                        (
                            palette.pill_fg(palette.accent_ok),
                            palette.pill_bg(palette.accent_ok),
                            palette.pill_border(palette.accent_ok),
                        )
                    } else {
                        (
                            palette.text_muted,
                            palette.bg_elevated,
                            palette.border_hairline,
                        )
                    };
                    let start_label = if app.config.safety.auto_shutdown {
                        "按已启用自动关机的配置启动"
                    } else {
                        "启动后台守护"
                    };
                    if labeled_button(ui, Icon::Play, start_label, tint, fill, border).clicked() {
                        app.start_daemon();
                    }
                });

                let can_stop = app.connected && !app.stop_pending;
                ui.add_enabled_ui(can_stop, |ui| {
                    let (tint, fill, border) = if can_stop {
                        (
                            palette.pill_fg(palette.accent_danger),
                            palette.pill_bg(palette.accent_danger),
                            palette.pill_border(palette.accent_danger),
                        )
                    } else {
                        (
                            palette.text_muted,
                            palette.bg_elevated,
                            palette.border_hairline,
                        )
                    };
                    if labeled_button(ui, Icon::Stop, "停止后台守护", tint, fill, border).clicked()
                    {
                        app.stop_daemon(false);
                    }
                });
            });
        },
    );
}

fn appearance(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    let previous = app.config.ui.clone();
    section(
        ui,
        palette,
        "关于 River3Monitor",
        Some(Icon::Activity),
        |ui| {
            ui.label(body_text(
                format!(
                    "个人免费版 {}  ·  独立工具，与设备厂商无隶属关系。",
                    env!("CARGO_PKG_VERSION")
                ),
                13.0,
                palette.text_secondary,
            ));
            ui.label(body_text(
                "本软件使用了 MiSans 字体、Geist Mono 字体及 Lucide 图标。",
                12.5,
                palette.text_secondary,
            ));
            ui.label(body_text(
                "从开始菜单打开「只读检查监控」可在不启动后台的情况下核对实时状态。使用本软件无需付费或激活。",
                12.5,
                palette.text_muted,
            ));
        },
    );
    card_gap(ui);
    section(ui, palette, "外观与托盘", Some(Icon::Sliders), |ui| {
        egui::Frame::new()
            .fill(palette.bg_elevated)
            .stroke(Stroke::new(1.0_f32, palette.border_hairline))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(body_text("配置文件", 12.0, palette.text_muted));
                    ui.label(mono_text(
                        app.path.to_string_lossy().as_ref(),
                        12.0,
                        palette.text_secondary,
                    ));
                });
            });

        ui.add_space(6.0);
        ui.add_enabled_ui(app.config_ready && !app.file_pending, |ui| {
            let theme_idx = match app.config.ui.theme.as_str() {
                "dark" => 1,
                "light" => 2,
                _ => 0,
            };
            ui.horizontal(|ui| {
                form_row_label(ui, palette, "主题模式");
                if let Some(idx) = widgets::segmented_control(
                    ui,
                    palette,
                    "settings-theme",
                    &["跟随系统", "深色", "浅色"],
                    theme_idx,
                ) {
                    app.config.ui.theme = match idx {
                        1 => "dark",
                        2 => "light",
                        _ => "auto",
                    }
                    .into();
                }
            });
            ui.checkbox(&mut app.config.ui.close_to_tray, "关闭主窗口时缩入托盘");
            if ui
                .checkbox(&mut app.config.ui.mini_bar, "显示悬浮条")
                .changed()
            {
                app.mini_visible = app.config.ui.mini_bar;
                app.mini_overridden = true;
            }
            ui.add_space(6.0);
            ui.label(body_text("外观设置会自动保存", 12.0, palette.text_muted));
        });
    });
    app.save_ui(previous);
}

fn logs(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "实时运行日志",
        Some(Icon::Terminal),
        |ui| {
            ui.horizontal_wrapped(|ui| {
                let level_idx = match app.log_level {
                    "WARN" => 1,
                    "ERROR" => 2,
                    _ => 0,
                };
                ui.horizontal(|ui| {
                    if let Some(idx) = widgets::segmented_control(
                        ui,
                        palette,
                        "log-level-filter",
                        &["ALL", "WARN", "ERROR"],
                        level_idx,
                    ) {
                        app.log_level = match idx {
                            1 => "WARN",
                            2 => "ERROR",
                            _ => "ALL",
                        };
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut app.log_keyword)
                        .hint_text("筛选关键词")
                        .desired_width(220.0)
                        .margin(Margin::symmetric(8, 5)),
                );
                if labeled_button(
                    ui,
                    Icon::Trash,
                    "清空",
                    palette.text_secondary,
                    palette.bg_elevated,
                    palette.border_hairline,
                )
                .clicked()
                {
                    app.logs.clear();
                }
            });

            ui.add_space(6.0);
            let keyword = app.log_keyword.trim().to_lowercase();
            let filtered: Vec<_> = app
                .logs
                .iter()
                .filter(|line| {
                    (app.log_level == "ALL" || line.level.eq_ignore_ascii_case(app.log_level))
                        && (keyword.is_empty() || line.text.to_lowercase().contains(&keyword))
                })
                .collect();

            egui::Frame::new()
                .fill(palette.bg_canvas)
                .stroke(Stroke::new(1.0_f32, palette.border_hairline))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if filtered.is_empty() {
                        ui.label(body_text("暂无符合条件的日志", 12.5, palette.text_muted));
                    }
                    ui.spacing_mut().item_spacing.y = 0.0;
                    egui::ScrollArea::both()
                        .id_salt("live-log")
                        .max_height(460.0)
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show_rows(ui, 19.0, filtered.len(), |ui, range| {
                            for line in &filtered[range] {
                                let color = match line.level.as_str() {
                                    "ERROR" => palette.accent_danger,
                                    "WARN" => palette.accent_warn,
                                    _ => palette.text_secondary,
                                };
                                ui.add_sized(
                                    [ui.available_width(), 19.0],
                                    egui::Label::new(mono_text(&line.text, 12.0, color)).extend(),
                                );
                            }
                        });
                });
        },
    );
}
