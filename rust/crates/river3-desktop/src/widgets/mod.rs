pub mod energy_flow;
pub mod gauges;
pub mod oscilloscope;

use chrono::{DateTime, Local, Utc};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Mesh, Painter,
    Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};
use river3_core::grid::Grid;
use river3_ipc::{EventRecord, HistoryPoint, ShutdownStatus, UptimeSlot};

use crate::{
    icons::{self, Icon},
    theme::{self, ThemePalette, CARD_PADDING, CARD_RADIUS},
};

pub fn value(number: Option<f64>, decimals: usize, unit: &str) -> String {
    number
        .filter(|number| number.is_finite())
        .map_or_else(|| "—".into(), |number| format!("{number:.decimals$}{unit}"))
}

pub fn local_time(epoch: f64, format: &str) -> String {
    DateTime::<Utc>::from_timestamp_millis((epoch * 1000.0) as i64)
        .filter(|_| epoch.is_finite())
        .map_or_else(
            || "—".into(),
            |time| time.with_timezone(&Local).format(format).to_string(),
        )
}

pub fn active_deadline(shutdown: &ShutdownStatus, now: f64) -> Option<f64> {
    shutdown
        .active_deadline_epoch
        .filter(|deadline| deadline.is_finite() && now.is_finite() && *deadline > now)
}

pub fn countdown(deadline: f64, now: f64) -> String {
    let seconds = (deadline - now).ceil().max(0.0) as u64;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

pub fn grid_color(palette: &ThemePalette, grid: Grid) -> Color32 {
    match grid {
        Grid::Online => palette.accent_ok,
        Grid::Offline => palette.accent_danger,
        Grid::Unknown => palette.text_muted,
    }
}

pub fn card(palette: &ThemePalette) -> Frame {
    card_with_margin(palette, Margin::same(CARD_PADDING))
}

pub fn card_with_margin(palette: &ThemePalette, margin: Margin) -> Frame {
    Frame::new()
        .fill(palette.bg_surface)
        .stroke(Stroke::new(1.0_f32, palette.border_hairline))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(margin)
}

pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    theme::mono_text(text, size, color)
}

pub fn kpi(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    theme::kpi_text(text, size, color)
}

pub fn heading(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    theme::heading_text(text, size, color)
}

pub fn semantic_pill(
    ui: &mut Ui,
    palette: &ThemePalette,
    text: &str,
    accent: Color32,
    with_dot: bool,
) {
    Frame::new()
        .fill(palette.pill_bg(accent))
        .stroke(Stroke::new(1.0_f32, palette.pill_border(accent)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let right_to_left = ui.layout().prefer_right_to_left();
                if with_dot && !right_to_left {
                    solid_dot(ui, 3.0, accent);
                }
                ui.add(egui::Label::new(heading(text, 11.5, palette.pill_fg(accent))).extend());
                if with_dot && right_to_left {
                    solid_dot(ui, 3.0, accent);
                }
            });
        });
}

fn solid_dot(ui: &mut Ui, radius: f32, color: Color32) {
    let (_, rect) = ui.allocate_space(vec2(radius * 2.0, radius * 2.0));
    ui.painter().circle_filled(rect.center(), radius, color);
}

pub fn segmented_control(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    options: &[&str],
    selected: usize,
) -> Option<usize> {
    ui.push_id(id_salt, |ui| {
        Frame::new()
            .fill(palette.recessed_track())
            .stroke(Stroke::new(1.0_f32, palette.border_hairline))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let right_to_left = ui.layout().prefer_right_to_left();
                    let mut clicked = None;
                    for offset in 0..options.len() {
                        let idx = if right_to_left {
                            options.len() - 1 - offset
                        } else {
                            offset
                        };
                        let option = options[idx];
                        let is_selected = idx == selected;
                        let font = if is_selected {
                            theme::heading_font(12.0)
                        } else {
                            theme::body_font(12.0)
                        };
                        let galley = ui.painter().layout_no_wrap(
                            option.to_owned(),
                            font,
                            Color32::PLACEHOLDER,
                        );
                        let size = galley.size() + vec2(16.0, 8.0);
                        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                ui.is_enabled(),
                                is_selected,
                                option,
                            )
                        });
                        let hovered = response.hovered() || response.has_focus();
                        if is_selected {
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(5),
                                palette.nav_active_bg(),
                                Stroke::new(1.0_f32, palette.nav_active_border()),
                                StrokeKind::Inside,
                            );
                        } else if hovered {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(5),
                                ThemePalette::with_alpha(palette.bg_hover, 0.65),
                            );
                        }
                        let color = if is_selected || hovered {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        ui.painter()
                            .galley(rect.center() - galley.size() * 0.5, galley, color);
                        if response.clicked() {
                            clicked = Some(idx);
                        }
                    }
                    clicked
                })
                .inner
            })
            .inner
    })
    .inner
}

