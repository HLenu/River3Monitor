use eframe::egui::{
    self, pos2, vec2, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use river3_core::{grid::Grid, runtime::fmt_minutes};
use river3_ipc::DaemonStatus;

use crate::{
    live_display::Surface,
    theme::{self, ThemePalette},
    widgets::{active_deadline, countdown, grid_color, value},
};

#[derive(Default)]
pub struct MiniAction {
    pub show_main: bool,
    pub close: bool,
}

pub fn show(
    ctx: &egui::Context,
    palette: &ThemePalette,
    status: Option<&DaemonStatus>,
    Surface { view, startup }: Surface<'_>,
    now: f64,
    actions: std::sync::Arc<std::sync::Mutex<MiniAction>>,
    _hwnd: Option<isize>,
) {
    let viewport = ViewportId::from_hash_of("river3_minibar");
    let builder = ViewportBuilder::default()
        .with_title("River3Monitor V3 · 悬浮条")
        .with_decorations(false)
        .with_always_on_top()
        .with_inner_size([310.0, 40.0])
        .with_resizable(false)
        .with_taskbar(false);
    let (grid, soc, watts, remain) = view.live.map_or((Grid::Unknown, None, None, None), |s| {
        (s.grid, s.soc, s.out_w, s.remain_min)
    });
    let deadline = status.and_then(|s| active_deadline(&s.shutdown, now));
    let tooltip = format!("{} · {} · {}", view.label, startup, view.age_text());
    let caption = if view.live.is_none() {
        view.label
    } else if startup != crate::startup::REGISTERED {
        startup
    } else {
        "RIVER 3"
    };
    let palette = *palette;
    ctx.show_viewport_deferred(viewport, builder, move |ctx, class| {
        let mut action = MiniAction::default();
        if class == egui::ViewportClass::Embedded {
            return;
        }
        action.close = ctx.input(|input| input.viewport().close_requested());
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.bg_surface))
            .show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                let response = response.on_hover_text(&tooltip);
                let paint = ui.painter();
                paint.rect_stroke(
                    rect,
                    CornerRadius::ZERO,
                    Stroke::new(1.0_f32, palette.border_hairline),
                    StrokeKind::Inside,
                );

                let y = rect.center().y;
                let center = |x| pos2(rect.left() + x, y);
                let dot = if deadline.is_some() {
                    palette.accent_danger
                } else {
                    grid_color(&palette, grid)
                };
                if dot != palette.text_muted {
                    if palette.is_dark {
                        paint.circle_filled(center(14.0), 7.5, ThemePalette::with_alpha(dot, 0.14));
                        paint.circle_filled(center(14.0), 5.2, ThemePalette::with_alpha(dot, 0.24));
                    } else {
                        paint.circle_filled(center(14.0), 7.0, palette.pill_bg(dot));
                    }
                }
                paint.circle_filled(center(14.0), 3.5, dot);
                paint.text(
                    center(25.0),
                    Align2::LEFT_CENTER,
                    caption,
                    theme::heading_font(12.5),
                    palette.text_primary,
                );
                paint.line_segment(
                    [center(79.0) - vec2(0.0, 8.0), center(79.0) + vec2(0.0, 8.0)],
                    Stroke::new(1.0_f32, palette.border_hairline),
                );

                let soc_color = if soc.is_some_and(|soc| soc <= 20.0) {
                    palette.semantic_text(palette.accent_danger)
                } else {
                    palette.semantic_text(palette.accent_ok)
                };
                let mut x = 89.0;
                for (reading, color, min_width) in [
                    (value(soc, 0, "%"), soc_color, 37.0),
                    (
                        value(watts, 0, " W"),
                        palette.semantic_text(palette.accent_output),
                        52.0,
                    ),
                    (fmt_minutes(remain), palette.text_secondary, 0.0),
                ] {
                    let galley = paint.layout_no_wrap(reading, theme::kpi_font(12.5), color);
                    let size = galley.size();
                    paint.galley(center(x) - vec2(0.0, size.y * 0.5), galley, color);
                    x += size.x.max(min_width) + 4.0;
                }

                if let Some(deadline) = deadline {
                    let label = paint.layout_no_wrap(
                        countdown(deadline, now),
                        theme::kpi_font(12.0),
                        palette.alert_btn_fg(),
                    );
                    let size = vec2((label.size().x + 14.0).max(49.0), 22.0);
                    let pill =
                        Rect::from_center_size(center(rect.width() - 8.0 - size.x * 0.5), size);
                    paint.rect_filled(pill, CornerRadius::same(11), palette.alert_btn_bg());
                    paint.galley(
                        pill.center() - label.size() * 0.5,
                        label,
                        palette.alert_btn_fg(),
                    );
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                action.show_main = response.double_clicked();
                response.context_menu(|ui| {
                    if ui.button("显示主界面").clicked() {
                        action.show_main = true;
                        ui.close_menu();
                    }
                    if ui.button("关闭悬浮条").clicked() {
                        action.close = true;
                        ui.close_menu();
                    }
                });
            });
        if action.close || action.show_main {
            if action.close {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if let Ok(mut pending) = actions.lock() {
                pending.close |= action.close;
                pending.show_main |= action.show_main;
            }
            #[cfg(windows)]
            crate::tray::wake_root(ctx, _hwnd);
            #[cfg(not(windows))]
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    });
}
