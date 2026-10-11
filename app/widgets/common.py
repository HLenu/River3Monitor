"""统一的排版组件：页面标题、分组标题、设置行、指标块。"""

from __future__ import annotations

from PySide6.QtCore import Qt
from PySide6.QtWidgets import QHBoxLayout, QLabel, QSizePolicy, QVBoxLayout, QWidget
from qfluentwidgets import BodyLabel, CaptionLabel, StrongBodyLabel, SubtitleLabel, TitleLabel

from app.design import (
    CONTENT_MAX_WIDTH,
    FONT_CAPTION,
    FONT_METRIC,
    FONT_METRIC_SMALL,
    FONT_PAGE_SUBTITLE,
    FONT_PAGE_TITLE,
    PAGE_MARGIN,
    SPACE_1,
    SPACE_2,
    SPACE_4,
    SPACE_5,
    SPACE_6,
)

# ---------------------------------------------------------------------------
# 工厂函数：本版 QFluentWidgets 的控件构造函数只接收 parent，文本需 setText
# ---------------------------------------------------------------------------


def make_label(cls, text: str = "", parent=None, *, wrap: bool = False):
    widget = cls(parent)
    if text:
        widget.setText(text)
    if wrap:
        widget.setWordWrap(True)
    return widget


def make_button(cls, text: str, parent=None, on_click=None):
    button = cls(parent)
    button.setText(text)
    if on_click is not None:
        button.clicked.connect(on_click)
    return button


def make_input(cls, parent=None, text: str = "", width: int = 0, placeholder: str = ""):
    widget = cls(parent) if cls is not None else None
    if text:
        widget.setText(text)
    if placeholder and hasattr(widget, "setPlaceholderText"):
        widget.setPlaceholderText(placeholder)
    if width:
        widget.setFixedWidth(width)
    return widget


class PageHeader(QWidget):
    """页面标题 + 副标题：全站统一的层级起点。"""

    def __init__(self, title: str, subtitle: str = "", parent=None):
        super().__init__(parent)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(SPACE_1)
        title_label = make_label(TitleLabel, title, self)
        font = title_label.font()
        font.setPointSize(FONT_PAGE_TITLE)
        title_label.setFont(font)
        layout.addWidget(title_label)
        if subtitle:
            sub = make_label(CaptionLabel, subtitle, self, wrap=True)
            font = sub.font()
            font.setPointSize(FONT_PAGE_SUBTITLE)
            sub.setFont(font)
            sub.setTextColor("#606060", "#a0a0a0")
            layout.addWidget(sub)


class SectionLabel(StrongBodyLabel):
    """分组标题（次级层级）。"""

    def __init__(self, text: str, parent=None):
        super().__init__(parent)
        self.setText(text)
        self.setContentsMargins(0, SPACE_2, 0, SPACE_1)


class SettingRow(QWidget):
    """左标题+说明，右控件；固定行高与网格对齐（Windows 设置页风格）。"""

    def __init__(self, title: str, control: QWidget | None = None, description: str = "", parent=None):
        super().__init__(parent)
        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, SPACE_2, 0, SPACE_2)
        layout.setSpacing(SPACE_4)

        text_box = QVBoxLayout()
        text_box.setContentsMargins(0, 0, 0, 0)
        text_box.setSpacing(2)
        text_box.addWidget(make_label(BodyLabel, title, self))
        if description:
            desc = make_label(CaptionLabel, description, self, wrap=True)
            desc.setTextColor("#6b6b6b", "#9a9a9a")
            text_box.addWidget(desc)
        layout.addLayout(text_box, 1)

        if control is not None:
            control.setSizePolicy(QSizePolicy.Policy.Fixed, QSizePolicy.Policy.Fixed)
            layout.addWidget(control, 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)


class Metric(QWidget):
    """指标块：小标题 + 大数字 + 单位（克制、无边框装饰）。"""

    def __init__(self, title: str, unit: str = "", parent=None):
        super().__init__(parent)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(2)
        caption = make_label(CaptionLabel, title, self)
        caption.setTextColor("#6b6b6b", "#9a9a9a")
        layout.addWidget(caption)
        row = QHBoxLayout()
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(4)
        self.value_label = QLabel("--", self)
        font = self.value_label.font()
        font.setPointSize(FONT_METRIC)
        font.setBold(True)
        self.value_label.setFont(font)
        row.addWidget(self.value_label)
        self.unit_label = make_label(CaptionLabel, unit, self)
        row.addWidget(self.unit_label, 0, Qt.AlignmentFlag.AlignBottom)
        row.addStretch(1)
        layout.addLayout(row)
        self._title = caption

    def set_value(self, text: str, unit: str | None = None) -> None:
        self.value_label.setText(text if text else "--")
        if unit is not None:
            self.unit_label.setText(unit)


class MetricRow(QWidget):
    """一行指标（4~5 个），用固定列宽保持对齐。"""

    def __init__(self, metrics: list[Metric], parent=None):
        super().__init__(parent)
        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, SPACE_2, 0, SPACE_2)
        layout.setSpacing(SPACE_6)
        for metric in metrics:
            metric.setMinimumWidth(150)
            layout.addWidget(metric)
        layout.addStretch(1)


def wrap_page(content: QWidget) -> QWidget:
    """把页面内容包成居中、限宽、留白合适的容器（避免大屏拉散）。"""
    holder = QWidget()
    outer = QHBoxLayout(holder)
    outer.setContentsMargins(PAGE_MARGIN, SPACE_5, PAGE_MARGIN, SPACE_5)
    outer.setSpacing(0)
    inner = QVBoxLayout()
    inner.setContentsMargins(0, 0, 0, 0)
    inner.setSpacing(SPACE_4)
    inner.addWidget(content)
    inner.addStretch(1)
    wrapper = QWidget()
    wrapper.setLayout(inner)
    wrapper.setMaximumWidth(CONTENT_MAX_WIDTH)
    outer.addStretch(1)
    outer.addWidget(wrapper)
    outer.addStretch(1)
    return holder