pub fn shutdown_banner(
    ui: &mut Ui,
    palette: &ThemePalette,
    shutdown: &ShutdownStatus,
    now_epoch: f64,
    cancelling: bool,
    on_cancel: impl FnOnce(),
) {
    let Some(deadline) = active_deadline(shutdown, now_epoch) else {
        return;
    };
    Frame::new()
        .fill(palette.alert_bg())
        .stroke(Stroke::new(1.0_f32, palette.alert_border()))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::symmetric(15, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(icons::image(
                    Icon::AlertTriangle,
                    20.0,
                    palette.accent_danger,
                ));
                ui.label(kpi(
                    countdown(deadline, now_epoch),
                    32.0,
                    palette.alert_title(),
                ));

                let button_width = 94.0;
                let detail_width =
                    (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(0.0);
                ui.allocate_ui_with_layout(
                    vec2(detail_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(detail_width);
                        let title = if shutdown.dry_run {
                            "关机演练"
                        } else {
                            "即将自动关机"
                        };
                        ui.label(heading(title, 17.0, palette.alert_title()));
                        let detail = shutdown
                            .last_error
                            .as_deref()
                            .unwrap_or("请保存正在进行的工作");
                        ui.add(
                            egui::Label::new(theme::body_text(detail, 13.0, palette.alert_sub()))
                                .wrap(),
                        );
                    },
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if cancelling {
                        "取消中…"
                    } else {
                        "取消关机"
                    };
                    let button = egui::Button::new(heading(label, 13.0, palette.alert_btn_fg()))
                        .fill(palette.alert_btn_bg())
                        .stroke(Stroke::new(1.0_f32, palette.alert_border()))
                        .corner_radius(CornerRadius::same(7))
                        .min_size(vec2(button_width, 31.0));
                    if ui
                        .add_enabled(shutdown.cancel_available && !cancelling, button)
                        .clicked()
                    {
                        on_cancel();
                    }
                });
            });
        });
}

