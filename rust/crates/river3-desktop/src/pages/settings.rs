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

fn source(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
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

fn source_device_card(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette) {
    section(
        ui,
        palette,
        "数据源与设备",
        Some(Icon::Sliders),
        |ui| {
            let ecoflow = &mut app.config.ecoflow;
            choice(ui, palette, "数据源", &mut ecoflow.source, &SOURCES);
            text_field(ui, palette, "设备序列号", &mut ecoflow.device_sn, false);
            text_field(
                ui,
                palette,
                "蓝牙 MAC 地址",
                &mut app.config.ble.address,
                false,
            );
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
            let can_scan = app.connected && !app.scan_pending;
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
                    app.scan_pending =
                        app.rpc(Purpose::Scan, IpcRequest::ScanBle { timeout_secs: 8 });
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
            let can_bind = app.config_ready && selected.is_some();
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
                            app.config.ble.address.clone_from(address);
                            app.config.ble.name.clone_from(name);
                            app.config.ble.enabled = true;
                            app.message = Some((false, "已绑定到配置草稿，请保存并重载".into()));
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
            let can_encrypt = !app.file_pending && app.config_ready;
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
                let can_start = !app.connected;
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
                    if labeled_button(ui, Icon::Play, "启动后台守护", tint, fill, border).clicked()
                    {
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
        ui.add_enabled_ui(app.config_ready, |ui| {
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
            app.save_button(ui);
        });
    });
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
