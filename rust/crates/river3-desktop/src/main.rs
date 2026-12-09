#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc_client;
mod minibar;
mod pages;
mod theme;
mod tray;
mod widgets;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

use clap::Parser;
use eframe::egui::{self, Align, Layout, RichText, Stroke, ViewportCommand};
use river3_core::grid::Grid;
use river3_ipc::{
    BleDeviceInfo, DaemonStatus, DoctorReport, EventRecord, HistoryPoint, HistoryResponse,
    IpcPayload, IpcRequest, NotifyAuditRecord,
};
use river3_storage::Config;

use ipc_client::{CommandResult, IpcClient, Purpose, LOG_LIMIT};
use pages::settings::BleSort;
use theme::{Palette, ThemeMode};
use tray::{TrayAction, TrayController};

const TITLE: &str = "River3Monitor V3";
const TREND_WINDOWS: [(&str, f64); 3] = [("15m", 0.25), ("1h", 1.0), ("24h", 24.0)];
const HISTORY_WINDOWS: [(&str, f64); 4] =
    [("6h", 6.0), ("12h", 12.0), ("24h", 24.0), ("7d", 168.0)];
const EVENT_LIMIT: usize = 500;
const AUDIT_LIMIT: usize = 100;

#[derive(Parser)]
#[command(name = "river3-desktop", version, about = "River3Monitor V3 桌面仪表")]
struct Args {
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(long)]
    minimized: bool,
    #[arg(long)]
    minibar: bool,
}

fn config_path(explicit: Option<PathBuf>) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    explicit.map_or_else(
        || {
            std::env::current_exe()
                .ok()
                .map(|path| path.with_file_name("config.toml"))
                .filter(|path| path.is_file())
                .unwrap_or_else(|| cwd.join("config.toml"))
        },
        |path| cwd.join(path),
    )
}

fn main() -> eframe::Result<()> {
    let args = Args::parse();
    let path = config_path(args.config);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1140.0, 760.0])
            .with_min_inner_size([980.0, 660.0])
            .with_visible(!args.minimized)
            .with_icon(egui::IconData {
                rgba: tray::render_tray_icon_rgba(None, Grid::Unknown, false, false),
                width: 32,
                height: 32,
            }),
        dithering: false,
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 0,
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| {
            Ok(Box::new(Desktop::new(
                &cc.egui_ctx,
                path,
                args.minimized,
                args.minibar,
            )))
        }),
    )
}

#[cfg(windows)]
fn trim_working_set() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

    // SAFETY: GetCurrentProcess returns a valid pseudo-handle that needs no closing.
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Dashboard,
    History,
    Power,
    Notify,
    Settings,
}

impl Page {
    fn nav(self) -> (&'static str, &'static str) {
        match self {
            Self::Dashboard => ("▤", "实时状态"),
            Self::History => ("⌁", "历史分析"),
            Self::Power => ("ϟ", "电源保护"),
            Self::Notify => ("◉", "通知告警"),
            Self::Settings => ("⚙", "设置与工具"),
        }
    }
}

struct LogEntry {
    level: String,
    text: String,
}

struct Desktop {
    client: IpcClient,
    path: PathBuf,
    config: Config,
    config_ready: bool,
    file_pending: bool,
    tray: Option<TrayController>,
    visible: bool,
    initial_visibility: bool,
    force_exit: bool,
    mini_visible: bool,
    mini_overridden: bool,
    collapsed: bool,
    dark: bool,
    page: Page,
    connected: bool,
    status: Option<Box<DaemonStatus>>,
    title: String,
    message: Option<(bool, String)>,
    config_error: Option<String>,
    secret_warnings: Vec<String>,
    cancelling: bool,
    last_cancel: Option<Instant>,
    drill_pending: bool,
    notify_pending: bool,
    scan_pending: bool,
    doctor_pending: bool,
    stop_pending: bool,
    requests: HashMap<Purpose, bool>,
    data_generation: u64,
    trend_window: usize,
    trend_points: Vec<HistoryPoint>,
    trend_selected: Option<usize>,
    trend_last_sample: Option<(u32, u64, u64)>,
    uptime: Option<HistoryResponse>,
    last_uptime_query: f64,
    history_window: usize,
    history: Option<HistoryResponse>,
    events: Vec<EventRecord>,
    audit: Vec<NotifyAuditRecord>,
    channel: usize,
    settings_tab: usize,
    ble_devices: Vec<BleDeviceInfo>,
    ble_selected: Option<String>,
    ble_sort: BleSort,
    ble_desc: bool,
    doctor: Option<DoctorReport>,
    logs: VecDeque<LogEntry>,
    log_level: &'static str,
    log_keyword: String,
    was_minimized: bool,
}

