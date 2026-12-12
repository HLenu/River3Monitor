use std::f32::consts::{FRAC_PI_2, TAU};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui,
};
use river3_core::{grid::Grid, monitor::LiveSnapshot, runtime::fmt_minutes};

use crate::{
    icons::{self, Icon},
    theme::{body_font, body_text, heading_text, kpi_font, mono_font, ThemePalette, CARD_PADDING},
};

pub fn show_energy_flow_card_with_label(
    ui: &mut Ui,
    palette: &ThemePalette,
    snapshot: Option<&LiveSnapshot>,
    connected: bool,
    waiting_label: &str,
    card_height: f32,
    on_start_daemon: impl FnOnce(),
) -> bool {
    let frame = super::card(palette);
    // In egui the frame stroke occupies layout space on both sides of the padding.
    let inner_h = (card_height.max(240.0 + 2.0 * f32::from(CARD_PADDING))
        - frame.total_margin().sum().y)
        .max(0.0);
    frame
        .show(ui, |ui| {
            ui.set_height(inner_h);
            let (label, accent) = match snapshot {
                _ if !connected => ("守护离线", palette.accent_warn),
                None => (waiting_label, palette.text_muted),
                Some(s) if s.offline => ("设备离线", palette.accent_danger),
                Some(s) => match s.grid {
                    Grid::Offline => ("电池供电 · 市电中断", palette.accent_danger),
                    Grid::Unknown => ("市电监测中", palette.text_secondary),
                    Grid::Online => {
                        let charging = matches!((s.in_w, s.out_w, s.soc),
                            (Some(i), Some(o), Some(soc)) if i > o + 8.0 && soc < 99.5);
                        (
                            if charging {
                                "市电充电 · 正常"
                            } else {
                                "市电直通 · 正常"
                            },
                            palette.accent_ok,
                        )
                    }
                },
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(heading_text("实时能量流", 15.5, palette.text_primary));
                super::semantic_pill(ui, palette, label, accent, false);
            });
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let Some(s) = snapshot else {
                let mut empty = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_max(
                            pos2(rect.left(), rect.center().y - 28.0),
                            rect.max,
                        ))
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                );
                empty.label(body_text(
                    "等待后台守护提供实时遥测数据",
                    13.0,
                    palette.text_muted,
                ));
                if !connected
                    && icons::labeled_button(
                        &mut empty,
                        Icon::Play,
                        "启动后台守护",
                        palette.accent_ok,
                        palette.pill_bg(palette.accent_ok),
                        palette.pill_border(palette.accent_ok),
                    )
                    .clicked()
                {
                    on_start_daemon();
                }
                return false;
            };
            draw_topology(ui, rect, palette, s, connected)
        })
        .inner
}

