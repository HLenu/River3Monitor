use crate::live_display::View;
use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Layout, Margin, Rect, RichText, Stroke,
    ViewportBuilder, ViewportId,
};
use river3_core::monitor::LiveSnapshot;
use river3_core::{grid::Charge, runtime::fmt_minutes};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
};

use crate::{power_saver::State, theme::ThemePalette, widgets::value};

use std::sync::{Arc, Mutex};

pub struct Handle {
    anchor: (i32, i32),
    view_id: ViewportId,
    live: Arc<Mutex<Panel>>,
}

struct Panel {
    state: Result<State, String>,
    error: Option<String>,
    focused: bool,
    exit: Option<bool>,
}

impl Handle {
    pub fn new(anchor: (i32, i32)) -> Self {
        Self {
            anchor,
            view_id: ViewportId::from_hash_of((
                "river3_battery_panel",
                NEXT_VIEW.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            )),
            live: Arc::new(Mutex::new(Panel {
                state: crate::power_saver::Saver::new().and_then(|s| s.state()),
                error: None,
                focused: false,
                exit: None,
            })),
        }
    }

    pub fn viewport(&self) -> ViewportId {
        self.view_id
    }
    pub fn take_exit(&self) -> Option<bool> {
        self.live.lock().ok()?.exit.take()
    }

    pub fn show(
        &self,
        ctx: &egui::Context,
        palette: &'static ThemePalette,
        view: &View<'_>,
        startup: &'static str,
        hwnd: Option<isize>,
    ) {
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let pt = POINT {
            x: self.anchor.0,
            y: self.anchor.1,
        };
        let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let work = (!monitor.is_null() && unsafe { GetMonitorInfoW(monitor, &mut info) } != 0)
            .then_some([
                info.rcWork.left,
                info.rcWork.top,
                info.rcWork.right,
                info.rcWork.bottom,
            ]);
        let origin = position(self.anchor, ctx.pixels_per_point(), work);
        let builder = ViewportBuilder::default()
            .with_title("RIVER 3 · 电池")
            .with_decorations(false)
            .with_visible(true)
            .with_taskbar(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_inner_size(SIZE)
            .with_position(origin);
        let live = self.live.clone();
        let sample = view.live.cloned().ok_or(view.label);
        ctx.show_viewport_deferred(self.view_id, builder, move |ctx, class| {
            let Ok(mut panel) = live.lock() else {
                return;
            };
            if panel.exit.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            let (focused, close) = ctx.input(|i| {
                (
                    i.viewport().focused.unwrap_or(false),
                    i.viewport().close_requested() || i.key_pressed(egui::Key::Escape),
                )
            });
            panel.focused |= focused;
            let mut action = Action::default();
            if close || (panel.focused && !focused) || class == egui::ViewportClass::Embedded {
                action.close = true;
            }
            if class != egui::ViewportClass::Embedded {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(palette.bg_surface)
                            .stroke(Stroke::new(1.0_f32, palette.border_hairline))
                            .inner_margin(Margin::same(16)),
                    )
                    .show(ctx, |ui| {
                        panel.content(
                            ui,
                            palette,
                            sample.as_ref().map_err(|s| *s),
                            startup,
                            &mut action,
                        )
                    });
            }
            if !action.close && !action.show_main {
                // Only a visible flyout gets a heartbeat; do not depend on a hidden parent
                // frame to flush late input or the render queue.
                ctx.request_repaint_after(std::time::Duration::from_millis(160));
            }
            if action.toggle && !action.close && !action.show_main {
                let saver = crate::power_saver::Saver::new();
                match saver.and_then(|s| s.toggle()) {
                    Ok(state) => {
                        panel.state = Ok(state);
                        panel.error = None;
                    }
                    Err(err) => {
                        panel.state = crate::power_saver::Saver::new().and_then(|s| s.state());
                        panel.error = Some(err);
                    }
                }
                ctx.request_repaint();
            }
            if action.close || action.show_main {
                panel.exit = Some(action.show_main);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                crate::tray::wake_root(ctx, hwnd);
            }
        });
    }
}

