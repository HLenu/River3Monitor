use chrono::{DateTime, Local, Utc};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin,
    Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};
use river3_core::grid::Grid;
use river3_ipc::{DaemonStatus, HistoryPoint, ShutdownStatus, UptimeSlot};

use crate::theme::Palette;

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
        .filter(|deadline| deadline.is_finite() && *deadline > now)
}

pub fn countdown(deadline: f64, now: f64) -> String {
    let seconds = (deadline - now).ceil().max(0.0) as u64;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

pub fn grid_color(palette: &Palette, grid: Grid) -> Color32 {
    match grid {
        Grid::Online => palette.green,
        Grid::Offline => palette.red,
        Grid::Unknown => palette.text_muted,
    }
}

pub fn card(palette: &Palette) -> Frame {
    Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(15))
}

pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).monospace().size(size).color(color)
}

pub fn badge(ui: &mut Ui, palette: &Palette, text: &str, color: Color32) {
    Frame::new()
        .fill(palette.badge_bg)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color));
        });
}

pub fn shutdown_banner(
    ui: &mut Ui,
    palette: &Palette,
    shutdown: &ShutdownStatus,
    now_epoch: f64,
    cancelling: bool,
    on_cancel: impl FnOnce(),
) {
    let Some(deadline) = active_deadline(shutdown, now_epoch) else {
        return;
    };
    Frame::new()
        .fill(palette.alert_bg)
        .stroke(Stroke::new(1.0_f32, palette.alert_border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(15, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(mono(
                    countdown(deadline, now_epoch),
                    36.0,
                    palette.alert_title,
                ));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(if shutdown.dry_run {
                            "关机演练"
                        } else {
                            "即将自动关机"
                        })
                        .strong()
                        .size(17.0)
                        .color(palette.alert_title),
                    );
                    let detail = shutdown
                        .last_error
                        .as_deref()
                        .unwrap_or("请保存正在进行的工作");
                    ui.label(RichText::new(detail).color(palette.alert_sub));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if cancelling {
                        "取消中…"
                    } else {
                        "取消关机"
                    };
                    let button = egui::Button::new(
                        RichText::new(label).strong().color(palette.alert_btn_fg),
                    )
                    .fill(palette.alert_btn_bg)
                    .min_size(vec2(94.0, 31.0));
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

pub fn status_strip(
    ui: &mut Ui,
    palette: &Palette,
    status: &DaemonStatus,
    daemon_connected: bool,
    now_epoch: f64,
) {
    let snapshot = &status.primary;
    let grid = if daemon_connected {
        snapshot.grid
    } else {
        Grid::Unknown
    };
    let (channel_status, channel_color) = if !daemon_connected {
        ("守护已断开", palette.red)
    } else if snapshot.offline {
        ("设备离线", palette.red)
    } else if !snapshot.fresh {
        ("等待新采样", palette.amber)
    } else {
        ("监控中", palette.green)
    };
    let sampled = snapshot.sample_at_ms.is_some();
    let age = if sampled && snapshot.ts_epoch.is_finite() {
        format!(
            "{:.0} 秒前",
            (now_epoch - snapshot.ts_epoch).max(0.0).floor()
        )
    } else {
        "等待采样".into()
    };
    let sample_time = if !sampled {
        "—".into()
    } else if snapshot.updated_local.is_empty() {
        local_time(snapshot.ts_epoch, "%H:%M:%S")
    } else {
        snapshot.updated_local.clone()
    };
    let source = if status.active_source.is_empty() {
        snapshot.source.label().to_string()
    } else {
        status.active_source.clone()
    };
    let detail = [
        (
            "市电状态",
            grid.zh_text().into(),
            grid_color(palette, grid),
            if grid == Grid::Offline {
                "电池供电".into()
            } else {
                "市电监测".into()
            },
        ),
        (
            "监控通道与状态",
            source,
            palette.text_primary,
            channel_status.into(),
        ),
        ("最后采样与时效", sample_time, palette.text_primary, age),
    ];
    let colors = [
        palette.text_secondary,
        channel_color,
        if daemon_connected && snapshot.fresh && !snapshot.offline {
            palette.text_muted
        } else {
            palette.amber
        },
    ];

    card(palette).show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
        let painter = ui.painter();
        let column = rect.width() / 3.0;
        for (idx, (label, reading, color, sub)) in detail.into_iter().enumerate() {
            let x = rect.left() + idx as f32 * column;
            let left = x + if idx == 0 { 0.0 } else { 14.0 };
            if idx != 0 {
                painter.vline(x, rect.y_range(), Stroke::new(1.0_f32, palette.divider));
            }
            let clip = Rect::from_min_max(
                pos2(left, rect.top()),
                pos2(x + column - 4.0, rect.bottom()),
            );
            let painter = painter.with_clip_rect(clip);
            painter.text(
                pos2(left, rect.top()),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(12.0),
                palette.text_muted,
            );
            let font = if idx == 0 {
                FontId::proportional(19.0)
            } else {
                FontId::monospace(17.0)
            };
            painter.text(
                pos2(left, rect.top() + 19.0),
                Align2::LEFT_TOP,
                reading,
                font,
                color,
            );
            painter.text(
                pos2(left, rect.bottom()),
                Align2::LEFT_BOTTOM,
                sub,
                FontId::proportional(12.0),
                colors[idx],
            );
        }
    });
}

pub fn battery_bar_40(ui: &mut Ui, palette: &Palette, soc: Option<f64>, offline: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 35.0), Sense::hover());
    let painter = ui.painter();
    let active = soc
        .filter(|soc| soc.is_finite())
        .map_or(0, |soc| (soc.clamp(0.0, 100.0) * 0.4).round() as usize);
    let fill = if offline {
        palette.text_muted
    } else if soc.is_some_and(|n| n <= 20.0) {
        palette.red
    } else {
        palette.green
    };
    let slot = rect.width() / 40.0;
    for idx in 0..40 {
        let left = rect.left() + idx as f32 * slot;
        let segment =
            Rect::from_min_size(pos2(left, rect.top()), vec2((slot - 2.0).max(1.0), 15.0));
        painter.rect_filled(
            segment,
            CornerRadius::same(1),
            if idx < active { fill } else { palette.gridline },
        );
    }
    for (idx, label) in ["0%", "25", "50", "75", "100%"].into_iter().enumerate() {
        let align = match idx {
            0 => Align2::LEFT_BOTTOM,
            4 => Align2::RIGHT_BOTTOM,
            _ => Align2::CENTER_BOTTOM,
        };
        painter.text(
            pos2(rect.left() + rect.width() * idx as f32 / 4.0, rect.bottom()),
            align,
            label,
            FontId::monospace(11.0),
            palette.text_muted,
        );
    }
}

