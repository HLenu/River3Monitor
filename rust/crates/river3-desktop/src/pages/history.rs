use eframe::egui::{self, Align, Layout, RichText, Ui};
use river3_core::runtime::fmt_duration_secs;

use super::{event_table, heading, section};
use crate::{
    theme::Palette,
    widgets::{self, card, mono, value},
    Desktop, HISTORY_WINDOWS,
};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &Palette, now: f64) {
    ui.horizontal(|ui| {
        heading(ui, "历史分析");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("导出历史 CSV").clicked() {
                app.export_history();
            }
            if ui.button("刷新数据").clicked() {
                app.refresh_history();
            }
        });
    });
    ui.horizontal(|ui| {
        for (idx, (label, _)) in HISTORY_WINDOWS.iter().enumerate() {
            if ui
                .selectable_label(app.history_window == idx, *label)
                .clicked()
                && app.history_window != idx
            {
                app.history_window = idx;
                app.history = None;
                app.refresh_history();
            }
        }
    });

    let summary = app
        .history
        .as_ref()
        .map(|history| &history.summary)
        .filter(|s| s.rows != 0);
    let tiles = [
        (
            "停电次数",
            summary.map_or_else(|| "—".into(), |s| s.outages.to_string()),
        ),
        (
            "停电时长",
            summary.map_or_else(
                || "—".into(),
                |s| fmt_duration_secs(s.outage_minutes * 60.0),
            ),
        ),
        ("最低电量", value(summary.and_then(|s| s.soc_min), 1, "%")),
        (
            "平均负载",
            value(summary.and_then(|s| s.out_w_avg), 1, " W"),
        ),
        (
            "峰值输出",
            value(summary.and_then(|s| s.out_w_max), 1, " W"),
        ),
        ("估算用电", value(summary.and_then(|s| s.est_wh), 1, " Wh")),
    ];
    ui.columns(6, |columns| {
        for (column, (label, reading)) in columns.iter_mut().zip(tiles) {
            card(palette)
                .inner_margin(egui::Margin::same(8))
                .show(column, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(RichText::new(label).size(12.0).color(palette.text_muted));
                    ui.label(mono(reading, 15.0, palette.text_primary));
                });
        }
    });
    section(ui, palette, "电量与负载", |ui| {
        widgets::history_chart(
            ui,
            palette,
            app.history
                .as_ref()
                .map_or(&[], |result| result.points.as_slice()),
        );
    });
    section(ui, palette, "供电时间线", |ui| {
        let (slots, uptime) = app.history.as_ref().map_or((&[][..], None), |result| {
            (result.uptime_slots.as_slice(), result.uptime_pct)
        });
        widgets::uptime_timeline_bar(ui, palette, slots, uptime);
    });
    section(ui, palette, "停电与事件记录", |ui| {
        let start = now - HISTORY_WINDOWS[app.history_window].1 * 3600.0;
        egui::ScrollArea::both()
            .id_salt("history-events")
            .max_height(310.0)
            .show(ui, |ui| {
                event_table(
                    ui,
                    palette,
                    app.events.iter().filter(|event| event.ts_epoch >= start),
                );
            });
    });
}