fn draw_topology(
    ui: &Ui,
    rect: Rect,
    palette: &ThemePalette,
    s: &LiveSnapshot,
    connected: bool,
) -> bool {
    let offline = !connected || s.offline;
    let on_battery = !offline && s.grid == Grid::Offline;
    let soc = s.soc.filter(|v| v.is_finite());
    let pv_w = s.pv_w.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
    let ac_input = s.ac_in_w.filter(|v| v.is_finite()).or_else(|| {
        s.in_w
            .filter(|v| v.is_finite())
            .map(|total| (total - pv_w).max(0.0))
    });
    let ac_w = if on_battery || offline {
        0.0
    } else {
        ac_input.unwrap_or(0.0)
    };
    let out_w = if offline {
        0.0
    } else {
        s.out_w.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0)
    };
    let ac_flowing = !offline && !on_battery && ac_w > 0.5;
    let pv_flowing = !offline && pv_w > 0.5;
    let out_flowing = !offline && out_w > 0.5;
    let ring = if offline {
        palette.text_muted
    } else if on_battery {
        if s.outage_confirmed || soc.is_some_and(|v| v <= 20.0) {
            palette.accent_danger
        } else {
            palette.accent_warn
        }
    } else {
        palette.accent_ok
    };
    let ac = if offline || on_battery {
        palette.text_muted
    } else {
        palette.accent_ok
    };
    let pv = if pv_flowing {
        palette.accent_warn
    } else {
        palette.text_muted
    };
    let output = if on_battery || offline {
        ring
    } else {
        palette.accent_output
    };

    let painter = ui.painter_at(rect);
    let center = pos2(rect.center().x, rect.top() + rect.height() * 0.56);
    let r = (rect.height() * 0.28)
        .min(rect.width() * 0.175)
        .clamp(48.0, 74.0);
    let node_r = (r * 0.31).clamp(16.0, 21.0);
    let label_limit = rect.width() * 0.5 - node_r - 68.0;
    let below = label_limit < r + node_r + 18.0;
    let mut dx = (r + node_r + (rect.width() * 0.13).clamp(38.0, 72.0)).min(rect.width() * 0.34);
    if !below {
        dx = dx.min(label_limit);
    }
    let ac_node = center - vec2(dx, 0.0);
    let out_node = center + vec2(dx, 0.0);
    let pv_node = pos2(
        center.x,
        (center.y - r - node_r - 34.0).max(rect.top() + node_r + 6.0),
    );
    // Keep outer-edge glow only in dark mode; disable glow feathering in light mode for crisp vector clarity.
    if !offline && palette.is_dark {
        for (offset, width, alpha) in [
            (10.0, 5.0_f32, 0.08),
            (15.0, 8.0_f32, 0.04),
            (21.0, 10.0_f32, 0.02),
        ] {
            painter.circle_stroke(
                center,
                r + offset,
                Stroke::new(width, ThemePalette::with_alpha(ring, alpha)),
            );
        }
    }
    let time = ui.input(|i| i.time);
    for (from, to, color, line_lit, active, speed) in [
        (
            ac_node + vec2(node_r + 2.0, 0.0),
            center - vec2(r + 9.0, 0.0),
            ac,
            ac_flowing,
            ac_flowing,
            0.48,
        ),
        (
            pv_node + vec2(0.0, node_r + 2.0),
            center - vec2(0.0, r + 9.0),
            pv,
            pv_flowing,
            pv_flowing,
            0.36,
        ),
        (
            center + vec2(r + 9.0, 0.0),
            out_node - vec2(node_r + 2.0, 0.0),
            output,
            out_flowing || on_battery,
            out_flowing,
            0.56,
        ),
    ] {
        draw_flow_line(
            &painter,
            palette,
            from,
            to,
            if line_lit {
                color
            } else {
                palette.border_hairline
            },
            active,
            time,
            speed,
        );
    }

    // Inner core stays clean bg_surface (or <= 4% subtle radial tint in dark mode) so center text is crisp.
    let inner_fill = if !offline && palette.is_dark {
        ThemePalette::blend(palette.bg_surface, ring, 0.04)
    } else {
        palette.bg_surface
    };
    painter.circle_filled(center, r - 6.0, inner_fill);

    let outer_ring_color = if offline {
        palette.border_hairline
    } else if palette.is_dark {
        ThemePalette::with_alpha(ring, 0.42)
    } else {
        palette.pill_border(ring)
    };
    painter.circle_stroke(center, r + 7.5, Stroke::new(1.2_f32, outer_ring_color));
    let fill = (soc.unwrap_or(0.0).clamp(0.0, 100.0) * 0.12) as f32;
    let track = palette.bg_elevated;
    for i in 0..12 {
        let start = i as f32 * TAU / 12.0 - FRAC_PI_2;
        let span = 25_f32.to_radians();
        let split = start + span * (fill - i as f32).clamp(0.0, 1.0);
        for (a, b, color) in [(start, split, ring), (split, start + span, track)] {
            if b > a {
                let arc = (0..=8)
                    .map(|j| {
                        let angle = egui::lerp(a..=b, j as f32 / 8.0);
                        center + r * vec2(angle.cos(), angle.sin())
                    })
                    .collect();
                painter.add(Shape::line(arc, Stroke::new(8.5_f32, color)));
            }
        }
    }
    painter.circle_stroke(
        center,
        r - 8.5,
        Stroke::new(
            1.0_f32,
            ThemePalette::with_alpha(palette.border_hairline, 0.8),
        ),
    );
    painter.text(
        center - vec2(0.0, r * 0.23),
        Align2::CENTER_CENTER,
        super::value(soc, 0, "%"),
        kpi_font((r * 0.43).clamp(21.0, 31.0)),
        if offline {
            palette.text_muted
        } else {
            palette.text_primary
        },
    );
    let name = if s.device_name.is_empty() {
        "RIVER 3"
    } else {
        &s.device_name
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        name.to_owned(),
        body_font((r * 0.175).clamp(11.0, 13.0)),
        palette.text_secondary,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(2.0 * (r - 13.0));
    let name = painter.layout_job(job);
    painter.galley(
        center + vec2(-name.size().x / 2.0, r * 0.12 - name.size().y / 2.0),
        name,
        palette.text_secondary,
    );
    let remain = if s.remain_text.is_empty() {
        fmt_minutes(s.remain_min)
    } else {
        s.remain_text.clone()
    };
    painter.text(
        center + vec2(0.0, r * 0.41),
        Align2::CENTER_CENTER,
        remain,
        mono_font((r * 0.16).clamp(10.5, 12.0)),
        palette.text_secondary,
    );

    for (node, icon, tint, active) in [
        (ac_node, Icon::Plug, ac, ac_flowing),
        (pv_node, Icon::Sun, pv, pv_flowing),
        (out_node, Icon::SineWave, output, out_flowing),
    ] {
        if active && palette.is_dark {
            painter.circle_filled(node, node_r + 3.5, ThemePalette::with_alpha(tint, 0.10));
        }
        let node_fill = if palette.is_dark {
            palette.bg_elevated
        } else if tint == palette.text_muted {
            palette.bg_canvas
        } else {
            palette.pill_bg(tint)
        };
        let node_stroke = if tint == palette.text_muted {
            palette.border_hairline
        } else if palette.is_dark {
            tint
        } else {
            palette.pill_border(tint)
        };
        painter.circle(node, node_r, node_fill, Stroke::new(1.3_f32, node_stroke));
        icons::paint_at(
            ui,
            icon,
            Rect::from_center_size(node, egui::Vec2::splat(node_r * 1.1)),
            tint,
        );
    }
    let side_label = |node, left| {
        if below {
            (node + vec2(0.0, node_r + 21.0), Align2::CENTER_CENTER)
        } else if left {
            (node - vec2(node_r + 7.0, 0.0), Align2::RIGHT_CENTER)
        } else {
            (node + vec2(node_r + 7.0, 0.0), Align2::LEFT_CENTER)
        }
    };
    for ((anchor, align), title, reading, tint, active) in [
        (
            side_label(ac_node, true),
            "市电 AC",
            if offline && ac_input.is_none() {
                "—".into()
            } else {
                format!("{ac_w:.0} W")
            },
            ac,
            !offline && !on_battery,
        ),
        (
            (pv_node + vec2(node_r + 7.0, 0.0), Align2::LEFT_CENTER),
            "光伏 PV",
            format!("{pv_w:.0} W"),
            pv,
            pv_flowing,
        ),
        (
            side_label(out_node, false),
            "交流输出",
            format!("{out_w:.0} W"),
            output,
            !offline,
        ),
    ] {
        let title_color = if active {
            palette.text_secondary
        } else {
            palette.text_muted
        };
        let value_color = if !active {
            palette.text_muted
        } else if tint == palette.accent_warn || tint == palette.accent_danger {
            tint
        } else {
            palette.text_primary
        };
        painter.text(
            anchor - vec2(0.0, 8.0),
            align,
            title,
            body_font(12.0),
            title_color,
        );
        painter.text(
            anchor + vec2(0.0, 9.0),
            align,
            reading,
            kpi_font(14.5),
            value_color,
        );
    }
    ac_flowing || pv_flowing || out_flowing
}

