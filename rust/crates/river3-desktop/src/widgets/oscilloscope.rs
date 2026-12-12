use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, Key, Layout, Mesh, Painter, Pos2, Rect, Response,
    Sense, Shape, Stroke, Ui, UiBuilder,
};
use river3_ipc::HistoryPoint;

use crate::theme::{body_font, heading_text, kpi_font, mono_font, ThemePalette, CARD_PADDING};

#[allow(clippy::too_many_arguments)]
pub fn show_oscilloscope_card(
    ui: &mut Ui,
    palette: &ThemePalette,
    points: &[HistoryPoint],
    selected_idx: &mut Option<usize>,
    trend_window: usize,
    windows: &[(&str, f64)],
    stale: bool,
    live_in_w: Option<f64>,
    live_out_w: Option<f64>,
    last_updated: &str,
    card_height: f32,
) -> Option<usize> {
    let frame = super::card(palette);
    let inner_h =
        card_height.max(240.0 + 2.0 * f32::from(CARD_PADDING)) - frame.total_margin().sum().y;
    frame
        .show(ui, |ui| {
            ui.set_height(inner_h);
            let width = ui.available_width();
            let top_h = 30.0;
            let readout_h = 24.0;
            let header_h = top_h + readout_h;
            let (header, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
            let (plot, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let axis = Rect::from_min_max(plot.min + vec2(48.0, 8.0), plot.max - vec2(12.0, 24.0));
            let chart = Chart::new(axis, points);
            let response = ui.interact(axis, ui.id().with("scope-plot"), Sense::click_and_drag());
            *selected_idx = chart.selection(ui, &response, points, *selected_idx);
            let active = selected_idx.and_then(|i| points.get(i));
            let (input, output, time) =
                readout_values(active, stale, live_in_w, live_out_w, last_updated);
            let top_row = Rect::from_min_size(header.min, vec2(width, top_h));
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(top_row)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            row.label(heading_text(
                "功率示波器 · 实时趋势",
                15.5,
                palette.text_primary,
            ));
            let labels: Vec<_> = windows.iter().map(|&(label, _)| label).collect();
            let clicked = row
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    super::segmented_control(ui, palette, "osc-range", &labels, trend_window)
                })
                .inner;
            let readout =
                Rect::from_min_max(pos2(header.left(), top_row.bottom() + 2.0), header.max);
            draw_readout(ui, readout, palette, [input, output], &time, stale);

            let painter = ui.painter_at(plot);
            chart.grid(&painter, palette, points.is_empty());
            if points.is_empty() {
                painter.text(
                    axis.center(),
                    Align2::CENTER_CENTER,
                    "暂无功率采样",
                    body_font(13.0),
                    palette.text_muted,
                );
                return clicked;
            }
            chart.series(&painter, palette, points, true, !stale);
            chart.series(&painter, palette, points, false, !stale);
            if let Some(p) = active {
                chart.crosshair(&painter, palette, p);
            }
            clicked
        })
        .inner
}

// History is displayed only when the user deliberately inspects a point.
// A cached last point must never stand in for the live channel.
fn readout_values(
    selected: Option<&HistoryPoint>,
    stale: bool,
    input: Option<f64>,
    output: Option<f64>,
    updated: &str,
) -> (Option<f64>, Option<f64>, String) {
    if let Some(point) = selected {
        let time = super::local_time(point.ts_epoch, "%H:%M:%S");
        return (point.in_w, point.out_w, format!("历史 {time}"));
    }
    if stale {
        return (None, None, updated.to_owned());
    }
    (
        input.filter(|x| x.is_finite()),
        output.filter(|x| x.is_finite()),
        updated.to_owned(),
    )
}