struct Plot {
    rect: Rect,
    first: f64,
    last: f64,
}

impl Plot {
    fn new(rect: Rect, points: &[HistoryPoint]) -> Self {
        let first = points.first().map_or(0.0, |p| p.ts_epoch);
        let last = points.last().map_or(first, |p| p.ts_epoch).max(first);
        Self { rect, first, last }
    }

    fn fraction_x(&self, ts_epoch: f64) -> f32 {
        if self.last > self.first {
            ((ts_epoch - self.first) / (self.last - self.first)).clamp(0.0, 1.0) as f32
        } else {
            0.5
        }
    }

    fn position(&self, ts_epoch: f64, fraction_y: f64) -> Pos2 {
        self.rect.lerp_inside(vec2(
            self.fraction_x(ts_epoch),
            1.0 - fraction_y.clamp(0.0, 1.0) as f32,
        ))
    }

    fn draw_x_axis(&self, painter: &Painter, palette: &Palette) {
        let count = if self.last > self.first { 5 } else { 1 };
        for index in 0..count {
            let fraction = if count == 1 { 0.5 } else { index as f32 / 4.0 };
            let x = self.rect.left() + fraction * self.rect.width();
            painter.vline(
                x,
                self.rect.y_range(),
                Stroke::new(1.0_f32, palette.gridline),
            );
            let time = self.first + (self.last - self.first) * f64::from(fraction);
            painter.text(
                pos2(x, self.rect.bottom() + 6.0),
                Align2::CENTER_TOP,
                local_time(time, "%H:%M"),
                FontId::monospace(11.0),
                palette.text_muted,
            );
        }
    }
}

fn draw_series(
    painter: &Painter,
    points: &[HistoryPoint],
    position: impl Fn(&HistoryPoint) -> Option<Pos2>,
    stroke: Stroke,
) {
    let mut segment = Vec::new();
    for next in points.iter().map(position).chain(std::iter::once(None)) {
        if let Some(next) = next {
            segment.push(next);
        } else if segment.len() == 1 {
            painter.circle_filled(segment[0], stroke.width, stroke.color);
            segment.clear();
        } else if !segment.is_empty() {
            painter.add(Shape::line(std::mem::take(&mut segment), stroke));
        }
    }
}

fn nice_step(peak: f64) -> f64 {
    let raw = peak.max(1.0) / 4.0;
    let magnitude = 10.0_f64.powf(raw.log10().floor());
    let scaled = raw / magnitude;
    [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|step| *step >= scaled)
        .unwrap_or(10.0)
        * magnitude
}

