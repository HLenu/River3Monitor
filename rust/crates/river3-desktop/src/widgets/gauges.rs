use eframe::egui::{pos2, vec2, Align2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui};
use river3_core::monitor::LiveSnapshot;

use crate::theme::{body_font, heading_text, kpi_font, mono_font, ThemePalette, CARD_PADDING};

pub fn show_system_metrics_card(
    ui: &mut Ui,
    palette: &ThemePalette,
    snapshot: Option<&LiveSnapshot>,
    rated_output_w: f64,
    connected: bool,
    card_height: f32,
) {
    let frame = super::card(palette);
    let inner_h =
        card_height.max(180.0 + 2.0 * f32::from(CARD_PADDING)) - frame.total_margin().sum().y;
    frame.show(ui, |ui| {
        ui.set_height(inner_h);
        ui.label(heading_text("系统指标", 15.0, palette.text_primary));
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let (left, right) = rect.split_left_right_at_fraction(0.5);
        let live = snapshot.filter(|s| connected && !s.offline);
        let out_w = live
            .and_then(|s| s.out_w)
            .filter(|v| v.is_finite() && *v >= 0.0);
        let load = out_w.map(|w| load_ratio(w, rated_output_w));
        let gauge = Gauge::new(left);
        let painter = ui.painter_at(left);
        gauge.track(&painter, palette);
        if let Some(ratio) = load {
            gauge.arc(
                &painter,
                ratio.clamp(0.0, 1.0) as f32,
                palette.accent_output,
            );
        }
        let number = super::value(out_w, 0, "");
        let unit = if out_w.is_some() { " W" } else { "" };
        let pct = load.map(|r| r * 100.0);
        gauge.reading(&painter, &number, unit, palette);
        gauge.labels(
            &painter,
            "输出负载",
            &format!("负载占比: {}", super::value(pct, 1, "%")),
            palette,
            palette.text_secondary,
        );

        let temp = live.and_then(|s| s.temp_c).filter(|v| v.is_finite());
        let gauge = Gauge::new(right);
        let painter = ui.painter_at(right);
        gauge.track(&painter, palette);
        if let Some(t) = temp {
            gauge.thermal_arc(&painter, (t / 60.0).clamp(0.04, 1.0) as f32, palette);
        }
        gauge.reading(
            &painter,
            &super::value(temp, 1, ""),
            if temp.is_some() { " °C" } else { "" },
            palette,
        );
        let (caption, color) = match temp {
            None => ("等待温度采样", palette.text_muted),
            Some(t) if t < 0.0 => ("低温状态 · 注意保温", palette.accent_output),
            Some(t) if t <= 40.0 => ("正常 / 运行良好", palette.text_secondary),
            Some(t) if t <= 50.0 => ("温升偏高 · 注意散热", palette.accent_warn),
            Some(_) => ("过温告警 · 建议降载", palette.accent_danger),
        };
        gauge.labels(&painter, "电池温度", caption, palette, color);
    });
}

fn load_ratio(watts: f64, rated_output_w: f64) -> f64 {
    watts / rated_output_w.max(100.0)
}

fn thermal_color(palette: &ThemePalette, fraction: f32) -> Color32 {
    if fraction <= 0.55 {
        ThemePalette::blend(palette.accent_ok, palette.accent_warn, fraction / 0.55)
    } else {
        ThemePalette::blend(
            palette.accent_warn,
            palette.accent_danger,
            (fraction - 0.55) / 0.45,
        )
    }
}

struct Gauge {
    rect: Rect,
    center: Pos2,
    radius: f32,
    stroke: f32,
}

impl Gauge {
    fn new(rect: Rect) -> Self {
        // The horseshoe occupies one radius above its center and half a radius below.
        let radius = ((rect.height() - 49.0) / 1.5)
            .min(rect.width() * 0.42)
            .clamp(1.0, 81.0);
        let center = rect.center() + vec2(0.0, radius * 0.25);
        Self {
            rect,
            center,
            radius,
            stroke: (radius * 0.13).clamp(4.0, 10.0),
        }
    }