impl Desktop {
    fn new(ctx: &egui::Context, path: PathBuf, minimized: bool, minibar: bool) -> Self {
        theme::install_system_fonts(ctx);
        let dark = ThemeMode::Auto.is_dark(ctx);
        theme::apply_theme(
            ctx,
            if dark {
                &Palette::DARK
            } else {
                &Palette::LIGHT
            },
        );
        let (tray, message) = match TrayController::new(ctx) {
            Ok(tray) => (Some(tray), None),
            Err(error) => (None, Some((true, error))),
        };
        let visible = !minimized || tray.is_none();
        let client = IpcClient::new(path.clone(), ctx.clone());
        Self {
            client,
            path,
            tray,
            visible,
            message,
            dark,
            config: Config::default(),
            config_ready: false,
            file_pending: false,
            initial_visibility: true,
            force_exit: false,
            was_minimized: minimized,
            mini_visible: minibar,
            mini_overridden: minibar,
            collapsed: false,
            page: Page::Dashboard,
            connected: false,
            status: None,
            title: String::new(),
            config_error: None,
            secret_warnings: Vec::new(),
            cancelling: false,
            last_cancel: None,
            drill_pending: false,
            notify_pending: false,
            scan_pending: false,
            doctor_pending: false,
            stop_pending: false,
            requests: HashMap::new(),
            data_generation: 0,
            trend_window: 0,
            trend_points: Vec::new(),
            trend_selected: None,
            trend_last_sample: None,
            uptime: None,
            last_uptime_query: 0.0,
            history_window: 2,
            history: None,
            events: Vec::new(),
            audit: Vec::new(),
            channel: 0,
            settings_tab: 0,
            ble_devices: Vec::new(),
            ble_selected: None,
            ble_sort: BleSort::Rssi,
            ble_desc: true,
            doctor: None,
            logs: VecDeque::new(),
            log_level: "ALL",
            log_keyword: String::new(),
        }
    }

    fn tell(&mut self, result: Result<String, String>) {
        self.message = Some(match result {
            Ok(message) => (false, message),
            Err(message) => (true, message),
        });
    }

    fn rpc(&mut self, purpose: Purpose, request: IpcRequest) -> bool {
        match self.client.send_rpc(purpose, request) {
            Ok(()) => true,
            Err(error) => {
                self.tell(Err(error));
                false
            }
        }
    }

    // Coalesce refreshes while an earlier query of the same kind is in flight.
    fn query(&mut self, purpose: Purpose, request: IpcRequest, quiet: bool) {
        if let Some(existing_quiet) = self.requests.get_mut(&purpose) {
            *existing_quiet &= quiet;
        } else if self.rpc(purpose, request) {
            self.requests.insert(purpose, quiet);
        }
    }

    fn primary_id(&self) -> Option<String> {
        self.status
            .as_ref()
            .map(|s| s.primary.device_id.clone())
            .filter(|id| !id.is_empty())
    }

    fn query_history(&mut self, purpose: Purpose, hours: f64, max_points: usize, quiet: bool) {
        let device_id = self.primary_id();
        self.query(
            purpose,
            IpcRequest::QueryHistory {
                device_id,
                hours,
                max_points,
            },
            quiet,
        );
    }

    fn refresh_dashboard(&mut self) {
        if self.connected {
            self.query(Purpose::Refresh, IpcRequest::GetStatus, false);
        }
        self.refresh_trend(false);
        self.refresh_uptime(false, epoch_now());
        self.refresh_events(false);
    }

    fn refresh_trend(&mut self, quiet: bool) {
        self.query_history(
            Purpose::Trend(self.trend_window, self.data_generation),
            TREND_WINDOWS[self.trend_window].1,
            360,
            quiet,
        );
    }

    fn refresh_uptime(&mut self, quiet: bool, now: f64) {
        self.last_uptime_query = now;
        self.query_history(Purpose::Uptime(self.data_generation), 24.0, 0, quiet);
    }

