"""迷你悬浮条：桌面置顶小条，实时显示供电、电量与负载功率。"""

from __future__ import annotations

from PySide6.QtCore import QPoint, Qt, QTimer
from PySide6.QtGui import QCursor, QScreen
from PySide6.QtWidgets import QApplication, QHBoxLayout, QLabel, QMenu, QWidget

from app.core.config_store import ConfigStore

BAR_HEIGHT = 34
BAR_MARGIN = 16
REFRESH_MS = 2000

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
    """桌面置顶小条。"""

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
        self.setWindowTitle("EcoFlow 迷你悬浮条")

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

    def start(self) -> None:
        self.show()
        self._restore_position()
        self._timer.start()
        self.refresh()

    def stop(self) -> None:
        self._timer.stop()
        self.hide()

    def refresh(self) -> None:
        status = self.ctx.status
        running = self.ctx.monitor_running()
        grid = status.grid_ok
        dot = "🟢" if grid is True else ("🔴" if grid is False else "⚪")
        if not running and status.soc is None:
            text = "⚪ EcoFlow 监控未运行"
        else:
            parts = [f"{dot} EcoFlow"]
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

    # -- 拖动与位置记忆 ----------------------------------------------------
    def _restore_position(self) -> None:
        pos = ConfigStore.get(self.ctx.cfg, "ui.mini_bar_pos")
        if isinstance(pos, list) and len(pos) == 2:
            x, y = int(pos[0]), int(pos[1])
            self.move(x, y)
            return
        screen: QScreen = QApplication.primaryScreen()
        if screen:
            geo = screen.availableGeometry()
            self.adjustSize()
            x = geo.right() - self.width() - BAR_MARGIN
            y = geo.bottom() - self.height() - BAR_MARGIN
            self.move(x, y)

    def mousePressEvent(self, event) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton:
            self._drag_offset = event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            event.accept()

    def mouseMoveEvent(self, event) -> None:  # noqa: N802
        if self._drag_offset is not None and event.buttons() & Qt.MouseButton.LeftButton:
            self.move(event.globalPosition().toPoint() - self._drag_offset)
            event.accept()

    def mouseReleaseEvent(self, event) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton:
            self._drag_offset = None
            pos = [self.x(), self.y()]
            ConfigStore.set(self.ctx.cfg, "ui.mini_bar_pos", pos)
            try:
                self.ctx.store.save(self.ctx.cfg, backup=False)
            except Exception:
                pass
            event.accept()

    def mouseDoubleClickEvent(self, event) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton and self._on_show_main:
            self._on_show_main()
            event.accept()

    def contextMenuEvent(self, event) -> None:  # noqa: N802
        menu = QMenu(self)
        if self._on_show_main:
            act_show = menu.addAction("显示主界面")
            act_show.triggered.connect(self._on_show_main)
        menu.addSeparator()
        if not self.ctx.monitor_running():
            act_start = menu.addAction("开始监控")
            act_start.triggered.connect(self.ctx.start_monitor)
        else:
            act_stop = menu.addAction("停止监控")
            act_stop.triggered.connect(self.ctx.stop_monitor)
        menu.addSeparator()
        act_close = menu.addAction("关闭悬浮条")
        if self._on_close:
            act_close.triggered.connect(self._on_close)
        else:
            act_close.triggered.connect(self.stop)
        menu.exec(QCursor.pos())