pub fn uptime_timeline_bar(
    ui: &mut Ui,
    palette: &ThemePalette,
    title: Option<&str>,
    slots: &[UptimeSlot],
    uptime_pct: Option<f64>,
    bar_height: f32,
    pin_to_bottom: bool,
) {
    const SLOT_COUNT: usize = 48;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        uptime_header(ui, palette, title);
        ui.horizontal(|ui| {
            ui.label(theme::body_text("市电可用率", 12.5, palette.text_secondary));
            ui.label(kpi(value(uptime_pct, 1, "%"), 13.5, palette.text_primary));
        });

        const FOOTER_H: f32 = 16.0;
        if pin_to_bottom && ui.available_height().is_finite() {
            let remaining = ui.available_height() - bar_height - FOOTER_H;
            ui.add_space((remaining - ui.spacing().item_spacing.y - 1.0).max(0.0));
        } else {
            ui.add_space(6.0);
        }

        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), bar_height), Sense::hover());
        let gap = 2.5_f32.min(rect.width() / SLOT_COUNT as f32 * 0.4);
        let width = (rect.width() - (SLOT_COUNT - 1) as f32 * gap) / SLOT_COUNT as f32;
        let step = width + gap;
        for idx in 0..SLOT_COUNT {
            let tile = Rect::from_min_size(
                pos2(rect.left() + idx as f32 * step, rect.top()),
                vec2(width, bar_height),
            );
            let mut state = Grid::Unknown;
            let mut hovered = false;
            if let Some(slot) = slots.get(idx) {
                if slot.sample_count > 0 {
                    state = slot.state;
                }
                let label = if slot.sample_count == 0 {
                    "无采样"
                } else {
                    match state {
                        Grid::Online => "正常",
                        Grid::Offline => "中断",
                        Grid::Unknown => "状态未知",
                    }
                };
                let response =
                    ui.interact(tile, ui.id().with(("uptime-slot", idx)), Sense::hover());
                hovered = response.hovered();
                if hovered {
                    response.on_hover_text_at_pointer(format!(
                        "{} – {}\n{label} · {} 次采样",
                        local_time(slot.start_epoch, "%m-%d %H:%M"),
                        local_time(slot.end_epoch, "%m-%d %H:%M"),
                        slot.sample_count
                    ));
                }
            }
            let color = grid_color(palette, state);
            let fill = if state == Grid::Unknown {
                palette.bg_elevated
            } else if hovered {
                ThemePalette::blend(color, Color32::WHITE, 0.16)
            } else {
                color
            };
            ui.painter().rect_filled(tile, CornerRadius::same(3), fill);
        }

        let start = slots.first().map_or_else(
            || "—".into(),
            |slot| local_time(slot.start_epoch, "%m-%d %H:%M"),
        );
        let end = slots.iter().take(SLOT_COUNT).next_back().map_or_else(
            || "—".into(),
            |slot| local_time(slot.end_epoch, "%m-%d %H:%M"),
        );
        let (footer, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_H), Sense::hover());
        let footer_painter = ui.painter();
        footer_painter.text(
            pos2(footer.left(), footer.center().y),
            Align2::LEFT_CENTER,
            start,
            theme::mono_font(11.0),
            palette.text_secondary,
        );
        footer_painter.text(
            pos2(footer.right(), footer.center().y),
            Align2::RIGHT_CENTER,
            end,
            theme::mono_font(11.0),
            palette.text_secondary,
        );
    });
}

fn uptime_header(ui: &mut Ui, palette: &ThemePalette, title: Option<&str>) {
    let legend = [
        ("正常", palette.accent_ok),
        ("中断", palette.accent_danger),
        ("无采样", palette.text_muted),
    ];
    let draw_legend = |ui: &mut Ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (label, color) in legend.into_iter().rev() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(theme::body_text(label, 11.5, palette.text_secondary));
                    solid_dot(ui, 3.5, color);
                });
            }
        });
    };
    if let Some(title) = title {
        let text_width = ui
            .painter()
            .layout_no_wrap(
                title.to_owned(),
                theme::heading_font(15.0),
                palette.text_primary,
            )
            .size()
            .x;
        let legend_width = legend
            .iter()
            .map(|(label, _)| {
                ui.painter()
                    .layout_no_wrap(
                        (*label).to_owned(),
                        theme::body_font(11.5),
                        palette.text_secondary,
                    )
                    .size()
                    .x
                    + 11.0
            })
            .sum::<f32>()
            + 16.0;
        if text_width + ui.spacing().item_spacing.x + legend_width <= ui.available_width() {
            ui.horizontal(|ui| {
                ui.label(heading(title, 15.0, palette.text_primary));
                draw_legend(ui);
            });
            return;
        }
        ui.label(heading(title, 15.0, palette.text_primary));
    }
    draw_legend(ui);
}