    fn refresh_events(&mut self, quiet: bool) {
        self.query(
            Purpose::Events,
            IpcRequest::QueryEvents {
                device_id: None,
                limit: EVENT_LIMIT,
            },
            quiet,
        );
    }

    fn refresh_history(&mut self) {
        self.refresh_history_data(false);
        self.refresh_events(false);
    }

    fn refresh_history_data(&mut self, quiet: bool) {
        self.query_history(
            Purpose::History(self.history_window, self.data_generation),
            HISTORY_WINDOWS[self.history_window].1,
            600,
            quiet,
        );
    }

    fn refresh_audit(&mut self) {
        self.query(
            Purpose::Audit,
            IpcRequest::QueryNotifyAudit { limit: AUDIT_LIMIT },
            false,
        );
    }

    fn set_trend_window(&mut self, index: usize) {
        if self.trend_window != index {
            self.trend_window = index;
            self.trend_points.clear();
            self.trend_selected = None;
            self.trend_last_sample = None;
            self.refresh_trend(false);
        }
    }

    fn navigate(&mut self, page: Page) {
        if self.page == page {
            return;
        }
        self.page = page;
        match page {
            Page::Dashboard => {
                self.refresh_trend(true);
                self.refresh_uptime(true, epoch_now());
                self.refresh_events(true);
            }
            Page::History => self.refresh_history(),
            Page::Notify => self.refresh_audit(),
            Page::Power | Page::Settings => {}
        }
    }

    fn start_daemon(&mut self) {
        let result = self.client.start_daemon();
        if let Err(error) = result {
            self.tell(Err(error));
        }
    }

    fn stop_daemon(&mut self, exit: bool) {
        if self.stop_pending {
            return;
        }
        let purpose = if exit {
            Purpose::StopAndExit
        } else {
            Purpose::Stop
        };
        self.stop_pending = self.rpc(purpose, IpcRequest::StopDaemon);
    }

    fn run_doctor(&mut self, fix: bool) {
        if self.connected && !self.doctor_pending {
            self.doctor_pending = self.rpc(
                Purpose::Doctor,
                IpcRequest::RunDoctor { fix, notify: false },
            );
        }
    }

    fn can_cancel(&self, now: f64) -> bool {
        self.connected
            && !self.cancelling
            && self.status.as_ref().is_some_and(|status| {
                status.shutdown.cancel_available
                    && widgets::active_deadline(&status.shutdown, now).is_some()
            })
    }

    fn cancel_shutdown(&mut self, now: f64) {
        if self.can_cancel(now)
            && !self
                .last_cancel
                .is_some_and(|last| last.elapsed() < Duration::from_millis(550))
        {
            self.cancelling = self.rpc(Purpose::Cancel, IpcRequest::CancelShutdown);
            self.last_cancel = Some(Instant::now());
        }
    }

    fn save_button(&mut self, ui: &mut egui::Ui) {
        let label = if self.file_pending {
            "正在处理…"
        } else {
            "保存并重载"
        };
        if ui
            .add_enabled(
                self.config_ready && !self.file_pending,
                egui::Button::new(label),
            )
            .clicked()
        {
            match self.client.save(self.config.clone()) {
                Ok(()) => self.file_pending = true,
                Err(error) => self.tell(Err(error)),
            }
        }
    }

    fn encrypt_config(&mut self) {
        match self.client.encrypt() {
            Ok(()) => self.file_pending = true,
            Err(error) => self.tell(Err(error)),
        }
    }

    fn export_history(&mut self) {
        let result = self
            .client
            .export(self.primary_id(), HISTORY_WINDOWS[self.history_window].1);
        match result {
            Ok(()) => self.tell(Ok("正在导出历史…".into())),
            Err(error) => self.tell(Err(error)),
        }
    }

    fn on_connected(&mut self, now: f64) {
        self.connected = true;
        self.refresh_trend(true);
        self.refresh_uptime(true, now);
        self.refresh_events(true);
        if self.page == Page::History {
            self.refresh_history_data(true);
        }
        if self.page == Page::Notify {
            self.query(
                Purpose::Audit,
                IpcRequest::QueryNotifyAudit { limit: AUDIT_LIMIT },
                true,
            );
        }
    }

