use eframe::egui::{self, vec2, Align, Layout, Ui};
use river3_core::grid::Grid;

use crate::{
    theme::{ThemePalette, BENTO_GAP},
    widgets::{self, energy_flow, gauges, oscilloscope},
    Desktop, TREND_WINDOWS,
};

pub fn show(ui: &mut Ui, app: &mut Desktop, palette: &ThemePalette, _now: f64) -> bool {
    if app.config_ready
        && !app.connected
        && app.secret_warnings.is_empty()
        && crate::setup::unconfigured(&app.config)
    {
        super::settings::first_run(ui, app, palette);
        return false;
    }
    let gap = BENTO_GAP;
    let avail_w = ui.available_width().max(640.0);
    let avail_h = ui.available_height();
    let usable_h = (avail_h - gap).max(560.0);
    let top_h = (usable_h * 0.58).clamp(330.0, 440.0);
    let bottom_h = (usable_h - top_h).clamp(224.0, 320.0);

    let top_left_w = ((avail_w - gap) * 0.44).floor();
    let top_right_w = (avail_w - gap - top_left_w).max(200.0);
    let bot_1_w = ((avail_w - gap * 2.0) * 0.28).floor();
    let bot_2_w = ((avail_w - gap * 2.0) * 0.34).floor();
    let bot_3_w = (avail_w - gap * 2.0 - bot_1_w - bot_2_w).max(200.0);

    let primary = app.status.as_ref().map(|status| &status.primary);
    let connected = app.connected;
    let view = app.live_display.view(
        primary,
        connected,
        std::time::Instant::now(),
        app.active_poll,
    );
    let live = view.live;
    let stale = live.is_none();
    let live_in_w = live.and_then(|snapshot| snapshot.in_w);
    let live_out_w = live.and_then(|snapshot| snapshot.out_w);
    let updated = view
        .age
        .map_or_else(|| "—".into(), |age| format!("{} 秒前", age.as_secs()));
    let (slots, uptime) = app.uptime.as_ref().map_or((&[][..], None), |result| {
        (result.uptime_slots.as_slice(), result.uptime_pct)
    });

    let mut start_daemon_clicked = false;
    let card_spacing = ui.spacing().item_spacing.y;
    let dashboard = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;

        let top_row = ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.spacing_mut().item_spacing.y = card_spacing;
            let energy_card = ui.allocate_ui_with_layout(
                vec2(top_left_w, top_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(top_left_w);
                    energy_flow::show_energy_flow_card_with_label(
                        ui,
                        palette,
                        live,
                        connected,
                        view.label,
                        top_h,
                        || {
                            start_daemon_clicked = true;
                        },
                    )
                },
            );
            let trend_card = ui.allocate_ui_with_layout(
                vec2(top_right_w, top_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(top_right_w);
                    oscilloscope::show_oscilloscope_card(
                        ui,
                        palette,
                        &app.trend_points,
                        &mut app.trend_selected,
                        app.trend_window,
                        &TREND_WINDOWS,
                        stale,
                        live_in_w,
                        live_out_w,
                        &updated,
                        top_h,
                    )
                },
            );
            (energy_card.inner, trend_card.inner)
        });

        ui.add_space(gap);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.spacing_mut().item_spacing.y = card_spacing;
            ui.allocate_ui_with_layout(
                vec2(bot_1_w, bottom_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(bot_1_w);
                    let rated_w = rated_output_watts(primary, app.config.monitor.capacity_wh);
                    gauges::show_system_metrics_card(
                        ui, palette, live, rated_w, connected, bottom_h,
                    );
                },
            );
            ui.allocate_ui_with_layout(
                vec2(bot_2_w, bottom_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(bot_2_w);
                    let frame = widgets::card(palette);
                    let inner = vec2(bot_2_w, bottom_h) - frame.total_margin().sum();
                    frame.show(ui, |ui| {
                        ui.set_width(inner.x);
                        ui.set_height(inner.y);
                        let bar_h = (bottom_h * 0.19).clamp(42.0, 54.0);
                        widgets::uptime_timeline_bar(
                            ui,
                            palette,
                            Some("近 24 小时供电时间线"),
                            slots,
                            uptime,
                            bar_h,
                            true,
                        );
                    });
                },
            );
            ui.allocate_ui_with_layout(
                vec2(bot_3_w, bottom_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(bot_3_w);
                    let frame = widgets::card(palette);
                    let inner = vec2(bot_3_w, bottom_h) - frame.total_margin().sum();
                    frame.show(ui, |ui| {
                        ui.set_width(inner.x);
                        ui.set_height(inner.y);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(widgets::heading("最近事件", 15.0, palette.text_primary));
                        egui::ScrollArea::vertical()
                            .id_salt("dash-recent-events")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                widgets::event_table(
                                    ui,
                                    palette,
                                    "dash-events-tbl",
                                    app.events.iter().take(12),
                                );
                            });
                    });
                },
            );
        });

        if let Some(status) = app
            .status
            .as_ref()
            .filter(|status| !status.extras.is_empty())
        {
            ui.add_space(gap);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for device in &status.extras {
                    let current = !stale
                        && device.fresh
                        && !device.offline
                        && device.sample_at_ms.is_some_and(|ms| {
                            let delta = status.uptime_secs as f64 - ms as f64 / 1000.0;
                            let lag = _now - device.ts_epoch;
                            lag.is_finite()
                                && lag >= -5.0
                                && delta > -1.0
                                && lag.max(0.0) + delta.max(0.0)
                                    < app.active_poll.saturating_mul(3).max(15) as f64
                        });
                    let grid = if current { device.grid } else { Grid::Unknown };
                    let text = format!(
                        "{} · {} · {}",
                        device.device_name,
                        grid.zh_text(),
                        widgets::value(device.soc.filter(|_| current), 0, "%"),
                    );
                    widgets::semantic_pill(
                        ui,
                        palette,
                        &text,
                        widgets::grid_color(palette, grid),
                        true,
                    );
                }
            });
        }
        top_row.inner
    });

    let (animating, next_window) = dashboard.inner;
    if let Some(index) = next_window {
        app.set_trend_window(index);
    }
    if start_daemon_clicked {
        app.start_or_review();
    }
    animating
}

fn rated_output_watts(
    primary: Option<&river3_core::monitor::LiveSnapshot>,
    capacity_wh: f64,
) -> f64 {
    if let Some(snapshot) = primary {
        let id = snapshot.device_id.trim();
        let name = snapshot.device_name.to_ascii_lowercase();
        if id.starts_with("R651") || name.contains("plus") || name.contains("max") {
            return 600.0;
        }
        if id.starts_with("R631") {
            return 300.0;
        }
    }
    if capacity_wh > 0.0 && capacity_wh < 260.0 {
        300.0
    } else {
        600.0
    }
}