#[allow(clippy::too_many_arguments)]
fn draw_flow_line(
    painter: &Painter,
    palette: &ThemePalette,
    from: Pos2,
    to: Pos2,
    color: Color32,
    active: bool,
    phase_sec: f64,
    speed: f64,
) {
    if !active {
        painter.line_segment(
            [from, to],
            Stroke::new(1.2_f32, ThemePalette::with_alpha(color, 0.85)),
        );
        return;
    }
    if palette.is_dark {
        for (width, alpha) in [(4.5_f32, 0.14), (1.8_f32, 0.72)] {
            painter.line_segment(
                [from, to],
                Stroke::new(width, ThemePalette::with_alpha(color, alpha)),
            );
        }
    } else {
        painter.line_segment(
            [from, to],
            Stroke::new(1.8_f32, ThemePalette::with_alpha(color, 0.55)),
        );
    }
    let core = if palette.is_dark {
        ThemePalette::blend(color, Color32::WHITE, 0.45)
    } else {
        color
    };
    for offset in [0.0, 0.5] {
        let t = (phase_sec * speed + offset).rem_euclid(1.0) as f32;
        let edge = (t.min(1.0 - t) / 0.14).clamp(0.0, 1.0);
        let point = from + (to - from) * t;
        if palette.is_dark {
            painter.circle_filled(point, 4.8, ThemePalette::with_alpha(color, 0.25 * edge));
            painter.circle_filled(point, 2.4, ThemePalette::with_alpha(core, 0.95 * edge));
        } else {
            painter.circle_filled(point, 2.8, ThemePalette::with_alpha(core, 0.92 * edge));
        }
    }
}
