"""主窗口：左侧导航 + 页面容器 + 状态反馈（Fluent / Mica 风格）。"""

from __future__ import annotations

from PySide6.QtCore import Qt, QThread, QTimer, Signal
from PySide6.QtWidgets import QApplication
from qfluentwidgets import (
    FluentWindow,
    InfoBar,
    InfoBarPosition,
    NavigationItemPosition,
    setThemeColor,
)

from app import APP_NAME
from app.core.config_store import ConfigStore
from app.core.context import AppContext
from app.core.status import apply_snapshot, history_series, history_snapshot, history_summary
from app.design import ICONS, apply_appearance, set_effects_level
from app.pages.about import AboutPage
from app.pages.bluetooth import BluetoothPage
from app.pages.dashboard import DashboardPage
from app.pages.history import HistoryPage
from app.pages.logs import LogsPage
from app.pages.notify import NotifyPage
from app.pages.power import PowerPage
from app.pages.source import SourcePage
from app.widgets.minibar import MiniBar


class _HistoryLoader(QThread):
    """后台读取历史 CSV：文件长到几十万行时也不会卡住界面。"""

    ready = Signal(list, dict)

    def run(self) -> None:  # noqa: D102
        try:
            points = history_series(24)
            stats = history_summary(24)
        except Exception:
            points, stats = [], {}
        self.ready.emit(points, stats)