    fn set_status(&mut self, status: Box<DaemonStatus>, now: f64) {
        let primary = &status.primary;
        let previous = self.status.as_ref();
        let device_changed =
            !previous.is_some_and(|previous| previous.primary.device_id == primary.device_id);
        let grid_changed = previous.is_some_and(|previous| previous.primary.grid != primary.grid);
        if device_changed {
            self.data_generation = self.data_generation.wrapping_add(1);
            self.trend_points.clear();
            self.trend_last_sample = None;
            self.trend_selected = None;
            self.uptime = None;
            self.history = None;
        }
        if let Some(sample) = primary.sample_at_ms {
            let sample = (status.pid, primary.source_generation, sample);
            if self.trend_last_sample != Some(sample)
                && primary.fresh
                && primary.ts_epoch.is_finite()
            {
                let span = TREND_WINDOWS[self.trend_window].1 * 3600.0;
                let min_spacing = span / 360.0;
                let point = HistoryPoint {
                    ts_epoch: primary.ts_epoch,
                    soc: primary.soc,
                    out_w: primary.out_w,
                    in_w: primary.in_w,
                    grid: primary.grid,
                };
                let bucket = |point: &HistoryPoint| (point.ts_epoch / min_spacing).floor();
                let index = self
                    .trend_points
                    .partition_point(|old| bucket(old) < bucket(&point));
                match self.trend_points.get_mut(index) {
                    Some(old) if bucket(old) == bucket(&point) => {
                        if old.ts_epoch <= point.ts_epoch {
                            *old = point;
                        }
                    }
                    _ => self.trend_points.insert(index, point),
                }
                let first_live = self
                    .trend_points
                    .partition_point(|point| point.ts_epoch < now - span);
                if first_live != 0 {
                    self.trend_points.drain(..first_live);
                    self.trend_selected = self
                        .trend_selected
                        .map(|idx| idx.saturating_sub(first_live));
                }
                self.trend_last_sample = Some(sample);
            }
        }
        self.status = Some(status);
        if self.connected {
            if device_changed {
                self.refresh_trend(true);
                if self.page == Page::History {
                    self.refresh_history_data(true);
                }
            }
            if device_changed
                || grid_changed
                || (self.visible
                    && self.page == Page::Dashboard
                    && now - self.last_uptime_query >= 1800.0)
            {
                self.refresh_uptime(true, now);
            }
        }
    }

    fn process_reply(&mut self, purpose: Purpose, reply: Result<IpcPayload, String>, now: f64) {
        let quiet = self.requests.remove(&purpose).unwrap_or(false);
        if matches!(purpose, Purpose::Trend(_, generation) | Purpose::History(_, generation)
            | Purpose::Uptime(generation) if generation != self.data_generation)
        {
            return;
        }
        match purpose {
            Purpose::Cancel => self.cancelling = false,
            Purpose::Drill => self.drill_pending = false,
            Purpose::Scan => self.scan_pending = false,
            Purpose::Notify => self.notify_pending = false,
            Purpose::Doctor => self.doctor_pending = false,
            Purpose::Stop | Purpose::StopAndExit => self.stop_pending = false,
            _ => {}
        }
        let payload = match reply {
            Ok(payload) => payload,
            Err(error) => {
                if !quiet {
                    self.tell(Err(error));
                }
                return;
            }
        };
        match (purpose, payload) {
            (Purpose::Refresh, IpcPayload::Status(status)) => {
                self.set_status(Box::new(status), now)
            }
            (Purpose::Trend(index, _), IpcPayload::History(mut history))
                if index == self.trend_window =>
            {
                if let Some(last) = history.points.last() {
                    let updates = self
                        .trend_points
                        .partition_point(|point| point.ts_epoch <= last.ts_epoch);
                    history.points.extend(self.trend_points.drain(updates..));
                } else {
                    history.points.append(&mut self.trend_points);
                }
                self.trend_points = history.points;
                self.trend_selected = None;
            }
            (Purpose::History(index, _), IpcPayload::History(history))
                if index == self.history_window =>
            {
                self.history = Some(history);
            }
            (Purpose::Trend(..) | Purpose::History(..), IpcPayload::History(_)) => {}
            (Purpose::Uptime(_), IpcPayload::History(history)) => self.uptime = Some(history),
            (Purpose::Events, IpcPayload::Events(events)) => {
                merge_records(&mut self.events, events, EVENT_LIMIT, |event| {
                    (event.ts_epoch, event.id)
                });
            }
            (Purpose::Audit | Purpose::Notify, IpcPayload::NotifyAudit(audit)) => {
                if purpose == Purpose::Notify {
                    let sent = !audit.is_empty()
                        && audit.iter().all(|record| {
                            record.success
                                && record
                                    .results
                                    .iter()
                                    .all(|delivery| delivery.status == "ok")
                        });
                    self.tell(if sent {
                        Ok("测试通知发送成功".into())
                    } else {
                        Err("测试通知部分/全部失败".into())
                    });
                }
                merge_records(&mut self.audit, audit, AUDIT_LIMIT, |record| {
                    (record.ts_epoch, record.id)
                });
            }
            (Purpose::Scan, IpcPayload::BleScan(devices)) => self.ble_devices = devices,
            (Purpose::Doctor, IpcPayload::Doctor(report)) => self.doctor = Some(report),
            (Purpose::StopAndExit, IpcPayload::Ack { .. }) => self.force_exit = true,
            (purpose, IpcPayload::Ack { message }) => {
                if matches!(
                    purpose,
                    Purpose::Cancel | Purpose::Drill | Purpose::SwitchSource
                ) && self.connected
                {
                    self.query(Purpose::Refresh, IpcRequest::GetStatus, true);
                }
                if !message.is_empty() {
                    self.tell(Ok(message));
                }
            }
            _ if quiet => {}
            _ => self.tell(Err("后台返回了意外的响应类型".into())),
        }
    }