pub fn power_trend_chart(
    ui: &mut Ui,
    palette: &Palette,
    points: &[HistoryPoint],
    selected_idx: &mut Option<usize>,
    offline: bool,
    last_updated: &str,
) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 179.0), Sense::click());
    let axis = Rect::from_min_max(rect.min + vec2(47.0, 8.0), rect.max - vec2(21.0, 25.0));
    let plot = Plot::new(axis, points);
    let painter = ui.painter();
    if points.is_empty() {
        painter.text(
            axis.center(),
            Align2::CENTER_CENTER,
            "暂无功率采样",
            FontId::proportional(14.0),
            palette.text_muted,
        );
        return;
    }

    let peak = points
        .iter()
        .flat_map(|point| [point.in_w, point.out_w])
        .flatten()
        .filter(|w| w.is_finite())
        .fold(0.0_f64, f64::max);
    let step = nice_step(peak);
    let ticks = (peak / step).ceil().clamp(1.0, 5.0) as usize;
    let top = ticks as f64 * step;
    for tick in 0..=ticks {
        let watts = tick as f64 * step;
        let y = axis.bottom() - (watts / top) as f32 * axis.height();
        painter.hline(axis.x_range(), y, Stroke::new(1.0_f32, palette.gridline));
        let label = format!("{watts:.2}");
        painter.text(
            pos2(axis.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            label.trim_end_matches('0').trim_end_matches('.'),
            FontId::monospace(11.0),
            palette.text_muted,
        );
    }
    plot.draw_x_axis(painter, palette);

    let paint = painter.with_clip_rect(axis.expand(1.0));
    let color = |hue: Color32| {
        if offline {
            hue.gamma_multiply(0.55)
        } else {
            hue
        }
    };
    draw_series(
        &paint,
        points,
        |point| {
            point
                .in_w
                .filter(|w| w.is_finite())
                .map(|w| plot.position(point.ts_epoch, w / top))
        },
        Stroke::new(1.6_f32, color(palette.blue)),
    );
    draw_series(
        &paint,
        points,
        |point| {
            point
                .out_w
                .filter(|w| w.is_finite())
                .map(|w| plot.position(point.ts_epoch, w / top))
        },
        Stroke::new(1.6_f32, color(palette.green)),
    );

    let mut index = selected_idx
        .unwrap_or(points.len() - 1)
        .min(points.len() - 1);
    if response.clicked() {
        response.request_focus();
    }
    let follow_pointer = !response.has_focus()
        || response.clicked()
        || ui.input(|input| input.pointer.delta() != egui::Vec2::ZERO);
    if let Some(pos) = response
        .hover_pos()
        .filter(|p| follow_pointer && axis.contains(*p))
    {
        let nearest = points.iter().enumerate().min_by(|(_, a), (_, b)| {
            let distance =
                |point: &HistoryPoint| (plot.position(point.ts_epoch, 0.0).x - pos.x).abs();
            distance(a).total_cmp(&distance(b))
        });
        if let Some((nearest, _)) = nearest {
            index = nearest;
            *selected_idx = Some(index);
        }
    }
    if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            );
        });
        let (left, right) = ui.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, Key::ArrowLeft),
                input.consume_key(egui::Modifiers::NONE, Key::ArrowRight),
            )
        });
        if left || right {
            index = if left {
                index.saturating_sub(1)
            } else {
                (index + 1).min(points.len() - 1)
            };
            *selected_idx = Some(index);
        }
    }

    let point = &points[index];
    if selected_idx.is_some() {
        let x = plot.position(point.ts_epoch, 0.0).x;
        painter.vline(x, axis.y_range(), Stroke::new(1.0_f32, palette.text_muted));
        for (watts, hue) in [(point.in_w, palette.blue), (point.out_w, palette.green)] {
            if let Some(watts) = watts.filter(|w| w.is_finite()) {
                painter.circle_filled(plot.position(point.ts_epoch, watts / top), 3.2, hue);
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(mono(
            local_time(point.ts_epoch, "%H:%M:%S"),
            12.0,
            palette.text_secondary,
        ));
        ui.label(mono(
            format!("↓ {}", value(point.in_w, 1, " W")),
            12.0,
            palette.blue,
        ));
        ui.label(mono(
            format!("↑ {}", value(point.out_w, 1, " W")),
            12.0,
            palette.green,
        ));
        ui.label(
            RichText::new(format!("最近采样 {last_updated}"))
                .size(12.0)
                .color(palette.text_muted),
        );
    });
}