pub fn event_table<'a>(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    records: impl Iterator<Item = &'a EventRecord>,
) {
    ui.push_id(id_salt, |ui| {
        const COLUMN_GAP: f32 = 4.0;
        const ROW_PADDING: i8 = 6;

        let avail_w = ui.available_width();
        let time_w = (avail_w * 0.24).clamp(76.0, 96.0);
        let event_w = (avail_w * 0.23).clamp(78.0, 100.0);
        let detail_w = (avail_w - time_w - event_w - 20.0).max(110.0);
        let inner_w = (avail_w - 20.0).max(0.0);
        let [time_w, event_w, detail_w] = if time_w + event_w + detail_w > inner_w {
            // Keep both fixed columns readable and give the remaining space to wrapped details.
            let time_w = time_w.min(inner_w * 0.38);
            let event_w = event_w.min(inner_w * 0.43);
            [time_w, event_w, inner_w - time_w - event_w]
        } else {
            [time_w, event_w, detail_w]
        };

        ui.spacing_mut().item_spacing.y = 0.0;
        Frame::new()
            .inner_margin(Margin::symmetric(ROW_PADDING, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                    for (label, width) in [("时间", time_w), ("事件", event_w), ("详情", detail_w)]
                    {
                        event_column(ui, width, |ui| {
                            ui.label(theme::body_text(label, 11.5, palette.text_muted));
                        });
                    }
                });
            });
        row_divider(ui, palette.border_hairline);

        let mut records = records.peekable();
        if records.peek().is_none() {
            ui.add_space(7.0);
            ui.label(theme::body_text("暂无事件", 12.0, palette.text_muted));
        }
        while let Some(event) = records.next() {
            let (color, is_danger_row) = event_color(palette, event);
            let fill = if is_danger_row {
                palette.danger_row_bg()
            } else {
                Color32::TRANSPARENT
            };
            Frame::new()
                .fill(fill)
                .inner_margin(Margin::symmetric(ROW_PADDING, 7))
                .corner_radius(CornerRadius::same(4))
                .show(ui, |ui| {
                    ui.set_min_width((avail_w - 2.0 * f32::from(ROW_PADDING)).max(0.0));
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                        event_column(ui, time_w, |ui| {
                            let time = if event.time_local.trim().is_empty() {
                                local_time(event.ts_epoch, "%Y-%m-%d\n%H:%M:%S")
                            } else {
                                event.time_local.trim().replacen(' ', "\n", 1)
                            };
                            ui.add(
                                egui::Label::new(mono(time, 11.0, palette.text_secondary)).extend(),
                            );
                        });
                        event_column(ui, event_w, |ui| {
                            ui.scope(|ui| {
                                semantic_pill(ui, palette, &short_event_label(event), color, false);
                            })
                            .response
                            .on_hover_text(&event.title);
                        });
                        event_column(ui, detail_w, |ui| {
                            let detail_text = format_event_detail(event);
                            ui.add(
                                egui::Label::new(theme::body_text(
                                    detail_text,
                                    12.0,
                                    palette.text_primary,
                                ))
                                .wrap(),
                            );
                        });
                    });
                });
            if records.peek().is_some() {
                row_divider(ui, ThemePalette::with_alpha(palette.border_hairline, 0.65));
            }
        }
    });
}

fn event_column(ui: &mut Ui, width: f32, add_contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        add_contents(ui);
    });
}

fn row_divider(ui: &mut Ui, color: Color32) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 1.0));
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0_f32, color));
}

fn event_color(palette: &ThemePalette, event: &EventRecord) -> (Color32, bool) {
    match event.kind.as_str() {
        "outage" => (palette.accent_danger, true),
        "recovery" => (palette.accent_ok, false),
        "shutdown" | "low_battery" => (palette.accent_danger, true),
        _ if event.level.eq_ignore_ascii_case("error") => (palette.accent_danger, true),
        _ if event.kind == "offline"
            || event.level.eq_ignore_ascii_case("warn")
            || event.level.eq_ignore_ascii_case("warning") =>
        {
            (palette.accent_warn, false)
        }
        _ => (palette.accent_output, false),
    }
}