fn draw_readout(
    ui: &Ui,
    rect: Rect,
    palette: &ThemePalette,
    readings: [Option<f64>; 2],
    time: &str,
    stale: bool,
) {
    let painter = ui.painter_at(rect);
    let channels = [
        (
            "↓ 输入",
            super::value(readings[0], 1, " W"),
            palette.accent_ok,
        ),
        (
            "↑ 输出",
            super::value(readings[1], 1, " W"),
            palette.accent_output,
        ),
    ];
    let width = |text: &str, font| {
        painter
            .layout_no_wrap(text.to_owned(), font, palette.text_primary)
            .size()
            .x
    };
    let item_gap = 5.0;
    let group_gap = 14.0;
    let sep_gap = 8.0;
    let sep_w = width("·", body_font(12.0));
    let mut natural = width(time, mono_font(11.5)) + sep_w + 2.0 * sep_gap;
    for (idx, (label, watts, _)) in channels.iter().enumerate() {
        if idx > 0 {
            natural += group_gap;
        }
        natural +=
            7.0 + 2.0 * item_gap + width(label, body_font(12.0)) + width(watts, kpi_font(12.5));
    }
    if stale {
        natural += group_gap + 10.0 + width("未更新", body_font(10.5));
    }
    let scale = (rect.width() / natural).clamp(0.0, 1.0);
    if scale == 0.0 {
        return;
    }
    let item_gap = item_gap * scale;
    let group_gap = group_gap * scale;
    let sep_gap = sep_gap * scale;
    let y = rect.center().y;
    let mut x = rect.left();
    for (idx, (label, watts, color)) in channels.into_iter().enumerate() {
        if idx > 0 {
            x += group_gap;
        }
        let radius = 3.5 * scale;
        painter.circle_filled(pos2(x + radius, y), radius, color);
        x += 2.0 * radius + item_gap;
        x = painter
            .text(
                pos2(x, y),
                Align2::LEFT_CENTER,
                label,
                body_font(12.0 * scale),
                palette.text_secondary,
            )
            .right()
            + item_gap;
        x = painter
            .text(
                pos2(x, y),
                Align2::LEFT_CENTER,
                watts.as_str(),
                kpi_font(12.5 * scale),
                palette.text_primary,
            )
            .right();
    }
    x += sep_gap;
    x = painter
        .text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            "·",
            body_font(12.0 * scale),
            palette.text_muted,
        )
        .right()
        + sep_gap;
    x = painter
        .text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            time,
            mono_font(11.5 * scale),
            palette.text_secondary,
        )
        .right()
        + group_gap;
    if stale {
        let font = body_font(10.5 * scale);
        let size = vec2(width("未更新", font.clone()) + 8.0 * scale, 17.0 * scale);
        let pill = Rect::from_min_size(pos2(x, y - size.y * 0.5), size);
        painter.rect_filled(pill, 6.0, palette.pill_bg(palette.accent_warn));
        painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            "未更新",
            font,
            palette.pill_fg(palette.accent_warn),
        );
    }
}

fn nice_half_scale(peak: f64) -> f64 {
    if peak <= 100.0 || !peak.is_finite() {
        return 100.0;
    }
    let base = 10.0_f64.powi(peak.log10().floor() as i32);
    for step in [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0] {
        let tick = step * base;
        if tick >= peak {
            return tick.min(f64::MAX);
        }
    }
    f64::MAX
}

/// Fritsch–Carlson slopes on a run of knots ordered strictly left to right.
pub(crate) fn monotone_spline(
    pts: &[Pos2],
    y_min: f32,
    y_max: f32,
    samples_per_seg: usize,
) -> Vec<Pos2> {
    let Some(&first) = pts.first() else {
        return Vec::new();
    };
    let samples = samples_per_seg.max(1);
    let mut curve = Vec::with_capacity(1 + (pts.len() - 1) * samples);
    curve.push(pos2(first.x, first.y.clamp(y_min, y_max)));
    if pts.len() == 1 {
        return curve;
    }
    let slopes: Vec<_> = pts
        .windows(2)
        .map(|p| (p[1].y - p[0].y) / (p[1].x - p[0].x))
        .collect();
    let mut tangents = Vec::with_capacity(pts.len());
    tangents.push(slopes[0]);
    for pair in slopes.windows(2) {
        tangents.push(if pair[0].signum() == pair[1].signum() {
            (pair[0] + pair[1]) * 0.5
        } else {
            0.0
        });
    }
    tangents.push(slopes[slopes.len() - 1]);
    for (i, &slope) in slopes.iter().enumerate() {
        if slope == 0.0 {
            tangents[i] = 0.0;
            tangents[i + 1] = 0.0;
        } else {
            let norm = (tangents[i] / slope).hypot(tangents[i + 1] / slope);
            if norm > 3.0 {
                tangents[i] *= 3.0 / norm;
                tangents[i + 1] *= 3.0 / norm;
            }
        }
    }
    for (i, pair) in pts.windows(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        let dx = b.x - a.x;
        for j in 1..samples {
            let t = j as f32 / samples as f32;
            let u = 1.0 - t;
            let y = u * u * (1.0 + 2.0 * t) * a.y
                + t * t * (3.0 - 2.0 * t) * b.y
                + dx * t * u * (u * tangents[i] - t * tangents[i + 1]);
            curve.push(pos2(a.x + t * dx, y.clamp(y_min, y_max)));
        }
        curve.push(pos2(b.x, b.y.clamp(y_min, y_max)));
    }
    curve
}

