#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod battery_panel;
mod health_window;
mod icons;
mod ipc_client;
mod live_display;
mod minibar;
mod pages;
#[cfg(windows)]
mod power_saver;
mod setup;
mod startup;
mod theme;
mod tray;
mod widgets;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

use clap::Parser;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect,
    ResizeDirection, RichText, Sense, Stroke, StrokeKind, UiBuilder, ViewportCommand,
};
use river3_core::grid::Grid;
use river3_ipc::{
    BleDeviceInfo, DaemonStatus, DoctorReport, EventRecord, HistoryPoint, HistoryResponse,
    IpcPayload, IpcRequest, NotifyAuditRecord,
};
use river3_storage::Config;

use icons::Icon;
use ipc_client::{CommandResult, IpcClient, Purpose, LOG_LIMIT};
use pages::settings::BleSort;
use theme::{ThemeMode, ThemePalette, CANVAS_PADDING, TOPBAR_HEIGHT};
use tray::{TrayAction, TrayController};

const TITLE: &str = "River3Monitor V3";
const TREND_WINDOWS: [(&str, f64); 3] = [("15m", 0.25), ("1h", 1.0), ("24h", 24.0)];
const HISTORY_WINDOWS: [(&str, f64); 4] =
    [("6h", 6.0), ("12h", 12.0), ("24h", 24.0), ("7d", 168.0)];
const EVENT_LIMIT: usize = 500;
const AUDIT_LIMIT: usize = 100;
const RESIZE_BORDER: f32 = 5.0;

