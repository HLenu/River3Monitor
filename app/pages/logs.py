"""日志页：深色等宽视图 + 过滤 + 打开文件。"""

from __future__ import annotations

import os

from PySide6.QtGui import QFont
from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import ComboBox, LineEdit, PlainTextEdit, PrimaryPushButton, PushButton

from app import resources
from app.design import FONT_MONO
from app.pages.base import BasePage
from app.widgets.common import PageHeader, make_button, make_input


class LogsPage(BasePage):
    MAX_LINES = 2000

    def __init__(self, ctx, parent=None):
        super().__init__("logsPage", parent)
        self.ctx = ctx
        self.filter_text = ""

        self.add(PageHeader("日志", "监控与任务的实时输出（也可在 logs/monitor.log 中查看历史）"))

        self.view = PlainTextEdit(self)
        self.view.setReadOnly(True)
        self.view.setMinimumHeight(420)
        self.view.setFont(QFont(FONT_MONO, 9))
        self.view.setStyleSheet("PlainTextEdit{background:#101823;color:#d6e2f0;border:1px solid #2a3542;}")
        self.view.setMaximumBlockCount(self.MAX_LINES)   # 超限自动丢弃最早行（开销极小）
        self.view.setUndoRedoEnabled(False)
        self.view.setLineWrapMode(PlainTextEdit.LineWrapMode.NoWrap)
        self.add(self.view, 1)

        bar = QWidget(self)
        row = QHBoxLayout(bar)
        row.setContentsMargins(0, 0, 0, 0)
        self.level_box = ComboBox(bar)
        for label, value in [("全部", ""), ("只看提醒(WARN)", "WARN"), ("只看错误(ERROR)", "ERROR")]:
            self.level_box.addItem(label, userData=value)
        self.level_box.currentIndexChanged.connect(self._on_level)
        row.addWidget(self.level_box)
        self.keyword = make_input(LineEdit, bar, width=220, placeholder="关键字过滤")
        self.keyword.textChanged.connect(self._on_keyword)
        row.addWidget(self.keyword)
        row.addStretch(1)
        row.addWidget(make_button(PushButton, "清空", bar, lambda: self.view.clear()))
        row.addWidget(make_button(PushButton, "打开日志文件", bar, self.open_log_file))
        row.addWidget(make_button(PrimaryPushButton, "一键体检", bar, self.run_doctor))
        self.add(bar)

        self.ctx.logLine.connect(self.append_line)
        self.level = ""

    # ------------------------------------------------------------------
    def _on_level(self, _index: int) -> None:
        self.level = self.level_box.currentData() or ""

    def _on_keyword(self, text: str) -> None:
        self.filter_text = text.strip()

    def append_line(self, line: str) -> None:
        if self.level and self.level not in line:
            return
        if self.filter_text and self.filter_text not in line:
            return
        bar = self.view.verticalScrollBar()
        at_bottom = bar.value() >= bar.maximum() - 4
        self.view.appendPlainText(line)
        if at_bottom:
            self.view.verticalScrollBar().setValue(self.view.verticalScrollBar().maximum())

    def open_log_file(self) -> None:
        path = resources.logs_dir() / "monitor.log"
        if path.exists():
            os.startfile(str(path))  # noqa: S606
        else:
            self.ctx.toast.emit("warning", "还没有日志文件")

    def run_doctor(self) -> None:
        self.ctx.run_task(["doctor"], announce="一键体检")
