"""页面基类：内容可滚动、外边距统一。"""

from __future__ import annotations

from PySide6.QtWidgets import QVBoxLayout, QWidget
from qfluentwidgets import SmoothScrollArea

from app.design import PAGE_MARGIN, SPACE_4, SPACE_5


class BasePage(SmoothScrollArea):
    """带滚动的内容页（长内容不会挤，短内容不拉伸）。"""

    def __init__(self, object_name: str, parent=None):
        super().__init__(parent)
        self.setObjectName(object_name)
        self.view = QWidget(self)
        self.layout = QVBoxLayout(self.view)
        self.layout.setContentsMargins(PAGE_MARGIN, SPACE_5, PAGE_MARGIN, SPACE_5)
        self.layout.setSpacing(SPACE_4)
        self.setWidget(self.view)
        self.setWidgetResizable(True)
        self.setFrameShape(SmoothScrollArea.Shape.NoFrame)
        # 透明背景：让窗口背景（浅色/深色主题色）透出来，深浅主题都正确；
        # 关掉它会露出 ScrollArea 自己的底色，深色主题下会变成浅底白字。
        self.enableTransparentBackground()
        try:
            self.setScrollAnimation(120)   # 滚轮/拖动更跟手（默认动画偏长）
        except Exception:
            pass

    def add(self, widget: QWidget, stretch: int = 0) -> None:
        self.layout.addWidget(widget, stretch)

    def add_stretch(self) -> None:
        self.layout.addStretch(1)