#[derive(Default)]
struct Action {
    close: bool,
    show_main: bool,
    toggle: bool,
}
const SIZE: [f32; 2] = [336.0, 252.0];
static NEXT_VIEW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Panel {
    fn content(
        &self,
        ui: &mut egui::Ui,
        palette: &ThemePalette,
        sample: Result<&LiveSnapshot, &'static str>,
        startup: &'static str,
        action: &mut Action,
    ) {
        let soc = sample
            .ok()
            .and_then(|s| s.soc)
            .filter(|n| (0.0..=100.0).contains(n));
        let (detail, runtime) = match sample {
            Ok(s) => {
                let charging = s.charge == Some(Charge::Charging);
                let detail = if charging {
                    "充电中"
                } else {
                    s.grid.zh_text()
                };
                let out = value(s.out_w, 0, " W");
                let more = if charging {
                    format!("输出 {out}")
                } else {
                    format!("输出 {out}  ·  预计续航 {}", fmt_minutes(s.remain_min))
                };
                (detail, more)
            }
            Err(reason) => (reason, "等待睿 3 的实时读数".into()),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("睿 3 电池").size(15.0).strong());
            let accent = if startup == crate::startup::REGISTERED {
                palette.accent_ok
            } else {
                palette.accent_warn
            };
            ui.label(RichText::new(startup).size(12.0).color(accent));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                action.close |= ui.small_button("×").on_hover_text("关闭").clicked();
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(soc.map_or_else(|| "--".into(), |p| format!("{p:.0}%")))
                    .size(34.0)
                    .strong()
                    .color(palette.text_primary),
            );
            ui.label(
                RichText::new(detail)
                    .size(13.0)
                    .color(palette.text_secondary),
            );
        });
        let (bar, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 5.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(bar, CornerRadius::same(3), palette.border_hairline);
        if let Some(p) = soc {
            let fill = Rect::from_min_size(bar.min, vec2(bar.width() * p as f32 / 100.0, 5.0));
            let ink = if p <= 15.0 {
                palette.accent_danger
            } else {
                Color32::from_rgb(79, 167, 237)
            };
            ui.painter().rect_filled(fill, CornerRadius::same(3), ink);
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new(runtime)
                .size(12.0)
                .color(palette.text_secondary),
        );
        ui.add_space(7.0);
        ui.separator();
        ui.add_space(7.0);
        let external = self.state.as_ref().is_ok_and(|s| *s == State::External);
        let enabled = self.state.as_ref().is_ok_and(|s| *s != State::Off);
        ui.horizontal(|ui| {
            ui.label(RichText::new("节电模式").size(14.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                action.toggle |= ui
                    .add_enabled(
                        !external && self.state.is_ok(),
                        egui::Button::new(if enabled {
                            "  已开启  "
                        } else {
                            "  已关闭  "
                        })
                        .selected(enabled),
                    )
                    .on_hover_text("切换到独立节能计划，保留现有睡眠时间")
                    .clicked();
            });
        });
        let hint = self
            .error
            .as_deref()
            .or_else(|| self.state.as_ref().err().map(String::as_str))
            .unwrap_or(if external {
                "当前节能计划由 Windows 或别的程序开启"
            } else if enabled {
                "关闭会恢复先前的电源计划"
            } else {
                "切换后保留原有睡眠时间"
            });
        ui.label(RichText::new(hint).size(12.0).color(palette.text_secondary));
        ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
            action.show_main |= ui.link("打开 River3Monitor").clicked();
        });
    }
}

fn position(anchor: (i32, i32), scale: f32, work: Option<[i32; 4]>) -> egui::Pos2 {
    let scale = scale.max(0.25);
    let (ax, ay) = (anchor.0 as f32 / scale, anchor.1 as f32 / scale);
    let (w, h) = (SIZE[0], SIZE[1]);
    let Some([l, t, r, b]) = work.map(|xs| xs.map(|v| v as f32 / scale)) else {
        return pos2(ax - w, ay - h - 10.0);
    };
    let top = if ay - h - 10.0 >= t {
        ay - h - 10.0
    } else {
        ay + 10.0
    };
    pos2(
        (ax - w * 0.70).clamp(l, (r - w).max(l)),
        top.clamp(t, (b - h).max(t)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fits_a_scaled_taskbar_and_secondary_monitor() {
        let a = position((3800, 2130), 2.0, Some([0, 0, 3840, 2070]));
        assert!(a.x + SIZE[0] <= 1920.0 && a.y + SIZE[1] <= 1035.0);
        let b = position((-20, -1065), 1.0, Some([-1920, -1040, 0, 0]));
        assert!(b.x + SIZE[0] <= 0.0 && b.y >= -1040.0);
    }
}
