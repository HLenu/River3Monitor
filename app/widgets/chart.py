"""历史曲线（QPainter 自绘，无第三方依赖）：电量折线 + 输出功率柱。"""

from __future__ import annotations

from PySide6.QtCore import QPointF, Qt
from PySide6.QtGui import QColor, QFont, QPainter, QPen, QPolygonF
from PySide6.QtWidgets import QWidget


class HistoryChart(QWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        self.points: list[dict] = []
        self._signature: tuple = ()
        self.setMinimumHeight(240)

    def set_points(self, points: list[dict]) -> None:
        points = points or []
        # 数据没变就不重绘（主窗口每 60 秒轮询一次，多数时候是一样的）
        signature = tuple(
            (p.get("ts"), p.get("soc"), p.get("out_w"), p.get("in_w")) for p in points
        )
        if signature == self._signature:
            return
        self._signature = signature
        self.points = points
        self.update()

    def paintEvent(self, _event) -> None:  # noqa: N802
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        w, h = self.width(), self.height()
        pad = 42
        dark = self.palette().window().color().lightness() < 128
        grid_color = QColor("#3a3a3a" if dark else "#e6e6e6")
        text_color = QColor("#9a9a9a" if dark else "#6b6b6b")
        line_color = QColor("#4cc2ff" if dark else "#0067c0")
        bar_color = QColor(255, 196, 0, 90 if dark else 60)

        socs = [p.get("soc") for p in self.points if p.get("soc") is not None]
        outs = [p.get("out_w") for p in self.points if p.get("out_w") is not None]
        if len(socs) < 2:
            painter.setPen(QPen(text_color))
            painter.setFont(QFont(self.font().family(), 10))
            painter.drawText(self.rect(), Qt.AlignmentFlag.AlignCenter, "暂无历史数据")
            return

        for pct in (100, 75, 50, 25, 0):
            y = pad + (100 - pct) * (h - pad * 2) / 100
            painter.setPen(QPen(grid_color, 1))
            painter.drawLine(pad, int(y), w - pad, int(y))
            painter.setPen(QPen(text_color))
            painter.setFont(QFont(self.font().family(), 8))
            painter.drawText(8, int(y) + 4, f"{pct}%")

        if len(outs) >= 2:
            # 功率：半透明填充面，限制高度避免压过电量主线
            max_out = max(10.0, max(outs))
            band = (h - pad * 2) * 0.45
            area = QPolygonF()
            area.append(QPointF(pad, h - pad))
            for i, value in enumerate(outs):
                x = pad + i * (w - pad * 2) / max(1, len(outs) - 1)
                y = h - pad - min(1.0, value / max_out) * band
                area.append(QPointF(x, y))
            area.append(QPointF(w - pad, h - pad))
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(bar_color)
            painter.drawPolygon(area)
            painter.setPen(QPen(bar_color.lighter(120), 1))
            painter.drawLine(pad, int(h - pad - band), w - pad, int(h - pad - band))

        polygon = QPolygonF()
        for i, value in enumerate(socs):
            x = pad + i * (w - pad * 2) / max(1, len(socs) - 1)
            y = pad + (100 - value) * (h - pad * 2) / 100
            polygon.append(QPointF(x, y))
        painter.setPen(QPen(line_color, 2))
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawPolyline(polygon)

        painter.setPen(QPen(text_color))
        painter.setFont(QFont(self.font().family(), 8))
        painter.drawText(w - pad - 150, 16, f"峰值输出 {max(outs or [0]):.0f} W　电量 {socs[-1]:.0f}%")
