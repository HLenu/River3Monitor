use crate::live_display::Surface;
use eframe::egui;
#[cfg(windows)]
use river3_core::grid::Charge;
use river3_ipc::DaemonStatus;

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy)]
pub enum TrayAction {
    Show,
    #[cfg(windows)]
    BatteryPanel(i32, i32),
    ToggleMini,
    Cancel,
    Start,
    Stop,
    Doctor,
    Exit,
    ExitAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Indicator {
    level: Option<u8>,
    low: bool,
    charging: bool,
    shutdown: bool,
}

impl Indicator {
    fn new(soc: Option<f64>, charging: bool, shutdown: bool) -> Self {
        let soc = valid_soc(soc);
        Self {
            level: soc.map(|n| (n * 0.19).round().max(f64::from(n > 0.0)).min(19.0) as u8),
            low: soc.is_some_and(|n| n <= 15.0),
            charging,
            shutdown,
        }
    }

    fn render(self) -> Vec<u8> {
        let ink = if self.shutdown || self.low {
            [239, 92, 92, 255]
        } else {
            [248, 248, 250, 255]
        };
        let dark = [37, 39, 44, 255];
        let mut rgba = Vec::with_capacity(32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                let in_body = |x, y| {
                    ((2..27).contains(&x) && (9..23).contains(&y))
                        && ((3..26).contains(&x) || (10..22).contains(&y))
                };
                let in_terminal = |x, y| (27..30).contains(&x) && (13..19).contains(&y);
                let silhouette = |x, y| in_body(x, y) || in_terminal(x, y);
                let stroke = silhouette(x, y)
                    && (in_terminal(x, y) || x <= 3 || x >= 25 || y <= 10 || y >= 21);
                let keyline = !silhouette(x, y)
                    && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|(dx, dy)| silhouette(x + dx, y + dy));
                let fill = self
                    .level
                    .is_some_and(|n| (5..5 + i32::from(n)).contains(&x) && (12..20).contains(&y));
                let unavailable = self.level.is_none()
                    && !self.charging
                    && (15..17).contains(&y)
                    && ((9..13).contains(&x) || (16..20).contains(&x));
                let bolt = |x, y| match y {
                    10 => (17..19).contains(&x),
                    11..=13 => (15..18).contains(&x),
                    14 => (14..18).contains(&x),
                    15..=16 => (12..20).contains(&x),
                    17..=19 => (14..18).contains(&x),
                    20..=21 => (13..15).contains(&x),
                    _ => false,
                };
                let px = if self.charging && bolt(x, y) {
                    [255, 220, 106, 255]
                } else if self.charging
                    && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|(dx, dy)| bolt(x + dx, y + dy))
                {
                    dark
                } else if stroke || fill || unavailable {
                    ink
                } else if keyline {
                    dark
                } else {
                    [0, 0, 0, 0]
                };
                rgba.extend(px);
            }
        }
        rgba
    }
}

fn valid_soc(soc: Option<f64>) -> Option<f64> {
    soc.filter(|n| (0.0..=100.0).contains(n))
}

pub fn render_tray_icon_rgba() -> Vec<u8> {
    Indicator::new(None, false, false).render()
}

