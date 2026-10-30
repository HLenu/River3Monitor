"""日志页：深色等宽实时日志流、级别与关键字过滤、打开日志文件。"""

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
        self.filter_level = ""
        self.filter_text = ""

        self.add(PageHeader("运行日志", "监控服务与后台任务的实时输出日志"))

        self.view = PlainTextEdit(self)
        self.view.setReadOnly(True)
        self.view.setMinimumHeight(420)
        self.view.setFont(QFont(FONT_MONO, 9))
        self.view.setStyleSheet("PlainTextEdit{background:#101823;color:#d6e2f0;border:1px solid #2a3542;}")
        self.view.setMaximumBlockCount(self.MAX_LINES)
        self.view.setUndoRedoEnabled(False)
        self.view.setLineWrapMode(PlainTextEdit.LineWrapMode.NoWrap)
        self.add(self.view, 1)

        bar = QWidget(self)
        row = QHBoxLayout(bar)
        row.setContentsMargins(0, 0, 0, 0)
        self.level_box = ComboBox(bar)
        for label, val in [("全部日志", ""), ("仅警告/错误 (WARN)", "WARN"), ("仅错误 (ERROR)", "ERROR")]:
            self.level_box.addItem(label, userData=val)
        self.level_box.currentIndexChanged.connect(self._on_level)
        row.addWidget(self.level_box)

        self.keyword = make_input(LineEdit, bar, width=220, placeholder="按关键字筛选")
        self.keyword.textChanged.connect(self._on_keyword)
        row.addWidget(self.keyword)

        row.addStretch(1)
        row.addWidget(make_button(PushButton, "清空显示", bar, lambda: self.view.clear()))
        row.addWidget(make_button(PushButton, "打开日志文件", bar, self.open_log_file))
        self.add(bar)

        self.ctx.logLine.connect(self._append_line)

    def _append_line(self, line: str) -> None:
        if self.filter_level and self.filter_level not in line.upper():
            return
        if self.filter_text and self.filter_text.lower() not in line.lower():
            return
        self.view.appendPlainText(line)

    def _on_level(self) -> None:
        self.filter_level = self.level_box.currentData() or ""

    def _on_keyword(self, text: str) -> None:
        self.filter_text = text.strip()

    def open_log_file(self) -> None:
        log_file = resources.logs_dir() / "monitor.log"
        if not log_file.exists():
            log_file.parent.mkdir(parents=True, exist_ok=True)
            log_file.write_text("", encoding="utf-8")
        try:
            os.startfile(str(log_file))
        except Exception as exc:
            self.ctx.toast.emit("error", f"无法打开文件: {exc}")
