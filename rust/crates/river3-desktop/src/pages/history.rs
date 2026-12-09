use eframe::egui::{self, Ui};
use river3_core::runtime::fmt_duration_secs;

use super::{card_gap, page_header, section};
use crate::{
    icons::{labeled_button, Icon},
    theme::{body_text, kpi_text, ThemePalette, BENTO_GAP},
    widgets::{self, value},
    Desktop, HISTORY_WINDOWS,
};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette, now: f64) {
    page_header(ui, palette, "历史分析", None, |ui| {
        if labeled_button(
            ui,
            Icon::Download,
            "导出 CSV",
            palette.text_primary,
            palette.bg_elevated,
            palette.border_hairline,
        )
        .clicked()
        {
            app.export_history();
        }
        if labeled_button(
            ui,
            Icon::Refresh,
            "刷新数据",
            palette.text_primary,
            palette.bg_elevated,
            palette.border_hairline,
        )
        .clicked()
        {
            app.refresh_history();
        }
        ui.horizontal(|ui| {
            if let Some(idx) = widgets::segmented_control(
                ui,
                palette,
                "history-range",
                &["6h", "12h", "24h", "7d"],
                app.history_window,
            ) {
                if app.history_window != idx {
                    app.history_window = idx;
                    app.history = None;
                    app.refresh_history();
                }
            }
        });
    });

    let summary = app
        .history
        .as_ref()
        .map(|history| &history.summary)
        .filter(|s| s.rows != 0);

    let outages_color = if summary.is_some_and(|s| s.outages > 0) {
        palette.semantic_text(palette.accent_danger)
    } else {
        palette.text_primary
    };
    let outage_dur_color = if summary.is_some_and(|s| s.outage_minutes > 0.0) {
        palette.semantic_text(palette.accent_warn)
    } else {
        palette.text_primary
    };
    let soc_min_color = if summary.and_then(|s| s.soc_min).is_some_and(|v| v <= 20.0) {
        palette.semantic_text(palette.accent_warn)
    } else {
        palette.text_primary
    };
    let est_wh_color = if summary.and_then(|s| s.est_wh).is_some() {
        palette.semantic_text(palette.accent_output)
    } else {
        palette.text_primary
    };

    let tiles = [
        (
            "停电次数",
            summary.map_or_else(|| "—".into(), |s| s.outages.to_string()),
            outages_color,
        ),
        (
            "停电时长",
            summary.map_or_else(
                || "—".into(),
                |s| fmt_duration_secs(s.outage_minutes * 60.0),
            ),
            outage_dur_color,
        ),
        (
            "最低电量",
            value(summary.and_then(|s| s.soc_min), 1, "%"),
            soc_min_color,
        ),
        (
            "平均负载",
            value(summary.and_then(|s| s.out_w_avg), 1, " W"),
            palette.text_primary,
        ),
        (
            "峰值输出",
            value(summary.and_then(|s| s.out_w_max), 1, " W"),
            palette.text_primary,
        ),
        (
            "估算用电",
            value(summary.and_then(|s| s.est_wh), 1, " Wh"),
            est_wh_color,
        ),
    ];

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = BENTO_GAP;
        ui.columns(6, |columns| {
            for (column, (label, reading, color)) in columns.iter_mut().zip(tiles) {
                column.spacing_mut().item_spacing.x = 8.0;
                widgets::card(palette).show(column, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(body_text(label, 11.5, palette.text_secondary));
                    ui.add_space(4.0);
                    ui.label(kpi_text(reading, 18.0, color));
                });
            }
        });
    });

    card_gap(ui);

    section(
        ui,
        palette,
        "电量与负载趋势",
        Some(Icon::Activity),
        |ui| {
            widgets::history_chart(
                ui,
                palette,
                app.history
                    .as_ref()
                    .map_or(&[], |result| result.points.as_slice()),
            );
        },
    );

    card_gap(ui);

    widgets::card(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let (slots, uptime) = app.history.as_ref().map_or((&[][..], None), |result| {
            (result.uptime_slots.as_slice(), result.uptime_pct)
        });
        widgets::uptime_timeline_bar(ui, palette, Some("供电时间线"), slots, uptime, 46.0, false);
    });

    card_gap(ui);

    section(ui, palette, "停电与事件记录", None, |ui| {
        let start = now - HISTORY_WINDOWS[app.history_window].1 * 3600.0;
        egui::ScrollArea::vertical()
            .id_salt("history-events")
            .max_height(320.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                widgets::event_table(
                    ui,
                    palette,
                    "history-events-tbl",
                    app.events.iter().filter(|event| event.ts_epoch >= start),
                );
            });
    });
}
