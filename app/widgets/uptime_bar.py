"""Uptime Kuma 风格的供电稳定性时间线状态条（自绘高响应组件）。

展示最近采样/时间段内的供电连续性：
- 绿色 (#107c41): 市电正常在线
- 红色 (#d83b01): 停电/电池逆变供电
- 灰色 (#8a8886): 离线或无数据
"""

from __future__ import annotations

from PySide6.QtCore import QRectF, Qt
from PySide6.QtGui import QColor, QFont, QPainter, QPen
from PySide6.QtWidgets import QWidget


class UptimeTimelineBar(QWidget):
    def __init__(self, slots: int = 48, parent=None):
        super().__init__(parent)
        self.slots = slots
        # 1: 正常(绿), 0: 停电(红), None: 离线(灰)
        self._states: list[int | None] = [1] * slots
        self.uptime_pct: float = 100.0
        self.setMinimumHeight(32)
        self.setMaximumHeight(36)

    def set_samples(self, points: list[dict]) -> None:
        """根据历史采样点重新映射时间段槽位"""
        if not points:
            self._states = [None] * self.slots
            self.uptime_pct = 100.0
            self.update()
            return

        total = len(points)
        step = max(1, total // self.slots)
        sampled = points[-self.slots * step :: step]
        if len(sampled) < self.slots:
            sampled = ([None] * (self.slots - len(sampled))) + sampled

        new_states: list[int | None] = []
        for p in sampled[-self.slots :]:
            if p is None:
                new_states.append(None)
            else:
                g = p.get("grid")
                if g in (1, "1", True, "正常"):
                    new_states.append(1)
                elif g in (0, "0", False, "中断"):
                    new_states.append(0)
                else:
                    new_states.append(None)

        self._states = new_states
        valid = [s for s in self._states if s is not None]
        if valid:
            self.uptime_pct = (sum(1 for s in valid if s == 1) / len(valid)) * 100.0
        else:
            self.uptime_pct = 100.0

        self.setToolTip(f"供电可用率: {self.uptime_pct:.1f}% (最近 {self.slots} 个采样区间)")
        self.update()

    def paintEvent(self, _event) -> None:  # noqa: N802
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)

        w = self.width()
        h = self.height()
        bar_count = len(self._states)
        gap = 3.0
        bar_w = max(2.0, (w - (bar_count - 1) * gap) / bar_count)

        color_ok = QColor("#107c41")      # 正常绿
        color_outage = QColor("#d83b01")  # 停电红
        color_idle = QColor("#8a8886")    # 离线灰

        for idx, state in enumerate(self._states):
            x = idx * (bar_w + gap)
            if state == 1:
                col = color_ok
            elif state == 0:
                col = color_outage
            else:
                col = color_idle

            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(col)
            # 圆角柱条
            rect = QRectF(x, 4.0, bar_w, h - 8.0)
            painter.drawRoundedRect(rect, 2.0, 2.0)