#[cfg(windows)]
pub(crate) fn tray_summary(
    sample: Result<&river3_core::monitor::LiveSnapshot, &'static str>,
) -> String {
    use crate::widgets::value;
    let Ok(sample) = sample else {
        return format!("电量 -- · {}", sample.unwrap_err());
    };
    let soc = valid_soc(sample.soc).map_or_else(|| "--".into(), |soc| format!("{soc:.0}%"));
    let state = if sample.charge == Some(Charge::Charging) {
        "充电中"
    } else {
        sample.grid.zh_text()
    };
    let mut summary = format!(
        "电量 {soc} · {state} · 输出 {}",
        value(sample.out_w, 0, "W")
    );
    if sample.charge != Some(Charge::Charging) {
        if let Some(mins) = sample.remain_min.filter(|n| n.is_finite() && *n >= 0.0) {
            let t = mins.round() as u64;
            if t >= 60 {
                summary.push_str(&format!(" · 约 {} 小时 {} 分", t / 60, t % 60));
            } else {
                summary.push_str(&format!(" · 约 {t} 分"));
            }
        }
    }
    summary
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::widgets::{active_deadline, countdown};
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
        pub fn new(ctx: &egui::Context, hwnd: Option<isize>) -> Result<Self, String> {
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
            let icon = Icon::from_rgba(render_tray_icon_rgba(), 32, 32)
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
                    super::wake_root(&wake, hwnd);
                }
            }));
            let (menu_tx, menu_events) = mpsc::channel();
            let wake = ctx.clone();
            MenuEvent::set_event_handler(Some(move |event| {
                if menu_tx.send(event).is_ok() {
                    super::wake_root(&wake, hwnd);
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
                indicator: Indicator::new(None, false, false),
                tooltip: String::new(),
                summary_text: String::new(),
                state: None,
            })
        }

        pub fn poll(&self) -> Vec<TrayAction> {
            let mut actions = Vec::new();
            for event in self.tray_events.try_iter() {
                if event.id() == self.icon.id() {
                    if let TrayIconEvent::Click { position, rect, .. } = event {
                        let anchor = if rect.size.width > 0 && rect.size.height > 0 {
                            (
                                rect.position.x + f64::from(rect.size.width) * 0.5,
                                rect.position.y,
                            )
                        } else {
                            (position.x, position.y)
                        };
                        actions.push(TrayAction::BatteryPanel(
                            anchor.0.round() as i32,
                            anchor.1.round() as i32,
                        ));
                    }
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
            Surface { view, startup }: Surface<'_>,
            status: Option<&DaemonStatus>,
            connected: bool,
            mini: bool,
            can_cancel: bool,
            now: f64,
        ) {
            let sample = view.live.ok_or(view.label);
            let deadline = status.and_then(|status| active_deadline(&status.shutdown, now));
            let indicator = Indicator::new(
                sample.ok().and_then(|s| s.soc),
                sample.is_ok_and(|s| s.charge == Some(Charge::Charging)),
                deadline.is_some(),
            );
            if self.indicator != indicator {
                if let Ok(icon) = Icon::from_rgba(indicator.render(), 32, 32) {
                    if self.icon.set_icon(Some(icon)).is_ok() {
                        self.indicator = indicator;
                    }
                }
            }
            let summary = format!("{} · {startup}", tray_summary(sample));
            if self.summary_text != summary {
                self.summary.set_text(&summary);
                self.summary_text.clone_from(&summary);
            }
            let tooltip = match deadline {
                Some(deadline) => format!("⚠ 即将关机 ({})\n{summary}", countdown(deadline, now)),
                None => format!("River3Monitor V3\n{summary}"),
            };
            let tooltip = format!("{tooltip}\n{}", view.age_text());
            if self.tooltip != tooltip && self.icon.set_tooltip(Some(&tooltip)).is_ok() {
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
    pub fn new(_ctx: &egui::Context, _hwnd: Option<isize>) -> Result<Self, String> {
        Err("系统托盘需要 Windows".into())
    }

    pub fn poll(&self) -> Vec<TrayAction> {
        Vec::new()
    }

    pub fn update(
        &mut self,
        _surface: Surface<'_>,
        _status: Option<&DaemonStatus>,
        _connected: bool,
        _mini: bool,
        _can_cancel: bool,
        _now: f64,
    ) {
    }
}

#[cfg(not(windows))]
pub(crate) fn wake_root(ctx: &egui::Context, _hwnd: Option<isize>) {
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

#[cfg(windows)]
pub(crate) fn wake_root(ctx: &egui::Context, hwnd: Option<isize>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_PAINT};
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    // The regular Winit redraw path can be coalesced while the root is hidden.
    // Deliver an asynchronous paint message for queued tray actions as well.
    if let Some(hwnd) = hwnd {
        unsafe {
            PostMessageW(hwnd as _, WM_PAINT, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], x: usize, y: usize) -> &[u8] {
        let start = (32 * y + x) * 4;
        &rgba[start..start + 4]
    }

    #[test]
    fn battery_fill_distinguishes_empty_partial_full_and_unknown() {
        let variants = [Some(0.0), Some(52.0), Some(100.0), None];
        let icons = variants.map(|soc| Indicator::new(soc, false, false).render());
        assert!(icons.iter().all(|icon| icon.len() == 32 * 32 * 4));
        assert!(icons.iter().all(|icon| pixel(icon, 0, 0)[3] == 0));
        assert_eq!(pixel(&icons[0], 9, 15)[3], 0);
        assert_eq!(pixel(&icons[1], 7, 13)[3], 255);
        assert_eq!(pixel(&icons[1], 22, 13)[3], 0);
        assert_eq!(pixel(&icons[2], 22, 13)[3], 255);
        assert_eq!(pixel(&icons[3], 9, 15)[3], 255);
        assert_eq!(pixel(&icons[3], 7, 13)[3], 0);
    }

    #[test]
    fn charge_and_shutdown_are_separate_from_capacity() {
        let normal = Indicator::new(Some(48.0), false, false).render();
        let charge = Indicator::new(Some(48.0), true, false).render();
        let warning = Indicator::new(Some(48.0), false, true).render();
        assert_eq!(pixel(&charge, 15, 16), &[255, 220, 106, 255]);
        assert_ne!(pixel(&normal, 15, 16), pixel(&charge, 15, 16));
        assert_eq!(pixel(&warning, 3, 10), &[239, 92, 92, 255]);
        assert!(!Indicator::new(Some(16.0), false, false).low);
        assert!(Indicator::new(Some(15.0), false, false).low);
    }

    #[test]
    fn invalid_values_never_look_like_a_known_charge() {
        for value in [f64::NAN, f64::INFINITY, -0.1, 100.1] {
            assert_eq!(Indicator::new(Some(value), false, false).level, None);
        }
        assert_eq!(Indicator::new(Some(1.0), false, false).level, Some(1));
    }
}
