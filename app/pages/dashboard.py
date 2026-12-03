"""Precision power overview, backed by the monitor's snapshots, history and lease."""

from __future__ import annotations

import math
import time

from PySide6.QtCore import QRectF, Qt, QTimer, Slot
from PySide6.QtGui import QColor, QFont, QPainter
from PySide6.QtWidgets import (
    QButtonGroup, QFrame, QHBoxLayout, QLabel, QListWidget, QListWidgetItem,
    QPushButton, QSizePolicy, QVBoxLayout, QWidget,
)

from app.pages.base import BasePage
from app.widgets.power_trend import BLUE, GREEN, PowerTrend


MUTED = "#b6b6c0"
TEXT = "#eeeef3"
RED = "#ff91a6"
UNKNOWN = "未知"


def sample_time(stamp):
    return time.strftime("%H:%M:%S", time.localtime(stamp)) if stamp is not None else UNKNOWN


def label(text="", size=13, *, color=TEXT, mono=False, bold=False):
    item = QLabel(text)
    item.setTextFormat(Qt.TextFormat.PlainText)
    font = QFont()
    if mono:
        font.setFamilies(["Cascadia Mono", "Consolas", "DejaVu Sans Mono"])
        font.setStyleHint(QFont.StyleHint.Monospace)
    font.setPixelSize(size)
    font.setBold(bold)
    item.setFont(font)
    item.setStyleSheet(f"color: {color}")
    return item


def column(layout, stretch=1):
    box = QVBoxLayout()
    box.setSpacing(5)
    layout.addLayout(box, stretch)
    return box


def divider(layout):
    line = QFrame()
    line.setFixedWidth(1)
    line.setStyleSheet("background: #303037")
    layout.addWidget(line)


def panel(layout_type, name="panel"):
    frame = QFrame()
    frame.setObjectName(name)
    layout = layout_type(frame)
    layout.setContentsMargins(16, 12, 16, 12)
    layout.setSpacing(14)
    return frame, layout


class BatteryBar(QWidget):
    def __init__(self):
        super().__init__()
        self.soc = None
        self.setFixedHeight(12)
        self.setAccessibleName("电量刻度")

    def paintEvent(self, event):
        painter = QPainter(self)
        pitch = self.width() / 40
        filled = round(self.soc * 40 / 100) if self.soc is not None else 0
        for i in range(40):
            color = GREEN if i < filled else "#303035"
            painter.fillRect(QRectF(i * pitch, 0, max(1, pitch - 2), self.height()), QColor(color))


class DashboardPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("dashboardPage", parent)
        self.ctx = ctx
        self._cancelling = False
        self._last_events = ()
        self.view.setObjectName("overview")
        self.view.setStyleSheet("""
            QWidget#overview { background: #09090b; }
            QFrame#panel { background: #111113; border: 1px solid #2f2f35; border-radius: 7px; }
            QFrame#alert { background: #231519; border: 1px solid #824451; border-radius: 7px; }
            QPushButton { background: #19191d; color: #d3d3dc; border: 1px solid #393940;
                          border-radius: 4px; padding: 4px 9px; }
            QPushButton:hover, QPushButton:checked { background: #303038; color: white; }
            QPushButton:focus { border-color: #8baaf5; }
            QPushButton#cancel { background: #ef8499; color: #210f14; padding: 8px 14px; font-weight: bold; }
            QPushButton#cancel:disabled { background: #68424a; color: #ead4d9; }
            QListWidget { background: transparent; color: #e2e2e9; border: none; outline: 0; }
            QListWidget::item { border-top: 1px solid #2b2b31; padding: 4px 1px; }
        """)
        self.layout.setContentsMargins(24, 16, 24, 16)
        self.layout.setSpacing(10)
        header = QHBoxLayout()
        header.addWidget(label("供电概览", 26, bold=True))
        self.device = label("", 13, color=MUTED)
        self.device.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Preferred)
        header.addWidget(self.device, 1)
        history = QPushButton("历史分析 ↗")
        history.clicked.connect(self._on_view_history)
        header.addWidget(history)
        self.layout.addLayout(header)

        self.alert, row = panel(QHBoxLayout, "alert")
        copy = column(row)
        copy.addWidget(label("即将自动关机", 17, color="#ffd1db", bold=True))
        copy.addWidget(label("已记录系统关机截止时间，请保存工作。", 12, color="#e6c0c9"))
        self.countdown = label("", 36, color=RED, mono=True, bold=True)
        row.addWidget(self.countdown)
        self.cancel = QPushButton("取消关机")
        self.cancel.setObjectName("cancel")
        self.cancel.clicked.connect(self._cancel_shutdown)
        row.addWidget(self.cancel)
        self.add(self.alert)

        status, row = panel(QHBoxLayout)
        grid = column(row)
        grid.addWidget(label("市电状态", 12, color=MUTED))
        self.grid = label("", 18, bold=True)
        grid.addWidget(self.grid)
        divider(row)
        source = column(row)
        self.source = label("", 12, color=MUTED)
        self.source.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Preferred)
        source.addWidget(self.source)
        self.mode = label("", 18, bold=True)
        source.addWidget(self.mode)
        divider(row)
        timing = column(row)
        self.sample = label("", 12, color=MUTED, mono=True)
        timing.addWidget(self.sample)
        self.age = label("", 18, bold=True)
        timing.addWidget(self.age)
        self.add(status)

        hero, row = panel(QHBoxLayout)
        battery = column(row, 3)
        battery.addWidget(label("电池储能", 14, bold=True))
        values = QHBoxLayout()
        battery.addLayout(values)
        self.soc = label("", 48, mono=True, bold=True)
        values.addWidget(self.soc, 1)
        divider(values)
        runtime = column(values)
        runtime.addWidget(label("预计续航", 12, color=MUTED))
        self.runtime = label("", 25, mono=True)
        runtime.addWidget(self.runtime)
        self.gauge = BatteryBar()
        battery.addWidget(self.gauge)
        scale = QHBoxLayout()
        for value in ("0%", "25", "50", "75", "100%"):
            if scale.count():
                scale.addStretch()
            scale.addWidget(label(value, 10, color=MUTED, mono=True))
        battery.addLayout(scale)
        divider(row)
        power = column(row, 2)
        power.addWidget(label("实时功率", 14, bold=True))
        watts = QHBoxLayout()
        power.addLayout(watts)
        self.input, self.output = (label("", 29, mono=True) for _ in range(2))
        for name, color, reading in (("↓  输入功率", BLUE, self.input), ("↑  输出功率", GREEN, self.output)):
            box = column(watts)
            box.addWidget(label(name, 12, color=color))
            box.addWidget(reading)
        self.temp = label("", 12, color=MUTED)
        power.addWidget(self.temp)
        self.add(hero)

        chart, layout = panel(QVBoxLayout)
        layout.setSpacing(4)
        head = QHBoxLayout()
        head.addWidget(label("功率遥测趋势", 15, bold=True))
        self.trend_notice = label("", 12, mono=True)
        self.trend_notice.setStyleSheet(
            "background: #1b1b20; color: #e8c28c; border: 1px solid #443728; "
            "border-radius: 4px; padding: 1px 7px;"
        )
        head.addWidget(self.trend_notice)
        head.addStretch()
        head.addWidget(label("━ 输入", 12, color=BLUE))
        head.addWidget(label("━ 输出", 12, color=GREEN))
        self.trend = PowerTrend()
        self.trend.setFont(label(size=11, mono=True).font())
        group = QButtonGroup(self)
        for minutes, caption in ((15, "15m"), (60, "1h"), (1440, "24h")):
            button = QPushButton(caption)
            button.setCheckable(True)
            button.setAccessibleName(f"最近 {minutes} 分钟")
            group.addButton(button, minutes)
            button.setChecked(minutes == 15)
            head.addWidget(button)
        group.idClicked.connect(self.trend.set_range)
        layout.addLayout(head)
        layout.addWidget(self.trend)
        self.readout = label("悬停或使用方向键查看采样", 12, color=MUTED)
        self.trend.readoutChanged.connect(self.readout.setText)
        foot = QHBoxLayout()
        foot.addWidget(self.readout)
        foot.addStretch()
        foot.addWidget(label("W", 11, color=MUTED, mono=True))
        layout.addLayout(foot)
        self.add(chart)

        events, layout = panel(QVBoxLayout)
        layout.setSpacing(4)
        head = QHBoxLayout()
        head.addWidget(label("最近事件", 15, bold=True))
        head.addStretch()
        refresh = QPushButton("刷新")
        refresh.clicked.connect(self._refresh_now)
        head.addWidget(refresh)
        layout.addLayout(head)
        self.empty_events = label("暂无事件记录", 13, color=MUTED)
        layout.addWidget(self.empty_events)
        self.events = QListWidget()
        self.events.setFont(label(size=12, mono=True).font())
        self.events.setFixedHeight(87)
        layout.addWidget(self.events)
        self.add(events)
        self.add_stretch()

        self.timer = QTimer(self)
        self.timer.setInterval(1000)
        self.timer.timeout.connect(self._tick)
        self.ctx.shutdownDeadlineChanged.connect(self._render_countdown)
        self.refresh()

    def _on_view_history(self):
        win = self.window()
        win.switchTo(win.history)

    def _refresh_now(self):
        self.ctx._poll_status()
        self.window()._refresh_history_async()
        self.refresh()

    def showEvent(self, event):
        super().showEvent(event)
        self._tick()
        self.timer.start()

    def hideEvent(self, event):
        self.timer.stop()
        super().hideEvent(event)

    def _tick(self):
        self.ctx.refresh_shutdown_deadline()
        self._render_countdown()
        self._update_sample_age()

    def _render_countdown(self):
        deadline = self.ctx.shutdown_deadline
        self.alert.setVisible(deadline is not None)
        if deadline is not None:
            seconds = max(0, math.ceil(deadline - time.time()))
            minutes, seconds = divmod(seconds, 60)
            self.countdown.setText(f"{minutes:02d}:{seconds:02d}")

    def _update_sample_age(self):
        now = time.time()
        status = self.ctx.status
        stamp = status.sample_ts
        valid = stamp is not None and 0 <= stamp <= now
        active = self.ctx.monitor_running() or status.background_active
        self.sample.setText(f"最后采样  {sample_time(stamp if valid else None)}")
        if active and status.offline:
            age, color = "●  设备已掉线", RED
        elif active and valid:
            age, color = f"{int(now - stamp)} 秒前采样", TEXT
        else:
            age, color = "数据时效未知", MUTED
        self.age.setText(age)
        self.age.setStyleSheet(f"color: {color}")

    def refresh_trend_notice(self):
        status = self.ctx.status
        if status.offline:
            now = time.time()
            stamp = status.sample_ts
            if stamp is None or not 0 <= stamp <= now:
                stamp = self.trend.latest_sample_ts(now)
            self.trend_notice.setText(f"历史数据 · 最后采样 {sample_time(stamp)}")
        self.trend_notice.setVisible(status.offline)

    def _cancel_shutdown(self):
        if self._cancelling or self.ctx.shutdown_deadline is None:
            return
        requested_deadline = self.ctx.shutdown_deadline
        self.ctx.refresh_shutdown_deadline()
        if requested_deadline != self.ctx.shutdown_deadline:
            return
        self._cancelling = True
        self.cancel.setEnabled(False)
        self.cancel.setText("正在取消…")
        self.ctx.run_task(["cancel-shutdown"], announce="正在执行取消关机指令", on_done=self._cancel_finished)

    @Slot(int)
    def _cancel_finished(self, code):
        self._cancelling = False
        self.cancel.setEnabled(True)
        self.cancel.setText("取消关机")
        self.ctx.refresh_shutdown_deadline()
        if code != 0:
            self.ctx.toast.emit("error", f"取消关机失败（退出码 {code}），请查看日志")
        elif self.ctx.shutdown_deadline is not None:
            self.ctx.toast.emit("warning", "取消指令已返回，仍检测到有效关机记录")
        else:
            self.ctx.toast.emit("success", "已取消关机")

    def refresh(self):
        status = self.ctx.status
        running = self.ctx.monitor_running()
        active = running or status.background_active
        available = active and not status.offline
        self.device.setText(status.device or "")
        self.mode.setText("●  监控运行中" if active else "监控未运行")
        self.mode.setStyleSheet(f"color: {TEXT if active else MUTED}")
        source = "独立监控" if running else "后台监控" if active else "监控来源 · 未知"
        if active and status.source:
            source += f" · {status.source}"
        self.source.setText(source)
        self.source.setToolTip(self.source.text())
        grid = status.grid_ok if available else None
        self.grid.setText("●  市电正常" if grid is True else "●  市电中断" if grid is False else UNKNOWN)
        self.grid.setStyleSheet(f"color: {GREEN if grid is True else RED if grid is False else MUTED}")
        soc = status.soc if available else None
        self.soc.setText(f"{soc}%" if soc is not None else UNKNOWN)
        self.gauge.soc = soc
        self.gauge.update()
        self.runtime.setText(status.remain if available and status.remain else UNKNOWN)
        for item, value in ((self.input, status.in_w), (self.output, status.out_w)):
            item.setText(f"{value:g} W" if available and value is not None else UNKNOWN)
        temp = f"{status.temp:g} °C" if available and status.temp is not None else UNKNOWN
        self.temp.setText(f"电池温度    {temp}")
        events = tuple(status.events[:12])
        if events != self._last_events:
            self._last_events = events
            self.events.clear()
            for event in events:
                item = QListWidgetItem(event)
                item.setToolTip(event)
                self.events.addItem(item)
        self.events.setVisible(bool(events))
        self.empty_events.setVisible(not events)
        self._render_countdown()
        self._update_sample_age()
        self.refresh_trend_notice()
