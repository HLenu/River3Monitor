"""页面基类：统一样式与滚动容器。"""

from __future__ import annotations

from PySide6.QtWidgets import QVBoxLayout, QWidget
from qfluentwidgets import SmoothScrollArea

from app.design import PAGE_MARGIN, SPACE_4, SPACE_5


class BasePage(SmoothScrollArea):
    """带顺滑滚动的内容页。"""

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
        self.enableTransparentBackground()
        try:
            self.setScrollAnimation(120)
        except Exception:
            pass

    def add(self, widget: QWidget, stretch: int = 0) -> None:
        self.layout.addWidget(widget, stretch)

    def add_stretch(self) -> None:
        self.layout.addStretch(1)