class MainWindow(FluentWindow):
    def __init__(self):
        super().__init__()
        self.ctx = AppContext(self)
        theme = str(self.ctx.cfg.get("ui", {}).get("theme", "auto"))
        accent = str(self.ctx.cfg.get("ui", {}).get("accent", "#0067c0"))
        setThemeColor(accent)
        apply_appearance(theme)
        # 默认「流畅」：关闭云母/毛玻璃（很多机器上这是掉帧主因）；可在「关于」页切到视觉效果优先
        effects = str(self.ctx.cfg.get("ui", {}).get("effects", "smooth"))
        set_effects_level(effects)
        try:
            self.setMicaEffectEnabled(effects == "fancy")
        except Exception:
            pass
        # 切页瞬时完成：QFluentWidgets 默认用 300ms 的位移动画，
        # 每帧都要重排并重绘整页（含滚动区），是「动画卡顿」的主要来源。
        try:
            self.stackedWidget.setAnimationEnabled(False)
        except Exception:
            pass
        self._history_loader: _HistoryLoader | None = None
        self._last_grid: str | None = None
        self._refresh_timer = QTimer(self)
        self._refresh_timer.setSingleShot(True)
        self._refresh_timer.setInterval(400)      # 合并短时间内的多次状态变化，避免每秒重绘
        self._refresh_timer.timeout.connect(self._sync_status)

        self.setWindowTitle(APP_NAME)
        self.setMinimumSize(980, 660)
        self._sized = False
        # 默认展开导航（显示文字标签），更接近 Windows 11 设置/资源管理器的手感
        self.navigationInterface.setExpandWidth(220)
        self.navigationInterface.setCollapsible(True)
        self.navigationInterface.expand(useAni=False)
        try:
            self.navigationInterface.setIndicatorAnimationEnabled(False)
            self.navigationInterface.setAcrylicEnabled(False)
        except Exception:
            pass

        self.dashboard = DashboardPage(self.ctx, self)
        self.source = SourcePage(self.ctx, self)
        self.notify = NotifyPage(self.ctx, self)
        self.power = PowerPage(self.ctx, self)
        self.history = HistoryPage(self.ctx, self)
        self.bluetooth = BluetoothPage(self.ctx, self)
        self.logs = LogsPage(self.ctx, self)
        self.about = AboutPage(self.ctx, self)

        self.addSubInterface(self.dashboard, ICONS["dashboard"], "状态")
        self.addSubInterface(self.source, ICONS["source"], "监控与数据源")
        self.addSubInterface(self.notify, ICONS["notify"], "通知")
        self.addSubInterface(self.power, ICONS["power"], "电源保护")
        self.addSubInterface(self.history, ICONS["history"], "历史")
        self.addSubInterface(self.bluetooth, ICONS["bluetooth"], "蓝牙工具")
        self.addSubInterface(self.logs, ICONS["logs"], "日志")
        self.addSubInterface(self.about, ICONS["about"], "关于与诊断", NavigationItemPosition.BOTTOM)

        self.ctx.toast.connect(self._show_toast)
        self.ctx.statusChanged.connect(lambda: self._refresh_timer.start())
        self.ctx.logLine.connect(self._on_log)
        self.mini_bar: MiniBar | None = None
        self._sync_status()
        self._refresh_chart()
        QTimer.singleShot(0, self._restore_mini_bar)

    # ------------------------------------------------------------------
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

    def _sync_status(self) -> None:
        status = self.ctx.status
        running = self.ctx.monitor_running()
        # 界面自己没开监控时（常见：只有计划任务里的后台监控在跑），
        # 用 history.csv 的最新一行填状态，免得四个格子都是 "--"。
        if not running:
            snapshot = history_snapshot()
            if snapshot is not None:
                apply_snapshot(status, snapshot)
        grid = status.grid or "未知"
        if running:
            state_text = "监控运行中"
        elif "后台监控" in status.source:
            state_text = "后台监控运行中"
        else:
            state_text = "未运行"
        parts = [state_text]
        if status.soc is not None:
            parts.append(f"电量 {status.soc:.0f}%")
        if status.out_w is not None:
            parts.append(f"输出 {status.out_w:.0f} W")
        parts.append(f"供电：{grid}")
        title = f"{APP_NAME}　·　" + "　".join(parts)
        if title != self.windowTitle():
            self.setWindowTitle(title)
        self.dashboard.refresh()
        if self.mini_bar is not None:
            self.mini_bar.refresh()

    # -- 迷你悬浮条 --------------------------------------------------------
    def _restore_mini_bar(self) -> None:
        """上次退出时开着，就自动恢复（配置项 ui.mini_bar）。"""
        if bool(ConfigStore.get(self.ctx.cfg, "ui.mini_bar", False)):
            self.set_mini_bar_visible(True)

    def set_mini_bar_visible(self, visible: bool, *, persist: bool = False) -> None:
        """显示/隐藏迷你悬浮条；persist=True 时同时写回配置。"""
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
        self._sync_mini_checkbox(visible)
        if persist:
            ConfigStore.set(self.ctx.cfg, "ui.mini_bar", bool(visible))
            try:
                self.ctx.store.save(self.ctx.cfg, backup=False)
            except Exception:
                pass

    def _sync_mini_checkbox(self, visible: bool) -> None:
        try:
            self.power.sync_mini_bar(visible)
        except Exception:
            pass

    def _show_from_mini(self) -> None:
        """双击/右键菜单「显示主界面」：把窗口拉回来并置顶。"""
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def closeEvent(self, event) -> None:  # noqa: N802
        # 迷你悬浮条是独立顶层窗口：不关掉它，关主窗口后进程不会退出
        bar, self.mini_bar = self.mini_bar, None
        if bar is not None:
            bar.stop()
            bar.close()
            bar.deleteLater()
        super().closeEvent(event)

    def _on_log(self, line: str) -> None:
        """日志行已由日志页自行接收；这里只保留扩展点。"""
        return None

    def _refresh_chart(self) -> None:
        QTimer.singleShot(1500, self._refresh_history_async)
        self._timer = QTimer(self)
        self._timer.timeout.connect(self._refresh_history_async)
        self._timer.start(60_000)
        # 界面自己没开监控时（只有后台监控在跑），靠 history.csv 周期性刷新状态
        self._idle_timer = QTimer(self)
        self._idle_timer.timeout.connect(self._tick_status)
        self._idle_timer.start(10_000)

    def _tick_status(self) -> None:
        if not self.ctx.monitor_running():
            self._sync_status()

    def _refresh_history_async(self) -> None:
        """后台线程读历史，避免大 CSV 造成周期性卡顿。"""
        if self._history_loader is not None and self._history_loader.isRunning():
            return
        loader = _HistoryLoader(self)
        loader.ready.connect(self._apply_history)
        loader.finished.connect(lambda: setattr(self, "_history_loader", None))
        self._history_loader = loader
        loader.start()

    def _apply_history(self, points: list, stats: dict) -> None:
        self.dashboard.refresh_chart(points)
        self.history.apply(points, stats)

    def showEvent(self, event) -> None:  # noqa: N802
        super().showEvent(event)
        if not self._sized:
            self._sized = True
            screen = QApplication.primaryScreen().availableGeometry()
            width = min(1180, max(980, screen.width() - 120))
            height = min(800, max(660, screen.height() - 120))
            self.resize(width, height)
            self.move(screen.x() + (screen.width() - width) // 2,
                      screen.y() + max(0, (screen.height() - height) // 2))
            # 窗口真正定尺寸后再决定导航形态：宽窗口固定展开（显示文字标签），
            # 否则启动瞬间可能被判成紧凑/菜单模式，只剩图标。
            # 必须走带动画的 expand()：只有动画才会把面板宽度真正展开到 expandWidth，
            # expand(useAni=False) 只改 displayMode，宽度仍是 48px（文字会被裁掉）。
            if width >= 1008:
                self.navigationInterface.setExpandWidth(220)
                self.navigationInterface.expand()
        QApplication.processEvents()
