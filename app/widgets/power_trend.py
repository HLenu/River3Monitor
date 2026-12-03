"""Native power plot. The hover readout always refers to one recorded CSV sample."""

from __future__ import annotations

import math
import time

from PySide6.QtCore import QPointF, QRectF, Qt, Signal
from PySide6.QtGui import QColor, QPainter, QPen
from PySide6.QtWidgets import QWidget


BLUE = "#8baaf5"
GREEN = "#53cda2"


def _number(value):
    return isinstance(value, (float, int)) and math.isfinite(value)


class PowerTrend(QWidget):
    readoutChanged = Signal(str)

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setMinimumHeight(128)
        self.setMouseTracking(True)
        self.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        self.setAccessibleName("输入与输出功率趋势，左右方向键查看采样")
        self._history = []
        self.samples = []
        self.minutes = 15
        self.selected = None
        self.end = time.time()

    def set_history(self, points):
        self._history = sorted((p for p in points if _number(p.get("ts"))), key=lambda p: p["ts"])
        self.set_range(self.minutes)

    def latest_sample_ts(self, now):
        return next((p["ts"] for p in reversed(self._history) if 0 <= p["ts"] <= now), None)

    def set_range(self, minutes):
        self.minutes = minutes
        self.end = time.time()
        self.samples = [p for p in self._history if self.start <= p["ts"] <= self.end]
        self._select(None)

    @property
    def start(self):
        return self.end - self.minutes * 60

    def _plot(self):
        return QRectF(48, 9, max(1, self.width() - 76), max(1, self.height() - 36))

    def _x(self, ts):
        rect = self._plot()
        return rect.left() + rect.width() * (ts - self.start) / (self.end - self.start)

    def _select(self, index):
        self.selected = index
        message = "悬停或使用方向键查看采样"
        if index is not None:
            point = self.samples[index]
            stamp = time.strftime("%H:%M:%S", time.localtime(point["ts"]))
            parts = [stamp]
            for key, name in (("in_w", "输入"), ("out_w", "输出")):
                value = point.get(key)
                parts.append(f"{name} {value:g} W" if _number(value) else f"{name} 未知")
            message = "    ·    ".join(parts)
        self.readoutChanged.emit(message)
        self.update()

    def mouseMoveEvent(self, event):
        pos = event.position()
        if self.samples and self._plot().contains(pos):
            self._select(min(range(len(self.samples)), key=lambda i: abs(self._x(self.samples[i]["ts"]) - pos.x())))
        else:
            self._select(None)

    def leaveEvent(self, event):
        self._select(None)
        super().leaveEvent(event)

    def keyPressEvent(self, event):
        if self.samples and event.key() in (Qt.Key.Key_Left, Qt.Key.Key_Right):
            step = 1 if event.key() == Qt.Key.Key_Right else -1
            index = self.selected + step if self.selected is not None else (0 if step == 1 else len(self.samples) - 1)
            self._select(max(0, min(index, len(self.samples) - 1)))
        else:
            super().keyPressEvent(event)

    def paintEvent(self, event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        rect = self._plot()
        align = Qt.AlignmentFlag
        values = [p[key] for p in self.samples for key in ("in_w", "out_w") if _number(p.get(key))]
        bottom = min(0, min(values, default=0))
        top = max(0, max(values, default=0))
        span = max(4, top - bottom)
        magnitude = 10 ** math.floor(math.log10(span / 4))
        step = next(n * magnitude for n in (1, 2, 2.5, 5, 10) if n * magnitude >= span / 4)
        floor = math.floor(bottom / step) * step
        ceiling = max(floor + step * 4, math.ceil(top / step) * step)
        grid_pen = QPen(QColor("#36363c"), 1, Qt.PenStyle.DotLine)

        def y(value):
            return rect.bottom() - rect.height() * (value - floor) / (ceiling - floor)

        for i in range(round((ceiling - floor) / step) + 1):
            watts = floor + i * step
            row = y(watts)
            painter.setPen(grid_pen)
            painter.drawLine(QPointF(rect.left(), row), QPointF(rect.right(), row))
            painter.setPen(QColor("#b5b5c0"))
            painter.drawText(QRectF(0, row - 9, rect.left() - 8, 18), align.AlignRight | align.AlignVCenter, f"{watts:g}")
        for i in range(5):
            ts = self.start + (self.end - self.start) * i / 4
            x = self._x(ts)
            painter.setPen(grid_pen)
            painter.drawLine(QPointF(x, rect.top()), QPointF(x, rect.bottom()))
            painter.setPen(QColor("#b5b5c0"))
            painter.drawText(QRectF(x - 26, rect.bottom() + 3, 52, 22), align.AlignCenter,
                             time.strftime("%H:%M", time.localtime(ts)))

        if not values:
            painter.drawText(rect, align.AlignCenter, "暂无功率采样")
            return
        for key, color in (("in_w", BLUE), ("out_w", GREEN)):
            previous = None
            painter.setPen(QPen(QColor(color), 1.6))
            for i, sample in enumerate(self.samples):
                value = sample.get(key)
                if not _number(value):
                    previous = None
                    continue
                point = QPointF(self._x(sample["ts"]), y(value))
                if previous is not None:
                    painter.drawLine(previous, point)
                painter.drawPoint(point)
                if i == self.selected or i == len(self.samples) - 1 or previous is None:
                    painter.setBrush(QColor(color))
                    painter.drawEllipse(point, 2.5, 2.5)
                previous = point
        if self.selected is not None:
            x = self._x(self.samples[self.selected]["ts"])
            painter.setPen(QPen(QColor("#dddddf"), 1, Qt.PenStyle.DashLine))
            painter.drawLine(QPointF(x, rect.top()), QPointF(x, rect.bottom()))
