use eframe::egui::{
    self, pos2, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use river3_core::{grid::Grid, runtime::fmt_minutes};
use river3_ipc::DaemonStatus;

use crate::{
    theme::Palette,
    widgets::{active_deadline, countdown, grid_color, value},
};

#[derive(Default)]
pub struct MiniAction {
    pub show_main: bool,
    pub close: bool,
}

pub fn show(
    ctx: &egui::Context,
    palette: &Palette,
    status: Option<&DaemonStatus>,
    connected: bool,
    now: f64,
) -> MiniAction {
    let viewport = ViewportId::from_hash_of("river3_minibar");
    let builder = ViewportBuilder::default()
        .with_title("River3Monitor V3 · 悬浮条")
        .with_decorations(false)
        .with_always_on_top()
        .with_inner_size([290.0, 38.0])
        .with_resizable(false)
        .with_taskbar(false);
    let (grid, soc, watts, remain, deadline) =
        status.map_or((Grid::Unknown, None, None, None, None), |status| {
            (
                status.primary.grid,
                status.primary.soc,
                status.primary.out_w,
                status.primary.remain_min,
                active_deadline(&status.shutdown, now),
            )
        });

    ctx.show_viewport_immediate(viewport, builder, |ctx, class| {
        let mut action = MiniAction::default();
        if class == egui::ViewportClass::Embedded {
            action.close = true;
            return action;
        }
        action.close = ctx.input(|input| input.viewport().close_requested());
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.panel))
            .show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                let paint = ui.painter();
                paint.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.0_f32, palette.border),
                    StrokeKind::Inside,
                );
                let y = rect.center().y;
                let center = |x| pos2(rect.left() + x, y);
                let dot = if deadline.is_some() {
                    palette.red
                } else if connected {
                    grid_color(palette, grid)
                } else {
                    palette.text_muted
                };
                paint.circle_filled(center(12.0), 3.5, dot);
                paint.text(
                    center(22.0),
                    Align2::LEFT_CENTER,
                    "RIVER 3",
                    FontId::monospace(12.0),
                    palette.text_primary,
                );
                let reading = if connected {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                draw_reading(paint, center(78.0), 41.0, &value(soc, 0, "%"), reading);
                draw_reading(paint, center(125.0), 53.0, &value(watts, 0, " W"), reading);
                draw_reading(
                    paint,
                    center(182.0),
                    52.0,
                    &fmt_minutes(remain),
                    palette.text_secondary,
                );
                if let Some(deadline) = deadline {
                    let pill = Rect::from_center_size(center(260.0), egui::vec2(47.0, 22.0));
                    paint.rect_filled(pill, CornerRadius::same(4), palette.alert_btn_bg);
                    paint.text(
                        pill.center(),
                        Align2::CENTER_CENTER,
                        countdown(deadline, now),
                        FontId::monospace(12.0),
                        palette.alert_btn_fg,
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
        action
    })
}

fn draw_reading(
    paint: &egui::Painter,
    position: egui::Pos2,
    width: f32,
    text: &str,
    color: Color32,
) {
    let clip = Rect::from_min_size(position - egui::vec2(0.0, 10.0), egui::vec2(width, 20.0));
    paint.with_clip_rect(clip).text(
        position,
        Align2::LEFT_CENTER,
        text,
        FontId::monospace(12.0),
        color,
    );
}