    fn drain_updates(&mut self, now: f64) {
        let inbox = self.client.drain();
        if !inbox.connected {
            self.connected = false;
        }
        if let Some(config) = inbox.config {
            match config {
                Ok((config, warnings)) => {
                    self.config = *config;
                    self.config_ready = true;
                    self.secret_warnings = warnings;
                    if !self.mini_overridden {
                        self.mini_visible = self.config.ui.mini_bar;
                    }
                    if !inbox.connected {
                        self.refresh_events(true);
                    }
                }
                Err(error) => self.config_error = Some(error),
            }
        }
        if let Some(status) = inbox.latest_status {
            self.set_status(Box::new(status), now);
        }
        if inbox.connected && inbox.reconnected {
            self.on_connected(now);
        }
        if !inbox.device_events.is_empty() {
            merge_records(
                &mut self.events,
                inbox.device_events,
                EVENT_LIMIT,
                |event| (event.ts_epoch, event.id),
            );
        }
        if !inbox.notify_audits.is_empty() {
            merge_records(
                &mut self.audit,
                inbox.notify_audits,
                AUDIT_LIMIT,
                |record| (record.ts_epoch, record.id),
            );
        }
        let overflow = (self.logs.len() + inbox.log_lines.len()).saturating_sub(LOG_LIMIT);
        if overflow != 0 {
            drop(self.logs.drain(..overflow));
        }
        self.logs.extend(inbox.log_lines.into_iter().map(|line| {
            let ipc_client::LogEntry {
                ts_epoch,
                level,
                target,
                message,
            } = line;
            let time = widgets::local_time(ts_epoch, "%H:%M:%S");
            let message = message.replace(['\r', '\n'], " ");
            LogEntry {
                text: format!("{time}  {level:<5}  {target}  {message}"),
                level,
            }
        }));
        if let Some((ok, error)) = inbox.config_reloaded {
            if !ok {
                self.tell(Err(error.unwrap_or_else(|| "后台配置重载失败".into())));
            } else if !self.file_pending {
                self.tell(Ok("后台配置已重载".into()));
            }
        }
        if let Some(error) = inbox.background_error {
            self.tell(Err(error));
        }
        for reply in inbox.rpc_results {
            match reply.result {
                CommandResult::Reply(purpose, result) => self.process_reply(purpose, *result, now),
                CommandResult::Saved(result) => {
                    self.file_pending = false;
                    self.tell(match result {
                        Ok(None) => Ok("配置已保存并重载".into()),
                        Ok(Some(error)) => Err(format!("配置已保存 · 后台重载失败 · {error}")),
                        Err(error) => Err(error),
                    });
                }
                CommandResult::Encrypted(result) => {
                    self.file_pending = false;
                    self.tell(result);
                }
                CommandResult::Message(result) => self.tell(result),
            }
        }
    }