fn format_event_detail(event: &EventRecord) -> String {
    let raw = if event.body.trim().is_empty() {
        event.title.trim().to_owned()
    } else {
        event
            .body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    normalize_event_detail(&raw)
}

fn normalize_event_detail(text: &str) -> String {
    let mut normalized = text
        .replace("预计可支撑：", "预计续航 ")
        .replace("预计可支撑:", "预计续航 ")
        .replace("预计可支撑 :", "预计续航 ")
        .replace("预计可支撑 ：", "预计续航 ")
        .replace(" ：", "：")
        .replace(" :", ":");
    while normalized.contains("  ") {
        normalized = normalized.replace("  ", " ");
    }
    normalized.trim().to_owned()
}

fn short_event_label(event: &EventRecord) -> String {
    match event.kind.as_str() {
        "outage" => "停电".into(),
        "recovery" => "市电恢复".into(),
        "low_battery" => "低电量".into(),
        "shutdown" => "自动关机".into(),
        "offline" => "设备离线".into(),
        "startup" => "监控启动".into(),
        "digest" => "运行摘要".into(),
        "test" => "测试通知".into(),
        _ => {
            let title = event
                .title
                .trim_start_matches(|ch: char| !ch.is_alphanumeric());
            let label = title
                .split(['\n', '：', ':', '·'])
                .next()
                .unwrap_or_default()
                .trim();
            if label.is_empty() || label.chars().count() > 5 {
                "事件".into()
            } else {
                label.into()
            }
        }
    }
}

pub fn history_chart(ui: &mut Ui, palette: &ThemePalette, points: &[HistoryPoint]) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 232.0), Sense::hover());
    let axis = Rect::from_min_max(rect.min + vec2(42.0, 9.0), rect.max - vec2(22.0, 23.0));
    let painter = ui.painter();
    for index in 0..=4 {
        let y = axis.bottom() - axis.height() * index as f32 / 4.0;
        painter.hline(axis.x_range(), y, Stroke::new(1.0_f32, palette.gridline()));
        painter.text(
            pos2(axis.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{}%", index * 25),
            theme::mono_font(10.5),
            palette.text_muted,
        );
    }

    let mut points = points.iter().filter(|point| point.ts_epoch.is_finite());
    let Some(first) = points.clone().next() else {
        painter.text(
            axis.center(),
            Align2::CENTER_CENTER,
            "暂无历史采样",
            theme::body_font(14.0),
            palette.text_muted,
        );
        return;
    };
    let (start, end) = points
        .clone()
        .fold((first.ts_epoch, first.ts_epoch), |(start, end), point| {
            (start.min(point.ts_epoch), end.max(point.ts_epoch))
        });
    let span = end - start;
    let peak = points
        .clone()
        .filter_map(|point| valid_load(point.out_w))
        .reduce(f64::max);
    let scale = peak.unwrap_or(0.0).max(1.0);
    let position = |epoch: f64, ratio: f64| {
        let fraction = if span > 0.0 {
            (epoch - start) / span
        } else {
            0.5
        };
        pos2(
            axis.left() + axis.width() * fraction as f32,
            axis.bottom() - axis.height() * ratio.clamp(0.0, 1.0) as f32,
        )
    };

    let tick_count: i32 = if span == 0.0 {
        1
    } else if axis.width() < 310.0 {
        3
    } else {
        5
    };
    let tick_format = if span >= 86_400.0 {
        "%m-%d %H:%M"
    } else {
        "%H:%M"
    };
    for index in 0..tick_count {
        let fraction = f64::from(index) / f64::from((tick_count - 1).max(1));
        let epoch = start + span * fraction;
        let x = position(epoch, 0.0).x;
        painter.vline(x, axis.y_range(), Stroke::new(1.0_f32, palette.gridline()));
        painter.text(
            pos2(x, axis.bottom() + 7.0),
            Align2::CENTER_TOP,
            local_time(epoch, tick_format),
            theme::mono_font(10.5),
            palette.text_muted,
        );
    }

    let painter = painter.with_clip_rect(axis.expand(1.0));
    let load_position = |point: &HistoryPoint| {
        valid_load(point.out_w).map(|watts| position(point.ts_epoch, 0.45 * (watts / scale)))
    };
    let soc_position = |point: &HistoryPoint| {
        point
            .soc
            .filter(|soc| soc.is_finite())
            .map(|soc| position(point.ts_epoch, soc / 100.0))
    };
    let mut mesh = Mesh::default();
    let fill =
        ThemePalette::with_alpha(palette.accent_ok, if palette.is_dark { 0.25 } else { 0.11 });
    let mut previous = None;
    for point in points.clone().map(load_position) {
        if let (Some(a), Some(b)) = (previous, point) {
            add_history_area(&mut mesh, a, b, axis.bottom(), fill);
        }
        previous = point;
    }
    if !mesh.indices.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
    draw_history_series(
        &painter,
        points.clone().map(load_position),
        palette.accent_ok,
    );
    draw_history_series(
        &painter,
        points.clone().map(soc_position),
        palette.accent_output,
    );

    let hovered = response
        .hover_pos()
        .filter(|pointer| axis.contains(*pointer))
        .and_then(|pointer| {
            let target = start + span * f64::from((pointer.x - axis.left()) / axis.width());
            points.clone().min_by(|a, b| {
                (a.ts_epoch - target)
                    .abs()
                    .total_cmp(&(b.ts_epoch - target).abs())
            })
        });
    if let Some(point) = hovered {
        let x = position(point.ts_epoch, 0.0).x;
        painter.vline(x, axis.y_range(), Stroke::new(1.0_f32, palette.text_muted));
        for (pos, color) in [
            (soc_position(point), palette.accent_output),
            (load_position(point), palette.accent_ok),
        ] {
            if let Some(pos) = pos {
                painter.circle_filled(pos, 3.0, color);
            }
        }
        response.on_hover_ui_at_pointer(|ui| {
            ui.label(mono(
                local_time(point.ts_epoch, "%Y-%m-%d %H:%M:%S"),
                11.0,
                palette.text_secondary,
            ));
            history_reading(
                ui,
                palette,
                "电量",
                value(point.soc, 1, "%"),
                palette.accent_output,
            );
            history_reading(
                ui,
                palette,
                "负载",
                value(valid_load(point.out_w), 1, " W"),
                palette.accent_ok,
            );
        });
    }

    if let Some(current) = hovered.or_else(|| points.next_back()) {
        let (soc_label, load_label) = if hovered.is_some() {
            ("电量", "负载")
        } else {
            ("末次电量", "末次负载")
        };
        ui.horizontal_wrapped(|ui| {
            history_reading(
                ui,
                palette,
                soc_label,
                value(current.soc, 1, "%"),
                palette.accent_output,
            );
            ui.add_space(6.0);
            ui.label(theme::body_text("·", 12.0, palette.text_muted));
            ui.add_space(6.0);
            history_reading(
                ui,
                palette,
                load_label,
                value(valid_load(current.out_w), 1, " W"),
                palette.accent_ok,
            );
            ui.add_space(6.0);
            ui.label(theme::body_text("·", 12.0, palette.text_muted));
            ui.add_space(6.0);
            ui.label(theme::body_text("图中峰值", 11.5, palette.text_secondary));
            ui.label(kpi(value(peak, 1, " W"), 12.0, palette.text_primary));
        });
    }
}

