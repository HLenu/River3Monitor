//! One window, one local GetStatus request at a time, no launch or repair.
//! Opening the full desktop can start a monitor. This entry point never creates
//! Desktop, IpcClient, a tray icon, a log subscription or a configuration object.
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};

use eframe::egui::{self, Align, Layout, Ui};
use river3_core::{grid::Grid, monitor::Source};
use river3_daemon::task_sched::logon::Logon;
use river3_ipc::DaemonStatus;

use crate::{
    icons::{self, Icon},
    ipc_client::{inspect_status, HealthError},
    live_display::{LiveDisplay, View},
    pages,
    setup::{self, Check},
    startup::Startup,
    theme::{self, body_text, heading_text, mono_text, ThemeMode, ThemePalette},
    widgets,
};

type Sample = Result<Box<DaemonStatus>, HealthError>;
const INTERVAL: Duration = Duration::from_secs(2);

pub fn run(path: PathBuf, poll_seconds: u64, task: String) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([660.0, 608.0])
            .with_min_inner_size([420.0, 380.0])
            .with_icon(egui::IconData {
                rgba: crate::tray::render_tray_icon_rgba(),
                width: 32,
                height: 32,
            }),
        ..Default::default()
    };
    eframe::run_native(
        "River3Monitor · 只读检查监控",
        options,
        Box::new(move |cc| {
            Ok(Box::new(Window::new(
                &cc.egui_ctx,
                path,
                poll_seconds,
                task,
            )))
        }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Link {
    #[default]
    Waiting,
    Connected,
    Missing,
    Unavailable,
}

#[derive(Default)]
struct Observation {
    link: Link,
    last: Option<Box<DaemonStatus>>,
    display: LiveDisplay,
}

impl Observation {
    fn observe(&mut self, result: Sample, now: Instant, epoch: f64, poll: u64) {
        match result {
            Ok(status) => {
                self.display
                    .record(self.last.as_deref(), &status, now, epoch, poll);
                self.last = Some(status);
                self.link = Link::Connected;
            }
            Err(error) => {
                self.link = match error {
                    HealthError::Missing => Link::Missing,
                    HealthError::Unavailable => Link::Unavailable,
                };
                // Retain the watermark so replaying the same sample cannot count
                // as recovery. Never display this cached reading while disconnected.
                self.display.disconnected();
            }
        }
    }

    fn current(&self) -> Option<&DaemonStatus> {
        self.last
            .as_deref()
            .filter(|_| self.link == Link::Connected)
    }

    fn summarize(&self, now: Instant, poll: u64) -> (View<'_>, Check) {
        let status = self.current();
        let view = self
            .display
            .view(status.map(|s| &s.primary), status.is_some(), now, poll);
        let check = match self.link {
            Link::Waiting => Check::new('D', "正在读取此安装目录所对应的本机状态。"),
            Link::Missing => Check::new(
                'D',
                "请核对安装目录与电源策略，再根据需要从主程序启动监控。",
            ),
            Link::Unavailable => Check::new(
                'D',
                "请检查当前 Windows 账户、权限和安装目录，勿反复启动后台。",
            ),
            Link::Connected => setup::reading(status, &view, self.display.confirmed()),
        };
        (view, check)
    }
}

fn headline(link: Link, check: Check, task: Option<Logon>) -> (&'static str, bool) {
    let text = match (link, check.state, task) {
        (Link::Waiting, _, _) => "正在检查监控",
        (Link::Missing, _, _) => "监控后台未运行",
        (Link::Unavailable, _, _) => "后台状态无法核实",
        (_, 'O', _) => "设备离线",
        (_, 'W', _) => "等待首个样本",
        (_, 'S', _) => "无新样本",
        (_, 'G', _) => "市电状态待确认",
        (_, 'R', _) if check.count < 3 => "正在核对连续采样",
        (_, 'R', Some(Logon::Enabled)) => return ("监控运行正常", true),
        (_, 'R', Some(Logon::Missing)) => "采样正常，自启缺失",
        (_, 'R', Some(Logon::NoTrigger | Logon::Disabled | Logon::WrongTarget)) => {
            "采样正常，自启失效"
        }
        (_, 'R', None) => "采样正常，正在检查自启",
        _ => "采样正常，自启未知",
    };
    (text, false)
}

struct Window {
    path: PathBuf,
    task: String,
    poll: u64,
    startup: Startup,
    observation: Observation,
    requests: SyncSender<()>,
    replies: Receiver<Sample>,
    pending: Option<Instant>,
    next: Instant,
    copied: Option<(String, Instant)>,
    caption: String,
}

impl Window {
    fn new(ctx: &egui::Context, path: PathBuf, poll: u64, task: String) -> Self {
        theme::install_fonts(ctx);
        icons::install(ctx);
        theme::apply_theme(ctx, ThemePalette::for_mode(ThemeMode::Auto.is_dark(ctx)));
        let (requests, commands) = mpsc::sync_channel(1);
        let (results, replies) = mpsc::sync_channel(1);
        let target = path.clone();
        let repaint = ctx.clone();
        // The sender is owned by this window. Closing it releases the worker.
        // Spawn or runtime failure closes the channel and becomes Unavailable.
        let _ = std::thread::Builder::new()
            .name("river3-read-only".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                while let Ok(()) = commands.recv() {
                    let response = rt.block_on(inspect_status(&target));
                    if results.send(response).is_err() {
                        break;
                    }
                    repaint.request_repaint();
                }
            });
        Self {
            path,
            task,
            poll,
            startup: Startup::default(),
            observation: Observation::default(),
            requests,
            replies,
            pending: None,
            next: Instant::now(),
            copied: None,
            caption: String::new(),
        }
    }

    fn tick(&mut self, ctx: &egui::Context, now: Instant) {
        self.startup.query(ctx, &self.path, &self.task, None);
        if let Some(start) = self.pending {
            let late = now.saturating_duration_since(start) >= Duration::from_secs(5);
            let response = match self.replies.try_recv() {
                Ok(result) if !late => result,
                Ok(_) | Err(TryRecvError::Disconnected) => Err(HealthError::Unavailable),
                Err(TryRecvError::Empty) => {
                    if late {
                        self.observation.observe(
                            Err(HealthError::Unavailable),
                            now,
                            crate::epoch_now(),
                            self.poll,
                        );
                    }
                    return;
                }
            };
            self.pending = None;
            self.observation
                .observe(response, now, crate::epoch_now(), self.poll);
            self.next = now + INTERVAL;
        }
        if now >= self.next {
            if self.requests.try_send(()).is_ok() {
                self.pending = Some(now);
            } else {
                self.observation.observe(
                    Err(HealthError::Unavailable),
                    now,
                    crate::epoch_now(),
                    self.poll,
                );
                self.next = now + INTERVAL;
            }
        }
    }

    fn draw(&mut self, ui: &mut Ui, palette: &ThemePalette, now: Instant) {
        let obs = &self.observation;
        let status = obs.current();
        let (view, check) = obs.summarize(now, self.poll);
        let (title, good) = headline(obs.link, check, self.startup.state());
        let (title, good) = if status.is_some_and(|s| s.shutdown.active_deadline_epoch.is_some()) {
            ("请核对当前保护倒计时", false)
        } else if check.state == 'R' && view.live.is_some_and(|s| s.grid == Grid::Offline) {
            ("市电中断，请核对供电", false)
        } else {
            (title, good)
        };
        let mut caption = format!("River3Monitor · 只读检查监控 · {title} · {}/3", check.count);
        if !title.contains(self.startup.label()) {
            caption.push_str(" · ");
            caption.push_str(self.startup.label());
        }
        if caption != self.caption {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Title(caption.clone()));
            self.caption = caption;
        }
        let source = status.map(|s| s.primary.source);
        let code = setup::code(
            source,
            check,
            self.startup.state(),
            status.map(|s| (s.shutdown.armed, s.shutdown.dry_run)),
        );
        let warning = palette.pill_fg(palette.accent_warn);
        let positive = palette.pill_fg(palette.accent_ok);
        let tint = if good {
            positive
        } else if obs.link == Link::Waiting {
            palette.text_primary
        } else {
            warning
        };

        ui.horizontal(|ui| {
            ui.label(heading_text("River3Monitor", 17.0, palette.text_primary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::semantic_pill(ui, palette, "只读检查", palette.accent_output, false);
            });
        });
        ui.add_space(6.0);
        widgets::card(palette).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(heading_text(title, 23.0, tint));
            ui.add_space(3.0);
            ui.label(body_text(check.hint, 14.0, palette.text_secondary));
            ui.add_space(9.0);
            ui.horizontal_wrapped(|ui| {
                let state = match obs.link {
                    Link::Connected => "后台已连接",
                    Link::Waiting => "正在连接",
                    Link::Missing => "后台未运行",
                    Link::Unavailable => "后台未知",
                };
                ui.label(body_text(state, 13.0, palette.text_primary));
                if let Some(src) = source {
                    ui.separator();
                    let label = match src {
                        Source::Ble => "蓝牙直连",
                        Source::Local => "Windows 电池",
                        Source::Public => "OpenAPI",
                        Source::App => "App 云端",
                        Source::Heartbeat => "局域网心跳",
                    };
                    ui.label(body_text(label, 13.0, palette.text_secondary));
                }
                if let Some(sample) = view.live {
                    let grid = match sample.grid {
                        Grid::Online if check.state == 'R' => "市电在线",
                        Grid::Offline if check.state == 'R' => "市电中断",
                        _ => "市电待确认",
                    };
                    ui.separator();
                    ui.label(body_text(
                        grid,
                        13.0,
                        if grid == "市电在线" {
                            positive
                        } else {
                            warning
                        },
                    ));
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for i in 0..3 {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(32.0, 6.0), egui::Sense::hover());
                    ui.painter().rect_filled(
                        rect,
                        3.0,
                        if i < check.count {
                            palette.accent_ok
                        } else {
                            palette.border_hairline
                        },
                    );
                }
                ui.label(body_text(
                    format!("连续新样本  {}/3", check.count),
                    13.0,
                    palette.text_primary,
                ));
                if status.is_some() {
                    ui.label(body_text(view.age_text(), 13.0, palette.text_secondary));
                }
            });
        });
        pages::card_gap(ui);
        pages::section(
            ui,
            palette,
            "登录自启与电源策略",
            Some(Icon::ShieldCheck),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(heading_text(
                        self.startup.label(),
                        15.0,
                        if self.startup.healthy() {
                            positive
                        } else {
                            warning
                        },
                    ));
                    ui.separator();
                    let (safety, color) = match status {
                        None => ("自动关机未知", palette.text_secondary),
                        Some(s) if s.shutdown.active_deadline_epoch.is_some() => {
                            ("有待核对的倒计时，请查看主窗口", palette.accent_danger)
                        }
                        Some(s) if s.shutdown.dry_run => ("演练模式", warning),
                        Some(s) if s.shutdown.armed => ("自动关机已启用", warning),
                        _ => ("自动关机关闭", palette.text_primary),
                    };
                    ui.label(body_text(safety, 13.5, color));
                });
                let detail = if self.startup.state() == Some(Logon::Missing) {
                    "下次登录可能无法自动启动。如有需要，请在主程序「系统诊断」中启用。"
                } else {
                    self.startup.detail()
                };
                ui.label(body_text(detail, 13.0, palette.text_secondary));
            },
        );
        pages::card_gap(ui);
        let mut refresh = false;
        pages::section(ui, palette, "售后诊断", Some(Icon::Activity), |ui| {
            ui.horizontal_wrapped(|ui| {
                let checked = obs.link != Link::Waiting && self.startup.state().is_some();
                ui.label(mono_text(
                    if checked { code.as_str() } else { "----------" },
                    16.0,
                    palette.text_primary,
                ));
                let just_copied = self
                    .copied
                    .as_ref()
                    .is_some_and(|(last, t)| *last == code && t.elapsed().as_secs() < 3);
                if ui
                    .add_enabled(
                        checked,
                        egui::Button::new(if just_copied {
                            "已复制"
                        } else {
                            "复制售后码"
                        }),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(code.clone());
                    self.copied = Some((code.clone(), now));
                }
                refresh = ui
                    .add_enabled(
                        self.pending.is_none() && !self.startup.busy(),
                        egui::Button::new("重新检查"),
                    )
                    .clicked();
            });
            ui.label(body_text(
                "只需提供短码。请勿发送账号、序列号、配置文件或原始日志。",
                13.0,
                palette.text_secondary,
            ));
        });
        ui.add_space(10.0);
        ui.label(body_text(
            format!(
                "按 {} 秒采样间隔检查。不会启动后台、更改自启或执行关机。关闭即停止检查。",
                self.poll
            ),
            12.5,
            palette.text_secondary,
        ));
        if refresh {
            self.startup.refresh();
            self.observation = Observation::default();
            self.copied = None;
            self.next = now;
            ui.ctx().request_repaint();
        }
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        self.tick(ctx, now);
        let palette = ThemePalette::for_mode(ThemeMode::Auto.is_dark(ctx));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette.bg_canvas).inner_margin(18))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.draw(ui, palette, now));
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_startup_status_can_substitute_for_advancing_device_samples() {
        let mut obs = Observation::default();
        let now = Instant::now();
        for error in [HealthError::Missing, HealthError::Unavailable] {
            obs.observe(Err(error), now, 1000.0, 10);
            let (_, check) = obs.summarize(now, 10);
            assert!(!headline(obs.link, check, Some(Logon::Enabled)).1);
        }
        let mut status: DaemonStatus =
            serde_json::from_str(include_str!("../tests/fixtures/live-display-status.json"))
                .unwrap();
        status.uptime_secs = 0;
        for n in 1..=3 {
            status.primary.sample_at_ms = Some(500 + n);
            obs.observe(Ok(Box::new(status.clone())), now, 1000.0, 10);
            let (_, check) = obs.summarize(now, 10);
            assert_eq!(check.count, n as u8);
            assert_eq!(headline(obs.link, check, Some(Logon::Enabled)).1, n == 3);
            for task in [
                Logon::Missing,
                Logon::Unknown,
                Logon::Disabled,
                Logon::WrongTarget,
                Logon::NoTrigger,
            ] {
                assert!(!headline(obs.link, check, Some(task)).1);
            }
        }
        let (_, stale) = obs.summarize(now + Duration::from_secs(30), 10);
        assert_eq!(stale.state, 'S');
        obs.observe(Err(HealthError::Missing), now, 1000.0, 10);
        assert!(obs.current().is_none());
        obs.observe(Ok(Box::new(status)), now, 1000.0, 10);
        assert_eq!(obs.summarize(now, 10).1.count, 0);
    }
}