pub fn uptime_timeline_bar(
    ui: &mut Ui,
    palette: &Palette,
    slots: &[UptimeSlot],
    uptime_pct: Option<f64>,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("市电可用率").strong());
        ui.label(mono(value(uptime_pct, 1, "%"), 15.0, palette.green));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new("正常 / 中断 / 无采样")
                    .size(12.0)
                    .color(palette.text_muted),
            );
        });
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
    let step = rect.width() / 48.0;
    for idx in 0..48 {
        let left = rect.left() + idx as f32 * step;
        let tile = Rect::from_min_size(
            pos2(left, rect.top()),
            vec2((step - 2.0).max(1.0), rect.height()),
        );
        let slot = slots.get(idx);
        let state = slot.map_or(Grid::Unknown, |slot| slot.state);
        let fill = if state == Grid::Unknown {
            palette.elevated
        } else {
            grid_color(palette, state)
        };
        ui.painter().rect(
            tile,
            CornerRadius::same(3),
            fill,
            Stroke::new(
                1.0_f32,
                if state == Grid::Unknown {
                    palette.border
                } else {
                    fill
                },
            ),
            StrokeKind::Inside,
        );
        if let Some(slot) = slot {
            let label = if slot.sample_count == 0 {
                "无采样"
            } else {
                state.zh_text()
            };
            ui.interact(tile, ui.id().with(("uptime-slot", idx)), Sense::hover())
                .on_hover_text_at_pointer(format!(
                    "{} – {}\n{label} · {} 次采样",
                    local_time(slot.start_epoch, "%m-%d %H:%M"),
                    local_time(slot.end_epoch, "%m-%d %H:%M"),
                    slot.sample_count
                ));
        }
    }
    if let Some((first, last)) = slots.first().zip(slots.last()) {
        ui.horizontal(|ui| {
            ui.label(mono(
                local_time(first.start_epoch, "%m-%d %H:%M"),
                11.0,
                palette.text_muted,
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(mono(
                    local_time(last.end_epoch, "%m-%d %H:%M"),
                    11.0,
                    palette.text_muted,
                ));
            });
        });
    }
}

pub fn history_chart(ui: &mut Ui, palette: &Palette, points: &[HistoryPoint]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 232.0), Sense::hover());
    let axis = Rect::from_min_max(rect.min + vec2(42.0, 9.0), rect.max - vec2(22.0, 23.0));
    let plot = Plot::new(axis, points);
    let painter = ui.painter();
    for (index, text) in ["0%", "25", "50", "75", "100%"].into_iter().enumerate() {
        let y = axis.bottom() - axis.height() * index as f32 / 4.0;
        painter.hline(axis.x_range(), y, Stroke::new(1.0_f32, palette.gridline));
        painter.text(
            pos2(axis.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            text,
            FontId::monospace(11.0),
            palette.text_muted,
        );
    }
    if points.is_empty() {
        painter.text(
            axis.center(),
            Align2::CENTER_CENTER,
            "暂无历史采样",
            FontId::proportional(14.0),
            palette.text_muted,
        );
        return;
    }
    plot.draw_x_axis(painter, palette);
    let painter = painter.with_clip_rect(axis.expand(1.0));
    let peak = points
        .iter()
        .filter_map(|point| point.out_w)
        .filter(|w| w.is_finite() && *w >= 0.0)
        .reduce(f64::max);
    let scale = peak.unwrap_or(0.0).max(1.0);
    for window in points.windows(2) {
        let [previous, current] = window else {
            continue;
        };
        if let (Some(a), Some(b)) = (previous.out_w, current.out_w) {
            if a.is_finite() && b.is_finite() {
                let a = plot.position(previous.ts_epoch, 0.45 * a / scale);
                let b = plot.position(current.ts_epoch, 0.45 * b / scale);
                painter.add(Shape::convex_polygon(
                    vec![a, b, pos2(b.x, axis.bottom()), pos2(a.x, axis.bottom())],
                    palette.green.gamma_multiply(0.20),
                    Stroke::NONE,
                ));
            }
        }
    }
    draw_series(
        &painter,
        points,
        |point| {
            point
                .out_w
                .filter(|w| w.is_finite())
                .map(|w| plot.position(point.ts_epoch, 0.45 * w / scale))
        },
        Stroke::new(1.5_f32, palette.green),
    );
    draw_series(
        &painter,
        points,
        |point| {
            point
                .soc
                .filter(|n| n.is_finite())
                .map(|n| plot.position(point.ts_epoch, n / 100.0))
        },
        Stroke::new(1.6_f32, palette.blue),
    );
    if let Some(current) = points.last() {
        ui.horizontal_wrapped(|ui| {
            ui.label(mono(
                format!("末次电量 {}", value(current.soc, 0, "%")),
                12.0,
                palette.blue,
            ));
            ui.label(mono(
                format!("末次负载 {}", value(current.out_w, 1, " W")),
                12.0,
                palette.green,
            ));
            ui.label(mono(
                format!("图中峰值 {}", value(peak, 1, " W")),
                12.0,
                palette.text_secondary,
            ));
        });
    }
}