    fn point(&self, fraction: f32) -> Pos2 {
        let angle = (150.0 + 240.0 * fraction).to_radians();
        self.center + self.radius * vec2(angle.cos(), angle.sin())
    }

    fn track(&self, painter: &Painter, palette: &ThemePalette) {
        self.arc(painter, 1.0, palette.bg_elevated);
    }

    fn arc(&self, painter: &Painter, fraction: f32, color: Color32) {
        if fraction <= 0.0 {
            return;
        }
        let steps = (48.0 * fraction).ceil() as usize;
        let points = (0..=steps)
            .map(|i| self.point(fraction * i as f32 / steps as f32))
            .collect();
        painter.add(Shape::line(points, Stroke::new(self.stroke, color)));
        for t in [0.0, fraction] {
            painter.circle_filled(self.point(t), self.stroke * 0.5, color);
        }
    }

    fn thermal_arc(&self, painter: &Painter, fraction: f32, palette: &ThemePalette) {
        let steps = (64.0 * fraction).ceil() as usize;
        let mut mesh = eframe::egui::Mesh::default();
        // Shared vertices interpolate the stop colors continuously across each slice.
        for i in 0..=steps {
            let t = fraction * i as f32 / steps as f32;
            let point = self.point(t);
            let radial = (point - self.center).normalized() * (self.stroke * 0.5);
            let color = thermal_color(palette, t);
            mesh.colored_vertex(point - radial, color);
            mesh.colored_vertex(point + radial, color);
            if i > 0 {
                let j = (2 * i) as u32;
                mesh.add_triangle(j - 2, j - 1, j);
                mesh.add_triangle(j, j - 1, j + 1);
            }
        }
        painter.add(Shape::mesh(mesh));
        for t in [0.0, fraction] {
            painter.circle_filled(self.point(t), self.stroke * 0.5, thermal_color(palette, t));
        }
    }

    fn reading(&self, painter: &Painter, number: &str, unit: &str, palette: &ThemePalette) {
        let size = (self.radius * 0.46).clamp(19.0, 34.0);
        let main = painter.layout_no_wrap(number.into(), kpi_font(size), palette.text_primary);
        let suffix =
            painter.layout_no_wrap(unit.into(), mono_font(size * 0.52), palette.text_secondary);
        let x = self.center.x - (main.size().x + suffix.size().x) * 0.5;
        let y = self.center.y - self.radius * 0.08 - main.size().y / 2.0;
        let suffix_pos = pos2(
            x + main.size().x,
            y + (main.size().y - suffix.size().y) * 0.78,
        );
        painter.galley(pos2(x, y), main, palette.text_primary);
        painter.galley(suffix_pos, suffix, palette.text_secondary);
    }

    fn labels(
        &self,
        painter: &Painter,
        title: &str,
        caption: &str,
        palette: &ThemePalette,
        color: Color32,
    ) {
        painter.text(
            self.rect.center_top(),
            Align2::CENTER_TOP,
            title,
            body_font(12.5),
            palette.text_secondary,
        );
        painter.text(
            self.rect.center_bottom(),
            Align2::CENTER_BOTTOM,
            caption,
            mono_font(11.5),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_ratio_preserves_overload_and_floors_rating() {
        assert_eq!(load_ratio(135.0, 600.0), 0.225);
        assert_eq!(load_ratio(135.0, 0.0), 1.35);
        assert_eq!(load_ratio(0.0, 600.0), 0.0);
    }

    #[test]
    fn thermal_gradient_reaches_both_ends_and_amber_stop() {
        for p in [ThemePalette::LIGHT, ThemePalette::DARK] {
            assert_eq!(thermal_color(&p, 0.0), p.accent_ok);
            assert_eq!(thermal_color(&p, 0.55), p.accent_warn);
            assert_eq!(thermal_color(&p, 1.0), p.accent_danger);
            assert_eq!(
                thermal_color(&p, 0.275),
                ThemePalette::blend(p.accent_ok, p.accent_warn, 0.5)
            );
            let warm = thermal_color(&p, 0.775);
            assert!(warm.g() < p.accent_warn.g() && warm.g() > p.accent_danger.g());
        }
    }
}
