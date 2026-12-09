use std::cmp::Ordering;

use eframe::egui::{self, RichText, Ui};
use river3_ipc::{BleDeviceInfo, IpcRequest};

use super::{choice, heading, number, section, text_field};
use crate::{
    ipc_client::Purpose,
    theme::Palette,
    widgets::{self, mono},
    Desktop,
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

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    heading(ui, "设置与工具");
    ui.horizontal_wrapped(|ui| {
        for (index, label) in TABS.into_iter().enumerate() {
            ui.selectable_value(&mut app.settings_tab, index, label);
        }
    });
    match app.settings_tab {
        0 => source(ui, app, palette),
        1 => bluetooth(ui, app, palette),
        2 => diagnostics(ui, app, palette),
        3 => appearance(ui, app, palette),
        _ => logs(ui, app, palette),
    }
}

fn source(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    ui.add_enabled_ui(app.config_ready, |ui| {
        section(ui, palette, "数据源与设备", |ui| {
            let ecoflow = &mut app.config.ecoflow;
            choice(ui, "数据源", &mut ecoflow.source, &SOURCES);
            text_field(ui, "设备序列号", &mut ecoflow.device_sn, false);
            text_field(ui, "蓝牙 MAC 地址", &mut app.config.ble.address, false);
            if ui
                .add_enabled(app.connected, egui::Button::new("立即切换数据源"))
                .clicked()
            {
                let source = ecoflow.source.clone();
                app.rpc(Purpose::SwitchSource, IpcRequest::SwitchSource { source });
            }
        });

        section(ui, palette, "EcoFlow App 账号", |ui| {
            let ecoflow = &mut app.config.ecoflow;
            text_field(ui, "邮箱", &mut ecoflow.app_email, false);
            text_field(ui, "密码", &mut ecoflow.app_password, true);
            text_field(ui, "区号", &mut ecoflow.app_area_code, false);
            text_field(ui, "App API 主机", &mut ecoflow.app_host, false);
        });

        section(ui, palette, "EcoFlow OpenAPI", |ui| {
            let ecoflow = &mut app.config.ecoflow;
            text_field(ui, "Access Key", &mut ecoflow.access_key, true);
            text_field(ui, "Secret Key", &mut ecoflow.secret_key, true);
            text_field(ui, "API 主机", &mut ecoflow.host, false);
        });

        section(ui, palette, "监控采样", |ui| {
            let monitor = &mut app.config.monitor;
            number(
                ui,
                "采样间隔",
                &mut monitor.poll_seconds,
                1..=u64::MAX,
                " 秒",
            );
            number(
                ui,
                "确认采样数",
                &mut monitor.confirm_samples,
                1..=(u32::MAX as usize),
                " 次",
            );
            choice(
                ui,
                "市电判定规则",
                &mut monitor.grid_rule,
                &["auto", "voltage", "power", "charge"],
            );
            number(
                ui,
                "电池容量",
                &mut monitor.capacity_wh,
                0.001..=f64::MAX,
                " Wh",
            );
            app.save_button(ui);
        });
    });
}