struct Chart {
    axis: Rect,
    start: f64,
    end: f64,
    half_max: f64,
}

impl Chart {
    fn new(axis: Rect, points: &[HistoryPoint]) -> Self {
        let start = points.first().map_or(0.0, |p| p.ts_epoch);
        let end = points.last().map_or(start, |p| p.ts_epoch);
        let peak = points
            .iter()
            .flat_map(|p| [p.in_w, p.out_w])
            .flatten()
            .filter(|v| v.is_finite())
            .fold(0.0, f64::max);
        Self {
            axis,
            start,
            end,
            half_max: nice_half_scale(peak),
        }
    }

    fn x(&self, ts: f64) -> f32 {
        let fraction = if self.end > self.start {
            ((ts - self.start) / (self.end - self.start)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        egui::lerp(self.axis.x_range(), fraction as f32)
    }

    fn sample(&self, p: &HistoryPoint, input: bool) -> Option<Pos2> {
        let watts = (if input { p.in_w } else { p.out_w })?;
        if !watts.is_finite() || !p.ts_epoch.is_finite() {
            return None;
        }
        let edge = if input {
            self.axis.top()
        } else {
            self.axis.bottom()
        };
        let fraction = (watts / self.half_max).clamp(0.0, 1.0) as f32;
        Some(pos2(
            self.x(p.ts_epoch),
            egui::lerp(self.axis.center().y..=edge, fraction),
        ))
    }

    fn selection(
        &self,
        ui: &Ui,
        response: &Response,
        points: &[HistoryPoint],
        previous: Option<usize>,
    ) -> Option<usize> {
        let last = points.len().checked_sub(1)?;
        if response.clicked() {
            response.request_focus();
        }
        let focus = response.has_focus();
        let hover = response.hover_pos().filter(|p| self.axis.contains(*p));
        if !focus && hover.is_none() {
            return None;
        }
        let mut idx = previous.filter(|&i| i <= last);
        if let Some(pos) = hover {
            if !focus
                || idx.is_none()
                || response.clicked()
                || ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO)
            {
                let upper = points
                    .partition_point(|p| self.x(p.ts_epoch) < pos.x)
                    .min(last);
                let lower = upper.saturating_sub(1);
                idx = Some(
                    if (pos.x - self.x(points[lower].ts_epoch)).abs()
                        < (pos.x - self.x(points[upper].ts_epoch)).abs()
                    {
                        lower
                    } else {
                        upper
                    },
                );
            }
        }
        let mut idx = idx.unwrap_or(last);
        if focus {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        ..Default::default()
                    },
                )
            });
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                    idx = idx.saturating_sub(1);
                }
                if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                    idx = (idx + 1).min(last);
                }
            });
        }
        Some(idx)
    }

    fn grid(&self, painter: &Painter, palette: &ThemePalette, empty: bool) {
        let axis = self.axis;
        let center_line = Stroke::new(1.0_f32, palette.zero_axis());
        painter.hline(axis.x_range(), axis.center().y, center_line);
        if empty {
            return;
        }
        let gridline = Stroke::new(1.0_f32, palette.gridline());
        let format = if self.end - self.start > 18.0 * 3600.0 {
            "%m-%d %H:%M"
        } else {
            "%H:%M"
        };
        for i in 0..5 {
            let t = i as f32 * 0.25;
            let y = egui::lerp(axis.y_range(), t);
            if i != 2 {
                painter.hline(axis.x_range(), y, gridline);
            }
            let watts = self.half_max * (1.0 - 2.0 * f64::from(t));
            let unit = if i == 0 || i == 4 { " W" } else { "" };
            painter.text(
                pos2(axis.left() - 8.0, y),
                Align2::RIGHT_CENTER,
                format!("{watts:.0}{unit}"),
                mono_font(10.5),
                palette.text_muted,
            );
            let x = egui::lerp(axis.x_range(), t);
            painter.vline(x, axis.y_range(), gridline);
            // A single timestamp belongs at the rightmost sample, even on the first frame.
            if self.start == self.end && i != 4 {
                continue;
            }
            let ts = self.start + (self.end - self.start) * f64::from(t);
            let align = match i {
                0 => Align2::LEFT_TOP,
                4 => Align2::RIGHT_TOP,
                _ => Align2::CENTER_TOP,
            };
            painter.text(
                pos2(x, axis.bottom() + 5.0),
                align,
                super::local_time(ts, format),
                mono_font(10.5),
                palette.text_muted,
            );
        }
    }

    fn series(
        &self,
        painter: &Painter,
        palette: &ThemePalette,
        points: &[HistoryPoint],
        input: bool,
        live_glow: bool,
    ) {
        let color = if input {
            palette.accent_ok
        } else {
            palette.accent_output
        };
        let mid = self.axis.center().y;
        let (low, high) = if input {
            (self.axis.top(), mid)
        } else {
            (mid, self.axis.bottom())
        };
        let mut run: Vec<Pos2> = Vec::new();
        let flush = |run: &mut Vec<Pos2>| {
            if run.len() == 1 {
                painter.circle_filled(run[0], 2.0, color);
            } else if run.len() > 1 {
                let span = run[run.len() - 1].x - run[0].x;
                let samples = (span / (run.len() - 1) as f32 / 3.0)
                    .ceil()
                    .clamp(1.0, 24.0) as usize;
                let curve = monotone_spline(run, low, high, samples);
                let mut mesh = Mesh::default();
                let top_alpha = if palette.is_dark { 0.28 } else { 0.11 };
                let mid_alpha = if palette.is_dark { 0.09 } else { 0.025 };
                let fill_top = ThemePalette::with_alpha(color, top_alpha);
                let fill_mid = ThemePalette::with_alpha(color, mid_alpha);
                mesh.vertices.reserve(3 * curve.len());
                mesh.indices.reserve(12 * (curve.len() - 1));
                for (i, &point) in curve.iter().enumerate() {
                    let halfway = pos2(point.x, egui::lerp(point.y..=mid, 0.48));
                    mesh.colored_vertex(point, fill_top);
                    mesh.colored_vertex(halfway, fill_mid);
                    mesh.colored_vertex(pos2(point.x, mid), Color32::TRANSPARENT);
                    if i > 0 {
                        let base = (3 * i) as u32;
                        let prev = base - 3;
                        mesh.add_triangle(prev, prev + 1, base);
                        mesh.add_triangle(base, prev + 1, base + 1);
                        mesh.add_triangle(prev + 1, prev + 2, base + 1);
                        mesh.add_triangle(base + 1, prev + 2, base + 2);
                    }
                }
                painter.add(Shape::mesh(mesh));
                painter.add(Shape::line(curve, Stroke::new(2.0_f32, color)));
            }
            run.clear();
        };
        for p in points {
            if let Some(point) = self.sample(p, input) {
                // Adjacent timestamps can coincide after conversion to screen coordinates.
                if run.last().is_some_and(|last| point.x <= last.x) {
                    flush(&mut run);
                }
                run.push(point);
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
        if live_glow {
            if let Some(point) = points.last().and_then(|last| self.sample(last, input)) {
                if palette.is_dark {
                    painter.circle_filled(point, 6.5, ThemePalette::with_alpha(color, 0.22));
                    painter.circle_filled(point, 3.5, color);
                    painter.circle_filled(
                        point,
                        1.5,
                        ThemePalette::blend(color, Color32::WHITE, 0.65),
                    );
                } else {
                    painter.circle(point, 4.0, palette.bg_surface, Stroke::new(2.0_f32, color));
                    painter.circle_filled(point, 2.0, color);
                }
            }
        }
    }

    fn crosshair(&self, painter: &Painter, palette: &ThemePalette, p: &HistoryPoint) {
        let x = self.x(p.ts_epoch);
        painter.vline(
            x,
            self.axis.y_range(),
            Stroke::new(
                1.0_f32,
                ThemePalette::with_alpha(palette.text_secondary, 0.55),
            ),
        );
        for (input, color) in [(true, palette.accent_ok), (false, palette.accent_output)] {
            if let Some(point) = self.sample(p, input) {
                painter.circle(point, 4.0, palette.bg_surface, Stroke::new(2.0_f32, color));
            }
        }
        let text = format!(
            "{}\n输入 {}\n输出 {}\n电量 {}",
            super::local_time(p.ts_epoch, "%H:%M:%S"),
            super::value(p.in_w, 1, " W"),
            super::value(p.out_w, 1, " W"),
            super::value(p.soc, 0, "%")
        );
        let galley = painter.layout_no_wrap(text, mono_font(11.5), palette.text_primary);
        let pad = vec2(8.0, 5.0);
        let size = galley.size() + pad * 2.0;
        let left = if x + size.x + 9.0 <= self.axis.right() {
            x + 9.0
        } else {
            x - size.x - 9.0
        };
        let badge = Rect::from_min_size(
            pos2(left.max(self.axis.left()), self.axis.top() + 4.0),
            size,
        );
        let painter = painter.with_clip_rect(self.axis);
        painter.rect_filled(badge, 5.0, palette.bg_surface);
        painter.rect_stroke(
            badge,
            5.0,
            Stroke::new(1.0_f32, palette.border_hairline),
            egui::StrokeKind::Inside,
        );
        painter.galley(badge.min + pad, galley, palette.text_primary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_numbers_require_an_explicit_history_selection() {
        let stale = readout_values(None, true, Some(83.0), Some(82.0), "31 秒前");
        assert_eq!(stale, (None, None, "31 秒前".into()));
        let live = readout_values(None, false, Some(83.0), None, "2 秒前");
        assert_eq!(live, (Some(83.0), None, "2 秒前".into()));
        let point = HistoryPoint {
            ts_epoch: 1000.0,
            in_w: Some(83.0),
            out_w: Some(82.0),
            soc: None,
            grid: river3_core::grid::Grid::Online,
        };
        let history = readout_values(Some(&point), true, None, None, "31 秒前");
        assert_eq!(history.1, Some(82.0));
        assert!(history.2.starts_with("历史 "));
    }

    #[test]
    fn sharp_steps_stay_within_each_pair_of_knots() {
        let pts = [
            pos2(0.0, 70.0),
            pos2(12.0, 70.0),
            pos2(12.5, 2.0),
            pos2(35.0, 1.0),
            pos2(36.0, 85.0),
            pos2(68.0, 85.0),
        ];
        let samples = 32;
        let curve = monotone_spline(&pts, 0.0, 100.0, samples);
        assert_eq!(curve.len(), 1 + (pts.len() - 1) * samples);
        for (i, pair) in pts.windows(2).enumerate() {
            let run = &curve[i * samples..=(i + 1) * samples];
            assert_eq!(run[0], pair[0]);
            assert_eq!(run[samples], pair[1]);
            let min = pair[0].y.min(pair[1].y) - 1.0e-5;
            let max = pair[0].y.max(pair[1].y) + 1.0e-5;
            assert!(run.iter().all(|p| (min..=max).contains(&p.y)));
            assert!(run.windows(2).all(|p| p[0].x < p[1].x));
        }
        let clipped = monotone_spline(&pts, 5.0, 60.0, samples);
        assert!(clipped.iter().all(|p| (5.0..=60.0).contains(&p.y)));
    }

    #[test]
    fn symmetric_scale_covers_peaks_with_integral_half_ticks() {
        for (peak, expected) in [
            (0.0, 100.0),
            (100.0, 100.0),
            (100.1, 200.0),
            (299.0, 300.0),
            (499.0, 500.0),
            (501.0, 600.0),
            (601.0, 800.0),
            (801.0, 1000.0),
            (2401.0, 3000.0),
        ] {
            let tick = nice_half_scale(peak);
            assert_eq!(tick, expected);
            assert_eq!((tick * 0.5).fract(), 0.0);
            assert!(tick >= peak);
        }
    }
}