    fn restore(&mut self, ctx: &egui::Context) {
        self.visible = true;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn tray_actions(&mut self, ctx: &egui::Context, now: f64) {
        let Some(tray) = &self.tray else { return };
        for action in tray.poll() {
            match action {
                TrayAction::Show => self.restore(ctx),
                TrayAction::ToggleMini => {
                    self.mini_overridden = true;
                    self.mini_visible = !self.mini_visible;
                    self.config.ui.mini_bar = self.mini_visible;
                }
                TrayAction::Cancel => self.cancel_shutdown(now),
                TrayAction::Start => self.start_daemon(),
                TrayAction::Stop => self.stop_daemon(false),
                TrayAction::Doctor => {
                    self.navigate(Page::Settings);
                    self.settings_tab = 2;
                    self.restore(ctx);
                    self.run_doctor(false);
                }
                TrayAction::Exit => self.force_exit = true,
                TrayAction::ExitAll => self.stop_daemon(true),
            }
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = self.status.as_ref().map_or_else(
            || format!("{TITLE} · 等待后台守护"),
            |status| {
                let primary = &status.primary;
                let state = if !self.connected {
                    "守护已断开"
                } else if primary.offline {
                    "设备离线"
                } else {
                    "监控中"
                };
                let grid = if self.connected {
                    primary.grid
                } else {
                    Grid::Unknown
                };
                format!(
                    "{TITLE} · {state}  电量 {}  负载 {}  供电: {}",
                    widgets::value(primary.soc, 0, "%"),
                    widgets::value(primary.out_w, 0, "W"),
                    grid.zh_text()
                )
            },
        );
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn sidebar(&mut self, ctx: &egui::Context, palette: &Palette) {
        let width = if self.collapsed { 52.0 } else { 192.0 };
        egui::SidePanel::left("navigation")
            .exact_width(width)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(palette.panel)
                    .stroke(Stroke::new(1.0_f32, palette.border))
                    .inner_margin(egui::Margin::symmetric(9, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if !self.collapsed {
                        ui.label(widgets::mono("RIVER 3", 18.0, palette.text_primary).strong());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(if self.collapsed { "›" } else { "‹" })
                            .on_hover_text(if self.collapsed {
                                "展开导航"
                            } else {
                                "收起导航"
                            })
                            .clicked()
                        {
                            self.collapsed = !self.collapsed;
                        }
                    });
                });
                ui.add_space(14.0);
                for page in [Page::Dashboard, Page::History, Page::Power, Page::Notify] {
                    self.nav_button(ui, page, palette);
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    let (text, color) = if self.connected {
                        ("● 守护在线", palette.green)
                    } else {
                        ("● 守护离线", palette.amber)
                    };
                    ui.label(
                        RichText::new(if self.collapsed { "●" } else { text })
                            .size(12.0)
                            .color(color),
                    )
                    .on_hover_text(text);
                    let (mode, short) = if self.dark {
                        ("浅色", "☼")
                    } else {
                        ("深色", "☾")
                    };
                    if ui
                        .small_button(if self.collapsed { short } else { mode })
                        .on_hover_text(mode)
                        .clicked()
                    {
                        self.config.ui.theme = if self.dark { "light" } else { "dark" }.into();
                    }
                    ui.separator();
                    self.nav_button(ui, Page::Settings, palette);
                });
            });
    }

    fn nav_button(&mut self, ui: &mut egui::Ui, page: Page, palette: &Palette) {
        let (symbol, label) = page.nav();
        let text = if self.collapsed {
            symbol.into()
        } else {
            format!("{symbol}   {label}")
        };
        let selected = self.page == page;
        let color = if selected {
            palette.blue
        } else {
            palette.text_secondary
        };
        let button = egui::Button::new(RichText::new(text).color(color))
            .selected(selected)
            .frame(selected);
        if ui
            .add_sized([ui.available_width(), 34.0], button)
            .on_hover_text(label)
            .clicked()
        {
            self.navigate(page);
        }
    }

    fn content(&mut self, ctx: &egui::Context, palette: &Palette, now: f64) {
        self.sidebar(ctx, palette);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.canvas)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                let cancel = self.status.as_ref().is_some_and(|status| {
                    let mut clicked = false;
                    let mut shutdown = status.shutdown.clone();
                    shutdown.cancel_available &= self.connected;
                    widgets::shutdown_banner(ui, palette, &shutdown, now, self.cancelling, || {
                        clicked = true
                    });
                    clicked
                });
                if cancel {
                    self.cancel_shutdown(now);
                }
                if let Some(error) = &self.config_error {
                    ui.label(RichText::new(error).color(palette.red));
                }
                if !self.secret_warnings.is_empty() {
                    ui.collapsing(
                        RichText::new("配置凭据读取警告").color(palette.amber),
                        |ui| {
                            for warning in &self.secret_warnings {
                                ui.label(warning);
                            }
                        },
                    );
                }
                let mut dismiss = false;
                if let Some((error, message)) = &self.message {
                    ui.horizontal(|ui| {
                        dismiss = ui.small_button("×").on_hover_text("关闭消息").clicked();
                        ui.label(RichText::new(message).color(if *error {
                            palette.red
                        } else {
                            palette.text_secondary
                        }));
                    });
                }
                if dismiss {
                    self.message = None;
                }
                egui::ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        Page::Dashboard => pages::dashboard::show(ui, self, palette, now),
                        Page::History => pages::history::show(ui, self, palette, now),
                        Page::Power => pages::power::show(ui, self, palette, now),
                        Page::Notify => pages::notify::show(ui, self, palette),
                        Page::Settings => pages::settings::show(ui, self, palette),
                    });
            });
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = epoch_now();
        self.drain_updates(now);
        self.tray_actions(ctx, now);
        if self.force_exit {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if std::mem::take(&mut self.initial_visibility) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(self.visible));
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            if self.config.ui.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                self.visible = false;
                #[cfg(windows)]
                trim_working_set();
            } else {
                return;
            }
        }
        let minimized_now = ctx
            .input(|input| input.viewport().minimized)
            .unwrap_or(false);
        if minimized_now && !self.was_minimized {
            #[cfg(windows)]
            trim_working_set();
        }
        self.was_minimized = minimized_now;

        let dark = ThemeMode::parse(&self.config.ui.theme).is_dark(ctx);
        let palette = if dark {
            &Palette::DARK
        } else {
            &Palette::LIGHT
        };
        if dark != self.dark {
            theme::apply_theme(ctx, palette);
            self.dark = dark;
        }
        self.update_title(ctx);
        let can_cancel = self.can_cancel(now);
        if let Some(tray) = &mut self.tray {
            tray.update(
                self.status.as_deref(),
                self.connected,
                self.mini_visible,
                can_cancel,
                now,
            );
        }

        if self.visible {
            self.content(ctx, palette, now);
        }
        if self.mini_visible {
            let action = minibar::show(ctx, palette, self.status.as_deref(), self.connected, now);
            if action.show_main {
                self.restore(ctx);
            }
            if action.close {
                self.mini_overridden = true;
                self.mini_visible = false;
                self.config.ui.mini_bar = false;
                ctx.send_viewport_cmd_to(
                    egui::ViewportId::from_hash_of("river3_minibar"),
                    ViewportCommand::Close,
                );
            }
        }
        if let Some(status) = &self.status {
            if let Some(deadline) = widgets::active_deadline(&status.shutdown, now) {
                let remaining = deadline - now;
                let next_tick = remaining - (remaining.ceil() - 1.0);
                ctx.request_repaint_after(Duration::from_secs_f64(next_tick.clamp(0.01, 1.0)));
            } else if self.visible
                && self.page == Page::Dashboard
                && status.primary.sample_at_ms.is_some()
                && ctx.input(|input| input.viewport().minimized != Some(true))
            {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let canvas = if self.dark {
            Palette::DARK.canvas
        } else {
            Palette::LIGHT.canvas
        };
        canvas.to_normalized_gamma_f32()
    }
}

fn merge_records<T>(
    records: &mut Vec<T>,
    incoming: impl IntoIterator<Item = T>,
    limit: usize,
    key: impl Fn(&T) -> (f64, i64),
) {
    records.extend(incoming);
    records.sort_by(|a, b| {
        let (a_ts, a_id) = key(a);
        let (b_ts, b_id) = key(b);
        b_ts.total_cmp(&a_ts).then_with(|| b_id.cmp(&a_id))
    });
    let mut seen = HashSet::new();
    records.retain(|record| {
        let id = key(record).1;
        id <= 0 || seen.insert(id)
    });
    records.truncate(limit);
}

fn epoch_now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}