fn bluetooth(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    section(ui, palette, "蓝牙设备", |ui| {
        let label = if app.scan_pending {
            "正在扫描…"
        } else {
            "扫描周边蓝牙设备"
        };
        if ui
            .add_enabled(app.connected && !app.scan_pending, egui::Button::new(label))
            .clicked()
        {
            app.scan_pending = app.rpc(Purpose::Scan, IpcRequest::ScanBle { timeout_secs: 8 });
        }
        egui::Grid::new("ble-devices")
            .num_columns(4)
            .striped(true)
            .spacing([18.0, 5.0])
            .show(ui, |ui| {
                for (field, label) in [
                    (BleSort::Name, "名称"),
                    (BleSort::Address, "MAC"),
                    (BleSort::Rssi, "RSSI"),
                    (BleSort::EcoFlow, "EcoFlow"),
                ] {
                    let arrow = if app.ble_sort != field {
                        ""
                    } else if app.ble_desc {
                        " ↓"
                    } else {
                        " ↑"
                    };
                    if ui.button(format!("{label}{arrow}")).clicked() {
                        if app.ble_sort == field {
                            app.ble_desc = !app.ble_desc;
                        } else {
                            app.ble_sort = field;
                            app.ble_desc = matches!(field, BleSort::Rssi | BleSort::EcoFlow);
                        }
                    }
                }
                ui.end_row();
                let mut devices: Vec<_> = app.ble_devices.iter().collect();
                devices.sort_by(|a, b| compare_ble(a, b, app.ble_sort, app.ble_desc));
                for device in devices {
                    let selected = app.ble_selected.as_deref() == Some(device.address.as_str());
                    let name = if device.name.is_empty() {
                        "未命名"
                    } else {
                        &device.name
                    };
                    if ui.selectable_label(selected, name).clicked() {
                        app.ble_selected = Some(device.address.clone());
                    }
                    ui.label(mono(&device.address, 12.0, palette.text_secondary));
                    ui.label(mono(
                        device
                            .rssi
                            .map_or_else(|| "—".into(), |n| format!("{n} dBm")),
                        12.0,
                        palette.text_primary,
                    ));
                    if device.is_ecoflow {
                        widgets::badge(ui, palette, "EcoFlow", palette.green);
                    } else {
                        ui.label("—");
                    }
                    ui.end_row();
                }
            });
        if app.ble_devices.is_empty() && !app.scan_pending {
            ui.label(RichText::new("暂无扫描结果").color(palette.text_muted));
        }
        let selected = app
            .ble_devices
            .iter()
            .find(|device| app.ble_selected.as_ref() == Some(&device.address));
        if ui
            .add_enabled(
                app.config_ready && selected.is_some(),
                egui::Button::new("绑定选中设备到配置"),
            )
            .clicked()
        {
            if let Some(device) = selected {
                app.config.ble.address.clone_from(&device.address);
                app.config.ble.name.clone_from(&device.name);
                app.config.ble.enabled = true;
                app.message = Some((false, "已绑定到配置草稿，请保存并重载".into()));
            }
        }
        app.save_button(ui);
    });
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

fn diagnostics(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    section(ui, palette, "系统体检", |ui| {
        ui.horizontal_wrapped(|ui| {
            for (label, fix) in [("开始体检", false), ("体检并自动修复", true)] {
                if ui
                    .add_enabled(
                        app.connected && !app.doctor_pending,
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    app.run_doctor(fix);
                }
            }
            if ui
                .add_enabled(
                    !app.file_pending && app.config_ready,
                    egui::Button::new("加密配置文件凭据"),
                )
                .clicked()
            {
                app.encrypt_config();
            }
        });
        if app.doctor_pending {
            ui.label("正在体检…");
        }
        if let Some(report) = &app.doctor {
            ui.label(format!(
                "{} 通过 · {} 警告 · {} 失败",
                report.passed, report.warned, report.failed
            ));
            egui::Grid::new("doctor-checks")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    for check in &report.checks {
                        let color = match check.status.to_ascii_uppercase().as_str() {
                            "OK" | "PASS" => palette.green,
                            "WARN" | "WARNING" => palette.amber,
                            "FAIL" | "ERROR" => palette.red,
                            _ => palette.text_muted,
                        };
                        widgets::badge(ui, palette, &check.status.to_ascii_uppercase(), color);
                        ui.label(&check.name);
                        ui.add(egui::Label::new(&check.detail).truncate())
                            .on_hover_text(&check.detail);
                        ui.end_row();
                    }
                });
        }
    });
    section(ui, palette, "后台守护", |ui| {
        if let Some(status) = app.status.as_ref().filter(|_| app.connected) {
            ui.label(mono(
                format!(
                    "v{}  PID {}  ·  {} s",
                    status.version, status.pid, status.uptime_secs
                ),
                12.0,
                palette.text_secondary,
            ));
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!app.connected, egui::Button::new("启动后台守护"))
                .clicked()
            {
                app.start_daemon();
            }
            if ui
                .add_enabled(
                    app.connected && !app.stop_pending,
                    egui::Button::new("停止后台守护"),
                )
                .clicked()
            {
                app.stop_daemon(false);
            }
        });
    });
}

fn appearance(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    section(ui, palette, "外观与托盘", |ui| {
        ui.monospace(app.path.to_string_lossy());
        ui.add_enabled_ui(app.config_ready, |ui| {
            choice(
                ui,
                "主题",
                &mut app.config.ui.theme,
                &["auto", "dark", "light"],
            );
            ui.checkbox(&mut app.config.ui.close_to_tray, "关闭主窗口时缩入托盘");
            if ui
                .checkbox(&mut app.config.ui.mini_bar, "显示悬浮条")
                .changed()
            {
                app.mini_visible = app.config.ui.mini_bar;
            }
            app.save_button(ui);
        });
    });
}

fn logs(ui: &mut Ui, app: &mut Desktop, palette: &Palette) {
    section(ui, palette, "实时运行日志", |ui| {
        ui.horizontal_wrapped(|ui| {
            for level in ["ALL", "WARN", "ERROR"] {
                ui.selectable_value(&mut app.log_level, level, level);
            }
            ui.add(
                egui::TextEdit::singleline(&mut app.log_keyword)
                    .hint_text("筛选关键词")
                    .desired_width(200.0),
            );
            if ui.button("清空").clicked() {
                app.logs.clear();
            }
        });
        let keyword = app.log_keyword.trim().to_lowercase();
        let filtered: Vec<_> = app
            .logs
            .iter()
            .filter(|line| {
                (app.log_level == "ALL" || line.level.eq_ignore_ascii_case(app.log_level))
                    && (keyword.is_empty() || line.text.to_lowercase().contains(&keyword))
            })
            .collect();
        if filtered.is_empty() {
            ui.label(RichText::new("暂无符合条件的日志").color(palette.text_muted));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both()
            .id_salt("live-log")
            .max_height(470.0)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, 19.0, filtered.len(), |ui, range| {
                for line in &filtered[range] {
                    let color = match line.level.as_str() {
                        "ERROR" => palette.red,
                        "WARN" => palette.amber,
                        _ => palette.text_secondary,
                    };
                    ui.add_sized(
                        [ui.available_width(), 19.0],
                        egui::Label::new(mono(&line.text, 12.0, color)).extend(),
                    );
                }
            });
    });
}
