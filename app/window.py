"""主窗口：左侧导航、页面路由、状态总线与桌面迷你悬浮条。"""

from __future__ import annotations

from copy import deepcopy
from pathlib import Path

from PySide6.QtCore import QObject, QSignalBlocker, Qt, QThread, QTimer, Signal
from PySide6.QtGui import QAction, QIcon
from PySide6.QtWidgets import QApplication, QMenu, QSystemTrayIcon
from qfluentwidgets import (
    FluentWindow,
    InfoBar,
    InfoBarPosition,
    NavigationItemPosition,
    Theme,
    qconfig,
    setTheme,
    setThemeColor,
)

from app import APP_NAME
from app.resources import asset
from app.core.config_store import ConfigStore
from app.core.context import AppContext
from app.core.status import history_series, history_summary
from app.design import ICONS, apply_appearance, set_effects_level
from app.pages.dashboard import DashboardPage
from app.pages.history import HistoryPage
from app.pages.notify import NotifyPage
from app.pages.power import PowerPage
from app.pages.settings import SettingsPage
from app.widgets.minibar import MiniBar


class _HistoryLoader(QThread):
    ready = Signal(list, dict)

    def __init__(self, cfg: dict, base_dir: Path, parent=None):
        super().__init__(parent)
        self.cfg = deepcopy(cfg)
        self.base_dir = base_dir

    def run(self) -> None:
        try:
            points = history_series(24, cfg=self.cfg, base_dir=self.base_dir)
            stats = history_summary(24, cfg=self.cfg, base_dir=self.base_dir)
        except Exception:
            points, stats = [], {}
        self.ready.emit(points, stats)


