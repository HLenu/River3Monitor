use eframe::egui::{self, Align, Layout, RichText, Stroke, Ui};
use river3_core::{monitor::LiveSnapshot, runtime::fmt_minutes};

use crate::{
    theme::Palette,
    widgets::{self, battery_bar_40, card, mono, value},
    Desktop, Page, TREND_WINDOWS,
};

use super::{event_table, heading, section};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &Palette, now: f64) {
    ui.horizontal(|ui| {
        heading(ui, "供电概览");
        if let Some(status) = &app.status {
            ui.label(RichText::new(&status.primary.device_name).color(palette.text_muted));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("刷新").clicked() {
                app.refresh_dashboard();
            }
            if ui.button("历史分析 ↗").clicked() {
                app.navigate(Page::History);
            }
        });
    });
    if let Some(status) = &app.status {
        widgets::status_strip(ui, palette, status, app.connected, now);
        hero(
            ui,
            palette,
            &status.primary,
            !app.connected || status.primary.offline,
        );
        if !status.extras.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for device in &status.extras {
                    let grid = if device.offline || !app.connected {
                        river3_core::grid::Grid::Unknown
                    } else {
                        device.grid
                    };
                    let text = format!(
                        "{} · {} · {}",
                        device.device_name,
                        grid.zh_text(),
                        value(device.soc, 0, "%")
                    );
                    widgets::badge(ui, palette, &text, widgets::grid_color(palette, grid));
                }
            });
        }
    } else {
        section(ui, palette, "实时遥测", |ui| {
            ui.label(RichText::new("等待后台守护提供采样").color(palette.text_muted));
            if ui.button("启动后台守护").clicked() {
                app.start_daemon();
            }
        });
    }

    card(palette).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("功率趋势").size(16.0).strong());
            let stale = !app.connected
                || app
                    .status
                    .as_ref()
                    .is_some_and(|s| s.primary.offline || !s.primary.fresh);
            if stale {
                widgets::badge(ui, palette, "数据未更新", palette.amber);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (index, (label, _)) in TREND_WINDOWS.iter().enumerate().rev() {
                    if ui
                        .selectable_label(app.trend_window == index, *label)
                        .clicked()
                    {
                        app.set_trend_window(index);
                    }
                }
            });
        });
        let stale = !app.connected
            || app
                .status
                .as_ref()
                .is_some_and(|s| s.primary.offline || !s.primary.fresh);
        let updated = app
            .status
            .as_ref()
            .map(|s| s.primary.updated_local.as_str())
            .filter(|text| !text.is_empty())
            .unwrap_or("—");
        ui.horizontal(|ui| {
            ui.label(RichText::new("↓ 输入 · W").color(palette.blue));
            ui.label(RichText::new("↑ 输出 · W").color(palette.green));
        });
        widgets::power_trend_chart(
            ui,
            palette,
            &app.trend_points,
            &mut app.trend_selected,
            stale,
            updated,
        );
    });
    section(ui, palette, "近 24 小时供电时间线", |ui| {
        let (slots, uptime) = app.uptime.as_ref().map_or((&[][..], None), |result| {
            (result.uptime_slots.as_slice(), result.uptime_pct)
        });
        widgets::uptime_timeline_bar(ui, palette, slots, uptime);
    });
    section(ui, palette, "最近事件", |ui| {
        event_table(ui, palette, app.events.iter().take(6));
    });
}

fn hero(ui: &mut Ui, palette: &Palette, snapshot: &LiveSnapshot, offline: bool) {
    card(palette).show(ui, |ui| {
        let gap = 16.0;
        let width = (ui.available_width() - gap * 2.0 - 1.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let a = ui.allocate_ui_with_layout(
                egui::vec2(width * 0.60, 151.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(width * 0.60);
                    ui.label(RichText::new("电池电量").color(palette.text_secondary));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(
                            value(snapshot.soc, 0, "%"),
                            48.0,
                            if offline {
                                palette.text_muted
                            } else {
                                palette.text_primary
                            },
                        ));
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("预计续航")
                                    .size(12.0)
                                    .color(palette.text_muted),
                            );
                            let remain = if snapshot.remain_text.is_empty() {
                                fmt_minutes(snapshot.remain_min)
                            } else {
                                snapshot.remain_text.clone()
                            };
                            ui.label(mono(remain, 25.0, palette.text_secondary));
                        });
                    });
                    battery_bar_40(ui, palette, snapshot.soc, offline);
                },
            );
            let (divider, _) = ui.allocate_exact_size(
                egui::vec2(1.0, a.response.rect.height()),
                egui::Sense::hover(),
            );
            ui.painter().vline(
                divider.center().x,
                divider.y_range(),
                Stroke::new(1.0_f32, palette.divider),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(width * 0.40, 151.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(width * 0.40);
                    ui.horizontal(|ui| {
                        for (label, watts, color) in [
                            ("↓ 输入功率", snapshot.in_w, palette.blue),
                            ("↑ 输出功率", snapshot.out_w, palette.green),
                        ] {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(label).color(color));
                                ui.label(mono(
                                    value(watts, 0, " W"),
                                    29.0,
                                    if offline { palette.text_muted } else { color },
                                ));
                            });
                        }
                    });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(
                            value(snapshot.voltage, 1, " V"),
                            12.0,
                            palette.text_secondary,
                        ));
                        ui.label(mono(
                            format!("PV {}", value(snapshot.pv_w, 0, " W")),
                            12.0,
                            palette.amber,
                        ));
                        ui.label(mono(
                            value(snapshot.temp_c, 1, " °C"),
                            12.0,
                            palette.text_secondary,
                        ));
                    });
                },
            );
        });
    });
}
