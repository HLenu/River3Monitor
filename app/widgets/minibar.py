"""迷你悬浮条：桌面置顶小条，随时看电量 / 功率。

特性（与 README §14.2 一致）：
  · 置顶、无边框、不抢焦点；
  · 鼠标左键拖动，位置记到 config.toml 的 ui.mini_bar_pos；
  · 双击回到主界面；
  · 右键菜单：显示主界面 / 开始监控 / 停止监控 / 关闭迷你悬浮条。
"""

from __future__ import annotations

from PySide6.QtCore import QPoint, Qt, QTimer
from PySide6.QtGui import QCursor, QScreen
from PySide6.QtWidgets import QApplication, QHBoxLayout, QLabel, QMenu, QWidget

from app.core.config_store import ConfigStore

BAR_HEIGHT = 34        # 小条高度（含内边距）
BAR_MARGIN = 16        # 默认离屏幕边缘的距离
REFRESH_MS = 2000      # 文本刷新间隔

STYLE = """
#miniBarLabel {
    background-color: rgba(22, 50, 79, 240);
    color: #ffffff;
    border-radius: 9px;
    padding: 5px 14px;
    font-weight: 600;
}
"""


class MiniBar(QWidget):
    """桌面置顶小条（独立顶层窗口，不属于主窗口）。"""

    def __init__(self, ctx, on_show_main=None, on_close=None, parent=None):
        super().__init__(None)
        self.ctx = ctx
        self._on_show_main = on_show_main
        self._on_close = on_close
        self._drag_offset: QPoint | None = None

        self.setWindowFlags(
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.Tool
            | Qt.WindowType.WindowStaysOnTopHint
            | Qt.WindowType.WindowDoesNotAcceptFocus
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.setAttribute(Qt.WidgetAttribute.WA_ShowWithoutActivating, True)
        self.setWindowTitle("睿3 迷你悬浮条")

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        self.label = QLabel(self)
        self.label.setObjectName("miniBarLabel")
        self.label.setStyleSheet(STYLE)
        self.label.setFixedHeight(BAR_HEIGHT)
        self.label.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.label.setCursor(Qt.CursorShape.SizeAllCursor)
        layout.addWidget(self.label)

        self._timer = QTimer(self)
        self._timer.setInterval(REFRESH_MS)
        self._timer.timeout.connect(self.refresh)

        self.refresh()

    # -- 生命周期 ----------------------------------------------------------
    def start(self) -> None:
        """显示并复位到「上次的位置」或默认位置。"""
        self.show()
        self._restore_position()
        self._timer.start()
        self.refresh()

    def stop(self) -> None:
        self._timer.stop()
        self.hide()

    # -- 文本 --------------------------------------------------------------
    def refresh(self) -> None:
        status = self.ctx.status
        running = self.ctx.monitor_running()
        grid = status.grid_ok
        dot = "🟢" if grid is True else ("🔴" if grid is False else "⚪")
        if not running and status.soc is None:
            text = "⚪ 睿3 监控未运行"
        else:
            parts = [f"{dot} 睿3"]
            if status.soc is not None:
                parts.append(f"{status.soc:.0f}%")
            if status.out_w is not None:
                parts.append(f"{status.out_w:.0f} W")
            if status.remain:
                parts.append(f"剩 {status.remain}")
            text = "  ".join(parts)
        if text != self.label.text():
            self.label.setText(text)
            self.adjustSize()
        self.setToolTip(self._tooltip(running))

    def _tooltip(self, running: bool) -> str:
        status = self.ctx.status
        lines = [f"睿3 供电监控　·　{'监控运行中' if running else '监控未运行'}"]
        lines.append(f"供电：{status.grid or '未知'}")
        if status.device:
            lines.append(f"设备：{status.device}")
        if status.source:
            lines.append(f"通道：{status.source}")
        if status.updated:
            lines.append(f"更新：{status.updated}")
        lines.append("拖动移动　·　双击回主界面　·　右键菜单")
        return "\n".join(lines)

    # -- 位置 --------------------------------------------------------------
    def _screen(self) -> QScreen | None:
        return self.screen() or QApplication.primaryScreen()

    def _restore_position(self) -> None:
        self.adjustSize()
        saved = str(ConfigStore.get(self.ctx.cfg, "ui.mini_bar_pos", "") or "").strip()
        point = None
        if "," in saved:
            try:
                x_text, y_text = saved.split(",", 1)
                point = QPoint(int(float(x_text)), int(float(y_text)))
            except Exception:
                point = None
        if point is None:
            screen = self._screen()
            if screen is not None:
                area = screen.availableGeometry()
                point = QPoint(
                    area.right() - self.width() - BAR_MARGIN,
                    area.bottom() - self.height() - BAR_MARGIN,
                )
            else:
                point = QPoint(BAR_MARGIN, BAR_MARGIN)
        screen = self._screen()
        if screen is not None:
            area = screen.availableGeometry().united(screen.geometry())
            # 防止分辨率/显示器变化后小条跑到看不见的地方
            x = min(max(point.x(), area.left()), area.right() - self.width())
            y = min(max(point.y(), area.top()), area.bottom() - self.height())
            point = QPoint(x, y)
        self.move(point)

    def _save_position(self) -> None:
        pos = self.pos()
        ConfigStore.set(self.ctx.cfg, "ui.mini_bar_pos", f"{pos.x()},{pos.y()}")
        try:
            # 小条位置属于「随手拖动」，不生成 config.toml.<时间戳>.bak
            self.ctx.store.save(self.ctx.cfg, backup=False)
        except Exception:
            pass

    # -- 交互 --------------------------------------------------------------
    def mousePressEvent(self, event) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton:
            self._drag_offset = event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event) -> None:  # noqa: N802
        if self._drag_offset is not None and event.buttons() & Qt.MouseButton.LeftButton:
            self.move(event.globalPosition().toPoint() - self._drag_offset)
            event.accept()
            return
        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event) -> None:  # noqa: N802
        if self._drag_offset is not None and event.button() == Qt.MouseButton.LeftButton:
            self._drag_offset = None
            self._save_position()
            event.accept()
            return
        super().mouseReleaseEvent(event)

    def mouseDoubleClickEvent(self, event) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton:
            self.show_main()
            event.accept()
            return
        super().mouseDoubleClickEvent(event)

    def contextMenuEvent(self, event) -> None:  # noqa: N802
        menu = QMenu(self)
        menu.addAction("显示主界面", self.show_main)
        if self.ctx.monitor_running():
            menu.addAction("停止监控", self.ctx.stop_monitor)
        else:
            menu.addAction("开始监控", self.ctx.start_monitor)
        menu.addSeparator()
        menu.addAction("关闭迷你悬浮条", self.close_bar)
        menu.exec(QCursor.pos())
        event.accept()

    # -- 动作 --------------------------------------------------------------
    def show_main(self) -> None:
        if self._on_show_main is not None:
            self._on_show_main()

    def close_bar(self) -> None:
        if self._on_close is not None:
            self._on_close()
        else:
            self.stop()