#[derive(Parser)]
#[command(name = "river3-desktop", version, about = "River3Monitor V3 桌面仪表")]
struct Args {
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Read-only status window. Never launch a monitor or load credentials.
    #[arg(long, conflicts_with_all = ["minimized", "minibar"])]
    health: bool,
    /// Expected polling period for the read-only window, in seconds.
    #[arg(long, requires = "health", value_parser = clap::value_parser!(u64).range(1..=3600))]
    poll_seconds: Option<u64>,
    /// Inspect another explicitly named Task Scheduler registration.
    #[arg(long, requires = "health")]
    task_name: Option<String>,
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
    if args.health {
        let task = args
            .task_name
            .unwrap_or_else(|| river3_daemon::task_sched::DEFAULT_TASK_NAME.into());
        return health_window::run(path, args.poll_seconds.unwrap_or(10), task);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([1000.0, 660.0])
            .with_visible(!args.minimized)
            .with_icon(egui::IconData {
                rgba: tray::render_tray_icon_rgba(),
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
            #[cfg(windows)]
            let hwnd = {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                cc.window_handle().ok().and_then(|w| match w.as_raw() {
                    RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                    _ => None,
                })
            };
            #[cfg(not(windows))]
            let hwnd = None;
            Ok(Box::new(Desktop::new(
                &cc.egui_ctx,
                path,
                args.minimized,
                args.minibar,
                hwnd,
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
    const PRIMARY_NAV: [Self; 4] = [Self::Dashboard, Self::History, Self::Power, Self::Notify];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "实时状态",
            Self::History => "历史分析",
            Self::Power => "电源保护",
            Self::Notify => "通知告警",
            Self::Settings => "设置与工具",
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
    cached_identity: bool,
    active_poll: u64,
    saving_poll: Option<u64>,
    file_pending: bool,
    tray: Option<TrayController>,
    root_hwnd: Option<isize>,
    #[cfg(windows)]
    battery_panel: Option<battery_panel::Handle>,
    mini_actions: std::sync::Arc<std::sync::Mutex<minibar::MiniAction>>,
    visible: bool,
    initial_visibility: bool,
    force_exit: bool,
    mini_visible: bool,
    mini_overridden: bool,
    dark: bool,
    page: Page,
    connected: bool,
    status: Option<Box<DaemonStatus>>,
    live_display: live_display::LiveDisplay,
    startup: startup::Startup,
    registering: bool,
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
    fn new(
        ctx: &egui::Context,
        path: PathBuf,
        minimized: bool,
        minibar: bool,
        hwnd: Option<isize>,
    ) -> Self {
        theme::install_fonts(ctx);
        icons::install(ctx);
        let dark = ThemeMode::Auto.is_dark(ctx);
        theme::apply_theme(ctx, ThemePalette::for_mode(dark));

        let (tray, message) = match TrayController::new(ctx, hwnd) {
            Ok(tray) => (Some(tray), None),
            Err(error) => (None, Some((true, error))),
        };
        let visible = !minimized || tray.is_none();
        let client = IpcClient::new(path.clone(), ctx.clone(), hwnd);
        Self {
            client,
            path,
            tray,
            root_hwnd: hwnd,
            #[cfg(windows)]
            battery_panel: None,
            mini_actions: Default::default(),
            visible,
            message,
            dark,
            config: Config::default(),
            config_ready: false,
            cached_identity: false,
            active_poll: 10,
            saving_poll: None,
            file_pending: false,
            initial_visibility: true,
            force_exit: false,
            was_minimized: minimized,
            mini_visible: minibar,
            mini_overridden: minibar,
            page: Page::Dashboard,
            connected: false,
            status: None,
            live_display: live_display::LiveDisplay::default(),
            startup: startup::Startup::default(),
            registering: false,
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

    fn can_start(&self) -> bool {
        !self.connected
            && self.config_ready
            && self.config_error.is_none()
            && self.secret_warnings.is_empty()
            && !self.file_pending
            && !self.stop_pending
            && river3_transport::setup::check_source(&self.config, self.cached_identity).is_ok()
    }

    fn start_or_review(&mut self) {
        // Never silently arm an existing configuration from a compact surface.
        if !self.can_start() || self.config.safety.auto_shutdown {
            self.settings_tab = if self.can_start() { 2 } else { 0 };
            self.navigate(Page::Settings);
        } else {
            self.start_daemon();
        }
    }

    fn start_daemon(&mut self) {
        if !self.can_start() {
            return;
        }
        let result = self.client.start_daemon(self.config.safety.auto_shutdown);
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

    fn save_ui(&mut self, previous: river3_storage::config::UiConfig) {
        if self.config.ui == previous {
            return;
        }
        let result = if !self.config_ready || self.file_pending {
            Err("请等当前配置操作完成再修改外观".to_owned())
        } else {
            Config::save_ui_atomic(&self.path, &self.config.ui)
                .map_err(|err| format!("外观设置未保存 · {err}"))
        };
        if let Err(error) = result {
            self.config.ui = previous;
            self.mini_visible = self.config.ui.mini_bar;
            self.tell(Err(error));
        }
    }

    fn save_button(&mut self, ui: &mut egui::Ui) {
        let palette = ThemePalette::for_mode(self.dark);
        let label = if self.file_pending {
            "正在处理…"
        } else if self.connected {
            "保存并重载"
        } else {
            "仅保存配置"
        };
        let enabled = self.config_ready && self.secret_warnings.is_empty() && !self.file_pending;
        let fill = if enabled {
            palette.pill_bg(palette.accent_ok)
        } else {
            palette.bg_elevated
        };
        let stroke = if enabled {
            palette.pill_border(palette.accent_ok)
        } else {
            palette.border_hairline
        };
        let fg = if enabled {
            palette.pill_fg(palette.accent_ok)
        } else {
            palette.text_muted
        };
        let button = egui::Button::new(theme::heading_text(label, 13.0, fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, stroke))
            .corner_radius(CornerRadius::same(7))
            .min_size(vec2(96.0, 30.0));
        if ui.add_enabled(enabled, button).clicked() {
            self.submit_config(if self.connected {
                ipc_client::SaveAction::Reload
            } else {
                ipc_client::SaveAction::Store
            });
        }
    }

    fn submit_config(&mut self, action: ipc_client::SaveAction) {
        if !self.config_ready || !self.secret_warnings.is_empty() || self.file_pending {
            self.tell(Err("配置不可写或保存中。请先处理配置警告。".into()));
            return;
        }
        match self.client.save(self.config.clone(), action) {
            Ok(()) => {
                self.file_pending = true;
                self.saving_poll = Some(self.config.monitor.poll_seconds);
            }
            Err(error) => self.tell(Err(error)),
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
        self.live_display.record(
            self.status.as_deref(),
            &status,
            Instant::now(),
            now,
            self.active_poll,
        );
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
            self.live_display.disconnected();
        }
        if let Some(config) = inbox.config {
            match config {
                Ok((config, warnings, cached)) => {
                    self.cached_identity = cached;
                    self.config = *config;
                    self.config_ready = true;
                    self.active_poll = self.config.monitor.poll_seconds;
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
        if inbox.reconnected {
            self.live_display.disconnected();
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
                CommandResult::Registered(result) => {
                    self.registering = false;
                    self.startup.refresh();
                    self.tell(result);
                }
                CommandResult::Saved(result) => {
                    self.file_pending = false;
                    if let Some(poll) = self.saving_poll.take().filter(|_| result.is_ok()) {
                        self.active_poll = poll;
                    }
                    self.tell(result);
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
                #[cfg(windows)]
                TrayAction::BatteryPanel(x, y) => {
                    let previous = self.battery_panel.take();
                    let already_closed = previous.as_ref().is_none_or(|p| p.take_exit().is_some());
                    if let Some(panel) = previous {
                        ctx.send_viewport_cmd_to(panel.viewport(), ViewportCommand::Visible(false));
                        ctx.send_viewport_cmd_to(panel.viewport(), ViewportCommand::Close);
                    }
                    if already_closed {
                        self.battery_panel = Some(battery_panel::Handle::new((x, y)));
                    }
                }
                TrayAction::ToggleMini => {
                    let previous = self.config.ui.clone();
                    self.mini_overridden = true;
                    self.mini_visible = !self.mini_visible;
                    self.config.ui.mini_bar = self.mini_visible;
                    self.save_ui(previous);
                }
                TrayAction::Cancel => self.cancel_shutdown(now),
                TrayAction::Start => {
                    if !self.can_start() || self.config.safety.auto_shutdown {
                        self.restore(ctx);
                    }
                    self.start_or_review();
                }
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

    fn live_view(&self) -> live_display::View<'_> {
        self.live_display.view(
            self.status.as_ref().map(|s| &s.primary),
            self.connected,
            Instant::now(),
            self.active_poll,
        )
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let view = self.live_view();
        let (grid, soc, watts) = view
            .live
            .map_or((Grid::Unknown, None, None), |s| (s.grid, s.soc, s.out_w));
        let title = if self.config_ready
            && !self.connected
            && setup::unconfigured(&self.config)
            && self.secret_warnings.is_empty()
        {
            format!("{TITLE} · 等待设置 · 尚未监控")
        } else {
            format!(
                "{TITLE} · {} · {}  电量 {}  负载 {}  供电: {}",
                view.label,
                self.startup.label(),
                widgets::value(soc, 0, "%"),
                widgets::value(watts, 0, "W"),
                grid.zh_text(),
            )
        };
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn brand_identity(&self) -> (String, String, Color32) {
        let palette = ThemePalette::for_mode(self.dark);
        if self.page == Page::Settings && self.settings_tab == 2 {
            // A support screen should not put a device name or serial in the title bar.
            let tint = if self.live_view().live.is_some() {
                palette.accent_output
            } else {
                palette.accent_warn
            };
            return (
                "River3Monitor".into(),
                format!("v{}", env!("CARGO_PKG_VERSION")),
                tint,
            );
        }
        let name = self
            .status
            .as_ref()
            .map(|s| s.primary.device_name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or("RIVER 3")
            .to_string();
        let sn = self
            .status
            .as_ref()
            .map(|s| s.primary.device_id.trim())
            .filter(|id| !id.is_empty() && !id.eq_ignore_ascii_case(&name))
            .or_else(|| {
                let configured = self.config.ecoflow.device_sn.trim();
                (!configured.is_empty()).then_some(configured)
            })
            .unwrap_or("等待设备连接")
            .to_string();
        let dot_color = match self.live_view().live.map(|s| s.grid) {
            Some(Grid::Offline) => palette.accent_danger,
            Some(Grid::Online) => palette.accent_ok,
            _ => palette.accent_warn,
        };
        (name, sn, dot_color)
    }

    fn topbar(&mut self, ctx: &egui::Context, palette: &ThemePalette) {
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let (device_name, device_sn, dot_color) = self.brand_identity();
        let age_text = self.live_view().age_text();
        let daemon_tooltip = self
            .status
            .as_ref()
            .filter(|_| self.connected)
            .map(|s| {
                format!(
                    "守护 v{} · PID {} · 运行 {}s\n{age_text}",
                    s.version, s.pid, s.uptime_secs
                )
            })
            .unwrap_or_else(|| format!("后台守护未连接\n{age_text}"));

        let daemon_tooltip = format!(
            "{daemon_tooltip}\n{}\n{}\nEcoFlow-River3-Monitor",
            self.live_view().label,
            self.startup.detail()
        );
        egui::TopBottomPanel::top("integrated_topbar")
            .exact_height(TOPBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(palette.bg_surface)
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();
                let painter = ui.painter();

                // Bottom 1px hairline border across full titlebar width.
                painter.hline(
                    bar_rect.x_range(),
                    bar_rect.bottom() - 0.5,
                    Stroke::new(1.0_f32, palette.border_hairline),
                );

                // --- 1. Right utility & window control strip (measured first to prevent overlap) ---
                let right_w = 268.0_f32.min((bar_rect.width() * 0.42).max(200.0));
                let right_rect = Rect::from_min_max(
                    pos2(bar_rect.right() - right_w - 10.0, bar_rect.top()),
                    pos2(bar_rect.right() - 10.0, bar_rect.bottom()),
                );

                // --- 2. Centered recessed capsule segmented navigation (constrained inside free span) ---
                let brand_min_right = bar_rect.left() + 178.0;
                let max_nav_w = (right_rect.left() - brand_min_right - 16.0).max(220.0);
                let pill_w = 348.0_f32.min(max_nav_w);
                let pill_h = 32.0;
                let half = pill_w * 0.5;
                let min_cx = brand_min_right + 8.0 + half;
                let max_cx = (right_rect.left() - 8.0 - half).max(min_cx);
                let nav_cx = bar_rect.center().x.clamp(min_cx, max_cx);
                let nav_rect =
                    Rect::from_center_size(pos2(nav_cx, bar_rect.center().y), vec2(pill_w, pill_h));

                // --- 3. Titlebar-wide background drag / double-click handler (behind interactive controls) ---
                let drag_area = Rect::from_min_max(
                    pos2(
                        bar_rect.left() + RESIZE_BORDER,
                        bar_rect.top() + RESIZE_BORDER,
                    ),
                    pos2(
                        (bar_rect.right() - RESIZE_BORDER).max(bar_rect.left() + RESIZE_BORDER),
                        bar_rect.bottom(),
                    ),
                );
                if drag_area.width() > 4.0 && drag_area.height() > 4.0 {
                    let bg_resp = ui.interact(
                        drag_area,
                        ui.id().with("titlebar-bg-drag"),
                        Sense::click_and_drag(),
                    );
                    if bg_resp.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                    if bg_resp.double_clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                    }
                }

                // --- Paint Left Brand: Breathing status dot (crisp non-glowing in light mode) + bold RIVER 3 + monospace SN ---
                let dot_center = pos2(bar_rect.left() + 26.0, bar_rect.center().y);
                if palette.is_dark {
                    let pulse =
                        ((ui.input(|i| i.time) * 2.2).sin() as f32 * 0.5 + 0.5).clamp(0.0, 1.0);
                    painter.circle_filled(
                        dot_center,
                        9.5 + 1.5 * pulse,
                        ThemePalette::with_alpha(dot_color, 0.14 + 0.14 * pulse),
                    );
                    painter.circle_filled(
                        dot_center,
                        6.2,
                        ThemePalette::with_alpha(dot_color, 0.30),
                    );
                } else {
                    painter.circle_filled(dot_center, 7.5, palette.pill_bg(dot_color));
                }
                painter.circle_filled(dot_center, 4.0, dot_color);

                let text_x = dot_center.x + 16.0;
                let text_clip = Rect::from_min_max(
                    pos2(text_x, bar_rect.top() + 2.0),
                    pos2(
                        (nav_rect.left() - 12.0).max(text_x + 40.0),
                        bar_rect.bottom() - 2.0,
                    ),
                );
                let brand_painter = painter.with_clip_rect(text_clip);
                brand_painter.text(
                    pos2(text_x, bar_rect.center().y - 7.5),
                    Align2::LEFT_CENTER,
                    &device_name,
                    theme::heading_font(14.5),
                    palette.text_primary,
                );
                brand_painter.text(
                    pos2(text_x, bar_rect.center().y + 8.5),
                    Align2::LEFT_CENTER,
                    &device_sn,
                    theme::mono_font(10.5),
                    palette.text_muted,
                );

                // --- Paint & Handle Center Capsule Segmented Navigation ---
                painter.rect(
                    nav_rect,
                    CornerRadius::same(16),
                    palette.recessed_track(),
                    Stroke::new(1.0_f32, palette.border_hairline),
                    StrokeKind::Inside,
                );
                let inner_nav = nav_rect.shrink2(vec2(4.0, 3.0));
                let item_w = inner_nav.width() / Page::PRIMARY_NAV.len() as f32;
                let mut clicked_page = None;
                for (idx, page) in Page::PRIMARY_NAV.into_iter().enumerate() {
                    let item_rect = Rect::from_min_size(
                        pos2(inner_nav.left() + idx as f32 * item_w, inner_nav.top()),
                        vec2(item_w, inner_nav.height()),
                    );
                    let resp =
                        ui.interact(item_rect, ui.id().with(("top-nav", idx)), Sense::click());
                    let active = self.page == page;
                    let hovered = resp.hovered();
                    if active {
                        painter.rect(
                            item_rect,
                            CornerRadius::same(13),
                            palette.nav_active_bg(),
                            Stroke::new(1.0_f32, palette.nav_active_border()),
                            StrokeKind::Inside,
                        );
                    } else if hovered {
                        painter.rect_filled(
                            item_rect,
                            CornerRadius::same(13),
                            ThemePalette::with_alpha(palette.bg_hover, 0.55),
                        );
                    }

                    let font = if active {
                        theme::heading_font(12.5)
                    } else {
                        theme::body_font(12.5)
                    };
                    let fg = if active || hovered {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    };
                    let galley = painter.layout_no_wrap(page.label().to_string(), font, fg);
                    if active {
                        let dot_r = 2.8;
                        let gap = 6.0;
                        let total_w = dot_r * 2.0 + gap + galley.size().x;
                        let start_x = item_rect.center().x - total_w * 0.5;
                        painter.circle_filled(
                            pos2(start_x + dot_r, item_rect.center().y),
                            dot_r,
                            palette.accent_ok,
                        );
                        painter.galley(
                            pos2(
                                start_x + dot_r * 2.0 + gap,
                                item_rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            fg,
                        );
                    } else {
                        painter.galley(
                            pos2(
                                item_rect.center().x - galley.size().x * 0.5,
                                item_rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            fg,
                        );
                    }
                    if resp.clicked() {
                        clicked_page = Some(page);
                    }
                }
                if let Some(page) = clicked_page {
                    self.navigate(page);
                }

                // --- Right Utility Strip: Daemon Pill + Settings + Theme + Window Controls ---
                ui.allocate_new_ui(
                    UiBuilder::new()
                        .max_rect(right_rect)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        // Close button
                        if icons::icon_button(
                            ui,
                            Icon::Close,
                            14.0,
                            28.0,
                            palette.text_secondary,
                            false,
                            Color32::TRANSPARENT,
                            palette.accent_danger,
                            Color32::WHITE,
                            None,
                            if self.config.ui.close_to_tray && self.tray.is_some() {
                                "最小化到托盘"
                            } else {
                                "关闭窗口"
                            },
                        )
                        .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }

                        // Maximize / Restore button
                        let (max_icon, max_tip) = if is_maximized {
                            (Icon::Restore, "还原窗口")
                        } else {
                            (Icon::Square, "最大化窗口")
                        };
                        if icons::icon_button(
                            ui,
                            max_icon,
                            13.0,
                            28.0,
                            palette.text_secondary,
                            false,
                            Color32::TRANSPARENT,
                            palette.bg_hover,
                            palette.text_primary,
                            None,
                            max_tip,
                        )
                        .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                        }

                        // Minimize button
                        if icons::icon_button(
                            ui,
                            Icon::Minus,
                            14.0,
                            28.0,
                            palette.text_secondary,
                            false,
                            Color32::TRANSPARENT,
                            palette.bg_hover,
                            palette.text_primary,
                            None,
                            "最小化",
                        )
                        .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }

                        // Hairline divider between utility icons & window controls
                        let (sep, _) = ui.allocate_exact_size(vec2(6.0, 16.0), Sense::hover());
                        ui.painter().vline(
                            sep.center().x,
                            sep.y_range(),
                            Stroke::new(1.0_f32, palette.border_hairline),
                        );

                        // Theme toggle button (Sun in dark mode, Moon in light mode)
                        let (theme_icon, theme_tip) = if self.dark {
                            (Icon::Sun, "切换至浅色主题")
                        } else {
                            (Icon::Moon, "切换至深色主题")
                        };
                        if icons::icon_button(
                            ui,
                            theme_icon,
                            16.0,
                            30.0,
                            palette.text_secondary,
                            false,
                            Color32::TRANSPARENT,
                            palette.bg_elevated,
                            palette.text_primary,
                            Some(palette.border_hairline),
                            theme_tip,
                        )
                        .clicked()
                        {
                            let previous = self.config.ui.clone();
                            self.config.ui.theme = if self.dark { "light" } else { "dark" }.into();
                            self.save_ui(previous);
                        }

                        // Settings icon button (toggles Settings page)
                        let settings_active = self.page == Page::Settings;
                        if icons::icon_button(
                            ui,
                            Icon::Settings,
                            16.0,
                            30.0,
                            palette.text_secondary,
                            settings_active,
                            palette.bg_elevated,
                            palette.bg_elevated,
                            palette.text_primary,
                            Some(palette.border_hairline),
                            "设置与工具",
                        )
                        .clicked()
                        {
                            self.navigate(Page::Settings);
                        }

                        ui.add_space(4.0);

                        let check = self.setup_check();
                        let (status_text, status_accent) = match check.state {
                            'C' => ("检查配置", palette.accent_warn),
                            'F' => ("等待设置", palette.accent_warn),
                            'G' => ("市电待确认", palette.accent_warn),
                            'R' if !self.startup.healthy() => {
                                (self.startup.label(), palette.accent_warn)
                            }
                            'R' if check.count < 3 => ("核对采样", palette.accent_warn),
                            'R' => ("运行正常", palette.accent_ok),
                            _ => (self.live_view().label, palette.accent_warn),
                        };
                        if ui
                            .scope(|ui| {
                                widgets::semantic_pill(
                                    ui,
                                    palette,
                                    status_text,
                                    status_accent,
                                    true,
                                );
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_text(format!(
                                "{daemon_tooltip}\n{}\n点击查看诊断",
                                check.hint
                            ))
                            .clicked()
                        {
                            self.settings_tab = 2;
                            self.navigate(Page::Settings);
                        }
                    },
                );
            });
    }

    fn handle_frameless_resize(&self, ctx: &egui::Context, palette: &ThemePalette) {
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if is_maximized {
            return;
        }
        let screen = ctx.screen_rect();

        // Crisp 1px outer border around frameless window.
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("window-outer-border"),
        ))
        .rect_stroke(
            screen,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, palette.border_hairline),
            StrokeKind::Inside,
        );

        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let left = pos.x <= screen.left() + RESIZE_BORDER;
        let right = pos.x >= screen.right() - RESIZE_BORDER;
        let top = pos.y <= screen.top() + RESIZE_BORDER;
        let bottom = pos.y >= screen.bottom() - RESIZE_BORDER;

        let dir = match (left, right, top, bottom) {
            (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
            (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
            (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
            (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
            (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
            (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
            _ => None,
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
            }
        }
    }

    fn content(&mut self, ctx: &egui::Context, palette: &ThemePalette, now: f64) -> bool {
        self.topbar(ctx, palette);
        let mut animating = false;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.bg_canvas)
                    .inner_margin(Margin::same(CANVAS_PADDING)),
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
                    egui::Frame::new()
                        .fill(palette.pill_bg(palette.accent_danger))
                        .stroke(Stroke::new(
                            1.0_f32,
                            palette.pill_border(palette.accent_danger),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(icons::icon_16(Icon::AlertTriangle, palette.accent_danger));
                                ui.label(
                                    RichText::new(error)
                                        .color(palette.pill_fg(palette.accent_danger)),
                                );
                            });
                        });
                    ui.add_space(8.0);
                }

                if !self.secret_warnings.is_empty() {
                    egui::Frame::new()
                        .fill(palette.pill_bg(palette.accent_warn))
                        .stroke(Stroke::new(
                            1.0_f32,
                            palette.pill_border(palette.accent_warn),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.collapsing(
                                theme::heading_text(
                                    "配置凭据读取警告",
                                    13.0,
                                    palette.pill_fg(palette.accent_warn),
                                ),
                                |ui| {
                                    for warning in &self.secret_warnings {
                                        ui.label(theme::body_text(
                                            warning,
                                            12.5,
                                            palette.text_secondary,
                                        ));
                                    }
                                },
                            );
                        });
                    ui.add_space(8.0);
                }

                let mut dismiss = false;
                if let Some((error, message)) = &self.message {
                    let accent = if *error {
                        palette.accent_danger
                    } else {
                        palette.accent_ok
                    };
                    egui::Frame::new()
                        .fill(palette.pill_bg(accent))
                        .stroke(Stroke::new(1.0_f32, palette.pill_border(accent)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(theme::body_text(message, 12.5, palette.pill_fg(accent)));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icons::icon_button(
                                        ui,
                                        Icon::Close,
                                        13.0,
                                        22.0,
                                        palette.pill_fg(accent),
                                        false,
                                        Color32::TRANSPARENT,
                                        palette.bg_hover,
                                        palette.text_primary,
                                        None,
                                        "关闭消息",
                                    )
                                    .clicked()
                                    {
                                        dismiss = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(8.0);
                }
                if dismiss {
                    self.message = None;
                }

                egui::ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        Page::Dashboard => {
                            animating = pages::dashboard::show(ui, self, palette, now);
                        }
                        Page::History => pages::history::show(ui, self, palette, now),
                        Page::Power => pages::power::show(ui, self, palette, now),
                        Page::Notify => pages::notify::show(ui, self, palette),
                        Page::Settings => pages::settings::show(ui, self, palette),
                    });
            });

        self.handle_frameless_resize(ctx, palette);
        animating
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = epoch_now();
        self.drain_updates(now);
        self.startup.update(ctx, &self.path, self.root_hwnd);
        self.tray_actions(ctx, now);
        if self.force_exit && !self.file_pending {
            #[cfg(windows)]
            {
                // A hidden Winit parent can miss its second close repaint.
                // Drop the shell icon first, and exit only the desktop process.
                self.tray.take();
                std::process::exit(0);
            }
            #[cfg(not(windows))]
            {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
        }

        if std::mem::take(&mut self.initial_visibility) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(self.visible));
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            if self.file_pending && !(self.config.ui.close_to_tray && self.tray.is_some()) {
                self.force_exit = true;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else if self.config.ui.close_to_tray && self.tray.is_some() {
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
        let palette = ThemePalette::for_mode(dark);
        if dark != self.dark {
            theme::apply_theme(ctx, palette);
            self.dark = dark;
        }
        self.update_title(ctx);
        let can_cancel = self.can_cancel(now);
        let view = self.live_display.view(
            self.status.as_ref().map(|s| &s.primary),
            self.connected,
            Instant::now(),
            self.active_poll,
        );
        if let Some(tray) = &mut self.tray {
            tray.update(
                live_display::Surface {
                    view,
                    startup: self.startup.label(),
                },
                self.status.as_deref(),
                self.connected,
                self.mini_visible,
                can_cancel,
                now,
            );
        }

        #[cfg(windows)]
        if let Some(panel) = self.battery_panel.as_ref() {
            if let Some(show_main) = panel.take_exit() {
                let view = panel.viewport();
                self.battery_panel = None;
                ctx.send_viewport_cmd_to(view, ViewportCommand::Visible(false));
                ctx.send_viewport_cmd_to(view, ViewportCommand::Close);
                if show_main {
                    self.restore(ctx);
                }
            } else {
                panel.show(
                    ctx,
                    palette,
                    &self.live_view(),
                    self.startup.label(),
                    self.root_hwnd,
                );
            }
        }

        let mut animating = false;
        if self.visible {
            animating = self.content(ctx, palette, now);
        }
        if self.mini_visible {
            let action = self
                .mini_actions
                .lock()
                .ok()
                .map(|mut a| std::mem::take(&mut *a))
                .unwrap_or_default();
            if action.show_main {
                self.restore(ctx);
            }
            if action.close {
                let previous = self.config.ui.clone();
                self.mini_overridden = true;
                self.mini_visible = false;
                self.config.ui.mini_bar = false;
                self.save_ui(previous);
                ctx.send_viewport_cmd_to(
                    egui::ViewportId::from_hash_of("river3_minibar"),
                    ViewportCommand::Close,
                );
            }
        }

        if self.mini_visible {
            minibar::show(
                ctx,
                palette,
                self.status.as_deref(),
                live_display::Surface {
                    view: self.live_view(),
                    startup: self.startup.label(),
                },
                now,
                self.mini_actions.clone(),
                self.root_hwnd,
            );
        }

        let mut next_repaint: Option<Duration> = None;
        let mut schedule = |duration: Duration| {
            next_repaint = Some(next_repaint.map_or(duration, |cur| cur.min(duration)));
        };
        if let Some(status) = &self.status {
            if let Some(deadline) = widgets::active_deadline(&status.shutdown, now) {
                let remaining = deadline - now;
                let next_tick = remaining - (remaining.ceil() - 1.0);
                schedule(Duration::from_secs_f64(next_tick.clamp(0.01, 1.0)));
            }
        }
        if self.visible && !minimized_now {
            if self.page == Page::Dashboard && animating {
                // Throttled ~30fps repaint for smooth flowing light particles with minimal CPU.
                schedule(Duration::from_millis(33));
            } else if self.page == Page::Dashboard
                && self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.primary.sample_at_ms.is_some())
            {
                schedule(Duration::from_secs(1));
            }
        }
        let hidden = !self.visible || minimized_now;
        if hidden {
            if let Some(due) = self.startup.remaining() {
                schedule(due.max(Duration::from_millis(10)));
            }
        }
        // Repaint once at expiry even if IPC pushes stop. Do not poll a hidden window.
        if self.live_view().live.is_some() {
            if let Some(remaining) = self
                .live_display
                .remaining(Instant::now(), self.active_poll)
            {
                schedule(remaining.max(Duration::from_millis(10)));
            }
        }
        if let Some(delay) = next_repaint {
            if hidden {
                self.client.wake_after(delay);
            } else {
                ctx.request_repaint_after(delay);
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        ThemePalette::for_mode(self.dark)
            .bg_canvas
            .to_normalized_gamma_f32()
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

#[cfg(test)]
mod tests {
    use super::*;
    use river3_core::monitor::{LiveSnapshot, Source};
    use river3_ipc::{EventRecord, UptimeSlot};

    #[test]
    fn stale_dashboard_replaces_live_numbers_and_keeps_shutdown_deadline() {
        fn rendered_text(shape: &egui::Shape, output: &mut String) {
            match shape {
                egui::Shape::Text(text) => {
                    output.push_str(&text.galley.job.text);
                    output.push('\n');
                }
                egui::Shape::Vec(shapes) => {
                    for child in shapes {
                        rendered_text(child, output);
                    }
                }
                _ => {}
            }
        }

        let mut status: DaemonStatus =
            serde_json::from_str(include_str!("../tests/fixtures/live-display-status.json"))
                .unwrap();
        status.primary.out_w = Some(283.0);
        status.shutdown.active_deadline_epoch = Some(160.0);
        let mut tracker = live_display::LiveDisplay::default();
        let now = Instant::now();
        tracker.observe(None, &status, now, 1000.0);
        for (connected, label) in [(true, "监控中"), (false, "守护离线")] {
            let view = tracker.view(Some(&status.primary), connected, now, 10);
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            icons::install(&ctx);
            let palette = ThemePalette::for_mode(true);
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
                ..Default::default()
            };
            let output = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    widgets::energy_flow::show_energy_flow_card_with_label(
                        ui,
                        palette,
                        view.live,
                        connected,
                        view.label,
                        360.0,
                        || {},
                    );
                    widgets::gauges::show_system_metrics_card(
                        ui, palette, view.live, 600.0, connected, 240.0,
                    );
                });
            });
            let mut text = String::new();
            for shape in &output.shapes {
                rendered_text(&shape.shape, &mut text);
            }
            assert_eq!(view.label, label);
            assert_eq!(text.contains("283"), connected, "{text}");
            if !connected {
                assert!(text.contains("守护离线"), "{text}");
            }
            assert_eq!(
                widgets::active_deadline(&status.shutdown, 100.0),
                Some(160.0)
            );
        }
    }

    #[test]
    fn headless_bento_renders_dark_and_light_with_embedded_fonts_and_svgs() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        icons::install(&ctx);

        let snapshot = LiveSnapshot {
            device_id: "R651Z00000000000".into(),
            device_name: "RIVER 3".into(),
            ts_epoch: 1_765_000_000.0,
            sample_at_ms: Some(1_000),
            source: Source::Ble,
            source_generation: 1,
            grid: Grid::Online,
            observed_grid: Grid::Online,
            grid_text: "市电正常".into(),
            fresh: true,
            offline: false,
            outage_confirmed: false,
            soc: Some(100.0),
            in_w: Some(135.0),
            ac_in_w: Some(135.0),
            pv_w: Some(0.0),
            out_w: Some(135.0),
            voltage: Some(220.0),
            temp_c: Some(38.0),
            batt_vol: Some(26.4),
            charge: None,
            remain_min: Some(109.0),
            remain_text: "1h 49m".into(),
            updated_local: "2026-12-09 16:26:15".into(),
            shutdown_deadline_epoch: None,
        };
        let points = vec![
            HistoryPoint {
                ts_epoch: 1_764_999_400.0,
                soc: Some(100.0),
                out_w: Some(120.0),
                in_w: Some(122.0),
                grid: Grid::Online,
            },
            HistoryPoint {
                ts_epoch: 1_764_999_700.0,
                soc: Some(100.0),
                out_w: Some(148.0),
                in_w: Some(150.0),
                grid: Grid::Online,
            },
            HistoryPoint {
                ts_epoch: 1_765_000_000.0,
                soc: Some(100.0),
                out_w: Some(132.0),
                in_w: Some(132.3),
                grid: Grid::Online,
            },
        ];
        let slots: Vec<UptimeSlot> = (0..48)
            .map(|i| UptimeSlot {
                start_epoch: 1_764_913_600.0 + i as f64 * 1800.0,
                end_epoch: 1_764_915_400.0 + i as f64 * 1800.0,
                state: if i % 15 == 5 {
                    Grid::Offline
                } else if i < 6 {
                    Grid::Unknown
                } else {
                    Grid::Online
                },
                sample_count: if i < 6 { 0 } else { 30 },
            })
            .collect();
        let events = [
            EventRecord {
                id: 1,
                ts_epoch: 1_764_990_000.0,
                time_local: "2026-12-09 14:40:45".into(),
                device_id: "R651Z00000000000".into(),
                kind: "outage".into(),
                level: "error".into(),
                title: "停电".into(),
                body: "切换至电池供电（剩余电量：88%）".into(),
            },
            EventRecord {
                id: 2,
                ts_epoch: 1_764_990_700.0,
                time_local: "2026-12-09 14:52:10".into(),
                device_id: "R651Z00000000000".into(),
                kind: "recovery".into(),
                level: "info".into(),
                title: "市电恢复".into(),
                body: "恢复市电，开始充电（当前电量：92%）".into(),
            },
        ];

        for dark in [true, false] {
            let palette = ThemePalette::for_mode(dark);
            theme::apply_theme(&ctx, palette);
            let mut selected = None;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1240.0, 780.0))),
                ..Default::default()
            };
            let output = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let animating = widgets::energy_flow::show_energy_flow_card_with_label(
                        ui,
                        palette,
                        Some(&snapshot),
                        true,
                        "等待采样",
                        360.0,
                        || {},
                    );
                    assert!(animating);
                    let _ = widgets::oscilloscope::show_oscilloscope_card(
                        ui,
                        palette,
                        &points,
                        &mut selected,
                        0,
                        &TREND_WINDOWS,
                        false,
                        snapshot.in_w,
                        snapshot.out_w,
                        &snapshot.updated_local,
                        360.0,
                    );
                    widgets::gauges::show_system_metrics_card(
                        ui,
                        palette,
                        Some(&snapshot),
                        600.0,
                        true,
                        240.0,
                    );
                    widgets::uptime_timeline_bar(
                        ui,
                        palette,
                        Some("近 24 小时供电时间线"),
                        &slots,
                        Some(91.7),
                        46.0,
                        false,
                    );
                    widgets::event_table(ui, palette, "smoke-events", events.iter());
                    widgets::history_chart(ui, palette, &points);
                });
            });
            assert!(!output.shapes.is_empty());
        }
    }
}