fn valid_load(load: Option<f64>) -> Option<f64> {
    load.filter(|watts| watts.is_finite() && *watts >= 0.0)
}

fn history_reading(
    ui: &mut Ui,
    palette: &ThemePalette,
    label: &str,
    reading: String,
    color: Color32,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        solid_dot(ui, 3.5, color);
        ui.label(theme::body_text(label, 11.5, palette.text_secondary));
        ui.label(kpi(reading, 12.0, palette.pill_fg(color)));
    });
}

fn add_history_area(mesh: &mut Mesh, a: Pos2, b: Pos2, bottom: f32, fill: Color32) {
    let index = mesh.vertices.len() as u32;
    mesh.colored_vertex(a, fill);
    mesh.colored_vertex(b, fill);
    mesh.colored_vertex(pos2(b.x, bottom), Color32::TRANSPARENT);
    mesh.colored_vertex(pos2(a.x, bottom), Color32::TRANSPARENT);
    mesh.add_triangle(index, index + 1, index + 2);
    mesh.add_triangle(index, index + 2, index + 3);
}

fn draw_history_series(
    painter: &Painter,
    points: impl Iterator<Item = Option<Pos2>>,
    color: Color32,
) {
    let mut run = Vec::new();
    for point in points.chain(std::iter::once(None)) {
        if let Some(point) = point {
            run.push(point);
        } else if run.len() > 1 {
            painter.add(Shape::line(
                std::mem::take(&mut run),
                Stroke::new(1.6_f32, color),
            ));
        } else if let Some(point) = run.pop() {
            painter.circle_filled(point, 2.0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_readings_and_missing_values() {
        assert_eq!(value(Some(12.375), 2, " W"), "12.38 W");
        assert_eq!(value(Some(50.0), 0, "%"), "50%");
        assert_eq!(value(None, 1, "%"), "—");
        assert_eq!(value(Some(f64::NAN), 1, "%"), "—");
        assert_eq!(value(Some(f64::INFINITY), 1, "%"), "—");
    }

    #[test]
    fn formats_epoch_in_local_timezone() {
        let epoch = 1_765_000_000.0;
        let expected = DateTime::<Utc>::from_timestamp(epoch as i64, 0)
            .unwrap()
            .with_timezone(&Local)
            .format("%m-%d %H:%M")
            .to_string();
        assert_eq!(local_time(epoch, "%m-%d %H:%M"), expected);
        assert_eq!(local_time(f64::NAN, "%H:%M"), "—");
        assert_eq!(local_time(f64::MAX, "%H:%M"), "—");
    }

    #[test]
    fn formats_active_shutdown_deadlines() {
        let mut shutdown = ShutdownStatus {
            armed: false,
            dry_run: true,
            active_deadline_epoch: Some(121.1),
            grace_seconds: 120,
            cancel_available: true,
            last_error: None,
        };
        assert_eq!(active_deadline(&shutdown, 60.0), Some(121.1));
        assert_eq!(active_deadline(&shutdown, 121.1), None);
        assert_eq!(active_deadline(&shutdown, f64::NAN), None);
        shutdown.active_deadline_epoch = Some(f64::INFINITY);
        assert_eq!(active_deadline(&shutdown, 60.0), None);
        shutdown.active_deadline_epoch = None;
        assert_eq!(active_deadline(&shutdown, 60.0), None);
        assert_eq!(countdown(121.1, 60.0), "01:02");
        assert_eq!(countdown(60.0, 121.1), "00:00");
        assert_eq!(countdown(3_661.0, 0.0), "61:01");
    }

    #[test]
    fn uses_palette_colors_for_grid_states() {
        let palette = &ThemePalette::DARK;
        assert_eq!(grid_color(palette, Grid::Online), palette.accent_ok);
        assert_eq!(grid_color(palette, Grid::Offline), palette.accent_danger);
        assert_eq!(grid_color(palette, Grid::Unknown), palette.text_muted);
    }

    #[test]
    fn normalizes_event_badges() {
        let mut event = EventRecord {
            id: 1,
            ts_epoch: 0.0,
            time_local: String::new(),
            device_id: String::new(),
            kind: String::new(),
            level: String::new(),
            title: "⚡ 特别长的事件标题".into(),
            body: String::new(),
        };
        for (kind, expected) in [
            ("outage", "停电"),
            ("recovery", "市电恢复"),
            ("low_battery", "低电量"),
            ("shutdown", "自动关机"),
            ("offline", "设备离线"),
            ("unknown", "事件"),
        ] {
            event.kind = kind.into();
            assert_eq!(short_event_label(&event), expected);
        }
        event.title = "⚠️ 负载异常：请检查设备".into();
        assert_eq!(short_event_label(&event), "负载异常");
        event.title = "⚡".into();
        assert_eq!(short_event_label(&event), "事件");
        assert_eq!(
            normalize_event_detail("剩余电量：88% · 预计可支撑：1h34m"),
            "剩余电量：88% · 预计续航 1h34m"
        );
        assert_eq!(
            normalize_event_detail("剩余电量 : 88% · 预计可支撑 : 1h34m"),
            "剩余电量: 88% · 预计续航 1h34m"
        );
    }
}