class MainWindow(FluentWindow):
    def __init__(self, *, config_path: Path | None = None):
        super().__init__()
        self.ctx = AppContext(self, config_path=config_path)
        self._closing = False
        theme = str(self.ctx.cfg.get("ui", {}).get("theme", "auto"))
        accent = str(self.ctx.cfg.get("ui", {}).get("accent", "#0067c0"))
        setThemeColor(accent)
        apply_appearance(theme)
        self._color_scheme_connection = QApplication.styleHints().colorSchemeChanged.connect(
            self._on_system_color_scheme_changed
        )

        effects = str(self.ctx.cfg.get("ui", {}).get("effects", "smooth"))
        set_effects_level(effects)
        try:
            self.setMicaEffectEnabled(effects == "fancy")
        except Exception:
            pass

        try:
            self.stackedWidget.setAnimationEnabled(False)
        except Exception:
            pass

        self._history_loader: _HistoryLoader | None = None
        self._refresh_timer = QTimer(self)
        self._refresh_timer.setSingleShot(True)
        self._refresh_timer.setInterval(300)
        self._refresh_timer.timeout.connect(self._sync_status)

        self.setWindowTitle(APP_NAME)
        self.setMinimumSize(980, 660)
        self._sized = False

        self.navigationInterface.setExpandWidth(220)
        self.navigationInterface.setCollapsible(True)
        try:
            self.navigationInterface.setIndicatorAnimationEnabled(False)
            self.navigationInterface.setAcrylicEnabled(False)
        except Exception:
            pass

        self.dashboard = DashboardPage(self.ctx, self)
        self.history = HistoryPage(self.ctx, self)
        self.notify = NotifyPage(self.ctx, self)
        self.power = PowerPage(self.ctx, self)
        self.settings = SettingsPage(self.ctx, self)

        self.addSubInterface(self.dashboard, ICONS["dashboard"], "实时状态")
        self.addSubInterface(self.history, ICONS["history"], "历史分析")
        self.addSubInterface(self.notify, ICONS["notify"], "通知告警")
        self.addSubInterface(self.power, ICONS["power"], "电源保护")
        self.addSubInterface(self.settings, ICONS["settings"], "设置与工具", NavigationItemPosition.BOTTOM)

        self.ctx.toast.connect(self._show_toast)
        self.ctx.statusChanged.connect(self._schedule_status_refresh)
        self.ctx.configChanged.connect(self.sync_ui_flags)
        self.mini_bar: MiniBar | None = None
        self._force_exit = False
        self._tray_tip_shown = False
        self._setup_tray()

        self._sync_status()
        self._refresh_chart()
        self.sync_ui_flags()

    def _updateBackgroundColor(self):
        # The title bar and sidebar show this shared window background.
        self.backgroundColorAni.stop()
        self.setBackgroundColor(self._normalBackgroundColor())

    def _onThemeChangedFinished(self):
        super()._onThemeChangedFinished()
        self._updateBackgroundColor()

    def _on_system_color_scheme_changed(self):
        if self._closing:
            return
        if qconfig.themeMode.value == Theme.AUTO:
            previous = qconfig.theme
            qconfig.theme = Theme.AUTO
            if qconfig.theme != previous:
                qconfig.themeChanged.emit(Theme.AUTO)
                setTheme(Theme.AUTO)

    def _show_toast(self, level: str, message: str) -> None:
        factory = {
            "info": InfoBar.info,
            "success": InfoBar.success,
            "warning": InfoBar.warning,
            "error": InfoBar.error,
        }.get(level, InfoBar.info)
        factory(
            title="",
            content=message,
            orient=Qt.Orientation.Horizontal,
            isClosable=True,
            position=InfoBarPosition.BOTTOM_RIGHT,
            duration=3500,
            parent=self,
        )

    def _schedule_status_refresh(self) -> None:
        if not self._closing:
            self._refresh_timer.start()

    def _sync_status(self) -> None:
        status = self.ctx.status
        running = self.ctx.monitor_running()
        grid = status.grid or "未知"
        if running:
            state_text = "监控运行中"
        elif status.background_active:
            state_text = "计划任务监控中"
        else:
            state_text = "未运行"

        parts = [state_text]
        if status.soc is not None:
            parts.append(f"电量 {status.soc:.0f}%")
        if status.out_w is not None:
            parts.append(f"负载 {status.out_w:.0f} W")
        parts.append(f"供电: {grid}")

        title = f"{APP_NAME} · " + "  ".join(parts)
        if title != self.windowTitle():
            self.setWindowTitle(title)
        self.dashboard.refresh()
        if self.mini_bar is not None:
            self.mini_bar.refresh()

        if hasattr(self, "act_tray_status"):
            summary = f"供电: {grid}"
            if status.soc is not None:
                summary += f" · 电量 {status.soc:.0f}%"
            if status.out_w is not None:
                summary += f" · 负载 {status.out_w:.0f}W"
            self.act_tray_status.setText(summary)
            self._tray_normal_tooltip = f"{APP_NAME}\n{summary}\n状态: {state_text}"
            self._refresh_tray_tooltip()
            self.act_tray_monitor.setText("停止独立监控" if running else "启动独立监控")

    def _refresh_tray_tooltip(self) -> None:
        tooltip = self._tray_normal_tooltip
        if self.ctx.shutdown_deadline is not None:
            tooltip = f"即将关机\n{tooltip}"
        if self.tray_icon.toolTip() != tooltip:
            self.tray_icon.setToolTip(tooltip)

    def _setup_tray(self) -> None:
        icon_path = asset("app.ico")
        if not icon_path.exists():
            icon_path = asset("app.png")
        icon = QIcon(str(icon_path)) if icon_path.exists() else self.windowIcon()
        self.setWindowIcon(icon)

        self.tray_icon = QSystemTrayIcon(icon, self)
        self._tray_normal_tooltip = APP_NAME
        self.ctx.shutdownDeadlineChanged.connect(self._refresh_tray_tooltip)
        self._refresh_tray_tooltip()

        menu = QMenu()
        self.act_tray_show = QAction("显示主界面", self)
        self.act_tray_show.triggered.connect(self._show_window)
        menu.addAction(self.act_tray_show)

        menu.addSeparator()
        self.act_tray_status = QAction("供电: 正在检测...", self)
        self.act_tray_status.setEnabled(False)
        menu.addAction(self.act_tray_status)

        menu.addSeparator()
        self.act_tray_monitor = QAction("启动独立监控", self)
        self.act_tray_monitor.triggered.connect(self._toggle_monitor)
        menu.addAction(self.act_tray_monitor)

        self.act_tray_doctor = QAction("一键体检", self)
        self.act_tray_doctor.triggered.connect(self._run_doctor)
        menu.addAction(self.act_tray_doctor)

        menu.addSeparator()
        act_exit = QAction("退出程序", self)
        act_exit.triggered.connect(self._exit_app)
        menu.addAction(act_exit)

        self.tray_icon.setContextMenu(menu)
        self.tray_icon.activated.connect(self._on_tray_activated)
        self.tray_icon.show()

    def _show_window(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def _on_tray_activated(self, reason: QSystemTrayIcon.ActivationReason) -> None:
        if reason in (QSystemTrayIcon.ActivationReason.Trigger, QSystemTrayIcon.ActivationReason.DoubleClick):
            self._show_window()

    def _toggle_monitor(self) -> None:
        if self.ctx.monitor_running():
            self.ctx.stop_monitor()
        else:
            self.ctx.start_monitor()
        self._sync_status()

    def _run_doctor(self) -> None:
        self._show_window()
        self.switchTo(self.settings)
        if hasattr(self.settings, "stacked") and hasattr(self.settings, "tab_diag"):
            self.settings.stacked.setCurrentWidget(self.settings.tab_diag)
            if hasattr(self.settings, "pivot"):
                self.settings.pivot.setCurrentItem("diag")
        self.ctx.run_task(["doctor"], announce="正在执行系统体检与诊断")

    def _exit_app(self) -> None:
        self._force_exit = True
        self.close()

    def sync_ui_flags(self) -> None:
        mini_bar = bool(ConfigStore.get(self.ctx.cfg, "ui.mini_bar", False))
        close_to_tray = bool(ConfigStore.get(self.ctx.cfg, "ui.close_to_tray", True))
        for page in (self.power, self.settings):
            with QSignalBlocker(page.mini_bar_chk), QSignalBlocker(page.close_to_tray_chk):
                page.mini_bar_chk.setChecked(mini_bar)
                page.close_to_tray_chk.setChecked(close_to_tray)
        if not self._closing:
            self.set_mini_bar_visible(mini_bar)

    def _save_ui_flag(self, key: str, value: bool) -> None:
        data = deepcopy(self.ctx.cfg)
        ConfigStore.set(data, key, value)
        if not self.ctx.save(data, backup=False):
            self.sync_ui_flags()

    def set_close_to_tray(self, checked: bool) -> None:
        self._save_ui_flag("ui.close_to_tray", checked)

    def set_mini_bar_visible(self, visible: bool, *, persist: bool = False) -> None:
        if persist:
            self._save_ui_flag("ui.mini_bar", visible)
            return
        if visible and self.mini_bar is None:
            self.mini_bar = MiniBar(
                self.ctx,
                on_show_main=self._show_from_mini,
                on_close=lambda: self.set_mini_bar_visible(False, persist=True),
            )
            self.mini_bar.start()
        elif not visible and self.mini_bar is not None:
            bar, self.mini_bar = self.mini_bar, None
            bar.stop()
            bar.deleteLater()

    def _show_from_mini(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def closeEvent(self, event) -> None:  # noqa: N802
        close_to_tray = bool(ConfigStore.get(self.ctx.cfg, "ui.close_to_tray", True))
        if not self._force_exit and close_to_tray:
            event.ignore()
            self.hide()
            if not self._tray_tip_shown:
                self._tray_tip_shown = True
                if hasattr(self, "tray_icon") and self.tray_icon.isVisible():
                    self.tray_icon.showMessage(
                        APP_NAME,
                        "程序已最小化到系统托盘，后台持续守护中。",
                        QSystemTrayIcon.MessageIcon.Information,
                        2000,
                    )
            return

        if not self._closing:
            self._closing = True
            QObject.disconnect(self._color_scheme_connection)
        for timer in (self._refresh_timer, self._timer, self._idle_timer, self.ctx._poll_timer):
            timer.stop()
        if self._history_loader is not None:
            self._history_loader.wait()
            self._release_history_loader()
        bar, self.mini_bar = self.mini_bar, None
        if bar is not None:
            bar.stop()
            bar.close()
            bar.deleteLater()
        self.ctx.shutdown()
        if hasattr(self, "tray_icon"):
            self.tray_icon.hide()
        super().closeEvent(event)

    def _refresh_chart(self) -> None:
        self._timer = QTimer(self)
        self._timer.timeout.connect(self._refresh_history_async)
        self._timer.start(60_000)

        self._idle_timer = QTimer(self)
        self._idle_timer.timeout.connect(self._tick_status)
        self._idle_timer.start(10_000)
        self._refresh_history_async()

    def _tick_status(self) -> None:
        if not self.ctx.monitor_running():
            self._sync_status()

    def _refresh_history_async(self) -> None:
        if self._closing or self._history_loader is not None:
            return
        loader = _HistoryLoader(self.ctx.cfg, self.ctx.store.base_dir, self)
        loader.ready.connect(self._apply_history)
        loader.finished.connect(self._release_history_loader)
        self._history_loader = loader
        loader.start()

    def _release_history_loader(self) -> None:
        loader, self._history_loader = self._history_loader, None
        if loader is not None:
            loader.deleteLater()

    def _apply_history(self, points: list, stats: dict) -> None:
        if self._closing:
            return
        self.dashboard.trend.set_history(points)
        self.dashboard.refresh_trend_notice()
        if self.history.current_hours == 24:
            self.history.apply(points, stats)

    def showEvent(self, event) -> None:  # noqa: N802
        super().showEvent(event)
        if not self._sized:
            self._sized = True
            screen = QApplication.primaryScreen().availableGeometry()
            width = min(1180, max(980, screen.width() - 120))
            height = min(800, max(660, screen.height() - 120))
            self.resize(width, height)
            self.move(
                screen.x() + (screen.width() - width) // 2,
                screen.y() + max(0, (screen.height() - height) // 2),
            )
        QApplication.processEvents()
