use eframe::egui;
use river3_core::grid::Grid;
use river3_ipc::DaemonStatus;

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy)]
pub enum TrayAction {
    Show,
    ToggleMini,
    Cancel,
    Start,
    Stop,
    Doctor,
    Exit,
    ExitAll,
}

#[derive(PartialEq)]
struct Indicator {
    fill: u8,
    grid: Grid,
    shutdown: bool,
    connected: bool,
}

impl Indicator {
    fn new(soc: Option<f64>, grid: Grid, shutdown: bool, connected: bool) -> Self {
        Self {
            fill: soc
                .filter(|n| n.is_finite())
                .map_or(0, |n| (n.clamp(0.0, 100.0) * 0.18).round() as u8),
            grid,
            shutdown,
            connected,
        }
    }

    fn color(&self) -> [u8; 4] {
        if self.shutdown {
            [255, 59, 92, 255]
        } else if !self.connected {
            [130, 130, 142, 255]
        } else {
            match self.grid {
                Grid::Online => [83, 205, 162, 255],
                Grid::Offline => [255, 145, 166, 255],
                Grid::Unknown => [130, 130, 142, 255],
            }
        }
    }
}

pub fn render_tray_icon_rgba(
    soc: Option<f64>,
    grid: Grid,
    shutdown_active: bool,
    connected: bool,
) -> Vec<u8> {
    let indicator = Indicator::new(soc, grid, shutdown_active, connected);
    let color = indicator.color();
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32_i32 {
        for x in 0..32_i32 {
            let dx = (2 * x - 31).abs();
            let dy = (2 * y - 31).abs();
            let corner = (dx - 14).max(0).pow(2) + (dy - 14).max(0).pow(2);
            let pixel = if corner > 15_i32.pow(2) {
                [0, 0, 0, 0]
            } else if corner > 11_i32.pow(2) || ((13..19).contains(&y) && (25..27).contains(&x)) {
                color
            } else if (10..22).contains(&y) && (5..25).contains(&x) {
                if x == 5 || x == 24 || y == 10 || y == 21 {
                    [74, 75, 84, 255]
                } else if x - 6 < i32::from(indicator.fill) {
                    color
                } else {
                    [42, 43, 49, 255]
                }
            } else {
                [17, 17, 19, 255]
            };
            rgba.extend(pixel);
        }
    }
    rgba
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::widgets::{active_deadline, countdown, value};
    use std::sync::mpsc;
    use tray_icon::{
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    pub struct TrayController {
        icon: TrayIcon,
        _menu: Menu,
        summary: MenuItem,
        mini: MenuItem,
        cancel: MenuItem,
        start: MenuItem,
        stop: MenuItem,
        doctor: MenuItem,
        menu_actions: Vec<(MenuItem, TrayAction)>,
        tray_events: mpsc::Receiver<TrayIconEvent>,
        menu_events: mpsc::Receiver<MenuEvent>,
        indicator: Indicator,
        tooltip: String,
        summary_text: String,
        state: Option<(bool, bool, bool)>,
    }

    impl TrayController {
        pub fn new(ctx: &egui::Context) -> Result<Self, String> {
            let menu = Menu::new();
            let show = MenuItem::new("显示主界面", true, None);
            let summary = MenuItem::new("等待后台守护连接…", false, None);
            let mini = MenuItem::new("显示悬浮条", true, None);
            let cancel = MenuItem::new("取消关机", false, None);
            let start = MenuItem::new("启动后台守护", true, None);
            let stop = MenuItem::new("停止后台守护", false, None);
            let doctor = MenuItem::new("一键体检", false, None);
            let exit = MenuItem::new("退出界面（后台持续守护）", true, None);
            let exit_all = MenuItem::new("退出全部（含后台服务）", true, None);
            menu.append_items(&[
                &show,
                &summary,
                &mini,
                &PredefinedMenuItem::separator(),
                &cancel,
                &start,
                &stop,
                &doctor,
                &PredefinedMenuItem::separator(),
                &exit,
                &exit_all,
            ])
            .map_err(|error| error.to_string())?;
            let icon = Icon::from_rgba(
                render_tray_icon_rgba(None, Grid::Unknown, false, false),
                32,
                32,
            )
            .map_err(|error| error.to_string())?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu.clone()))
                .with_menu_on_left_click(false)
                .with_tooltip("River3Monitor V3")
                .with_icon(icon)
                .build()
                .map_err(|error| error.to_string())?;

            // A handler wakes the event loop when the root window is hidden. Setting
            // a tray-icon handler replaces its default receiver, so keep our own.
            let (tray_tx, tray_events) = mpsc::channel();
            let wake = ctx.clone();
            TrayIconEvent::set_event_handler(Some(move |event| {
                if matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                ) && tray_tx.send(event).is_ok()
                {
                    wake.request_repaint_of(egui::ViewportId::ROOT);
                }
            }));
            let (menu_tx, menu_events) = mpsc::channel();
            let wake = ctx.clone();
            MenuEvent::set_event_handler(Some(move |event| {
                if menu_tx.send(event).is_ok() {
                    wake.request_repaint_of(egui::ViewportId::ROOT);
                }
            }));

            Ok(Self {
                icon,
                _menu: menu,
                summary,
                menu_actions: vec![
                    (show, TrayAction::Show),
                    (mini.clone(), TrayAction::ToggleMini),
                    (cancel.clone(), TrayAction::Cancel),
                    (start.clone(), TrayAction::Start),
                    (stop.clone(), TrayAction::Stop),
                    (doctor.clone(), TrayAction::Doctor),
                    (exit, TrayAction::Exit),
                    (exit_all, TrayAction::ExitAll),
                ],
                mini,
                cancel,
                start,
                stop,
                doctor,
                tray_events,
                menu_events,
                indicator: Indicator::new(None, Grid::Unknown, false, false),
                tooltip: String::new(),
                summary_text: String::new(),
                state: None,
            })
        }

        pub fn poll(&self) -> Vec<TrayAction> {
            let mut actions = Vec::new();
            for event in self.tray_events.try_iter() {
                if event.id() == self.icon.id() {
                    actions.push(TrayAction::Show);
                }
            }
            for event in self.menu_events.try_iter() {
                if let Some((_, action)) = self
                    .menu_actions
                    .iter()
                    .find(|(item, _)| item.id() == event.id())
                {
                    actions.push(*action);
                }
            }
            actions
        }

        pub fn update(
            &mut self,
            status: Option<&DaemonStatus>,
            connected: bool,
            mini: bool,
            can_cancel: bool,
            now: f64,
        ) {
            let primary = status.map(|status| &status.primary);
            let offline = primary.is_some_and(|primary| primary.offline);
            let (grid, soc, output) = primary
                .filter(|primary| !primary.offline)
                .map_or((Grid::Unknown, None, None), |primary| {
                    (primary.grid, primary.soc, primary.out_w)
                });
            let deadline = status.and_then(|status| active_deadline(&status.shutdown, now));
            let indicator = Indicator::new(soc, grid, deadline.is_some(), connected);
            if self.indicator != indicator {
                let rgba = render_tray_icon_rgba(soc, grid, deadline.is_some(), connected);
                if let Ok(icon) = Icon::from_rgba(rgba, 32, 32) {
                    let _ = self.icon.set_icon(Some(icon));
                }
                self.indicator = indicator;
            }
            let grid_text = if offline {
                "通信中断 / 设备离线"
            } else if connected {
                grid.zh_text()
            } else {
                "后台已断开"
            };
            let summary = format!(
                "供电: {grid_text} · 电量 {} · 负载 {}",
                value(soc, 0, "%"),
                value(output, 0, "W")
            );
            if self.summary_text != summary {
                self.summary.set_text(&summary);
                self.summary_text.clone_from(&summary);
            }
            let tooltip = match deadline {
                Some(deadline) => format!("⚠ 即将关机 ({})\n{summary}", countdown(deadline, now)),
                None => format!("River3Monitor V3\n{summary}"),
            };
            if self.tooltip != tooltip {
                let _ = self.icon.set_tooltip(Some(&tooltip));
                self.tooltip = tooltip;
            }
            if self.state != Some((connected, mini, can_cancel)) {
                self.mini.set_text(if mini {
                    "隐藏悬浮条"
                } else {
                    "显示悬浮条"
                });
                self.cancel.set_enabled(can_cancel);
                self.start.set_enabled(!connected);
                self.stop.set_enabled(connected);
                self.doctor.set_enabled(connected);
                self.state = Some((connected, mini, can_cancel));
            }
        }
    }
}

#[cfg(windows)]
pub use native::TrayController;

#[cfg(not(windows))]
pub struct TrayController;

#[cfg(not(windows))]
impl TrayController {
    pub fn new(_ctx: &egui::Context) -> Result<Self, String> {
        Err("系统托盘需要 Windows".into())
    }

    pub fn poll(&self) -> Vec<TrayAction> {
        Vec::new()
    }

    pub fn update(
        &mut self,
        _status: Option<&DaemonStatus>,
        _connected: bool,
        _mini: bool,
        _can_cancel: bool,
        _now: f64,
    ) {
    }
}
