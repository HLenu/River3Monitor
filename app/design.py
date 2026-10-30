"""设计常量与主题：8/4px 间距体系、统一字号、统一控件高度。"""

from __future__ import annotations

from PySide6.QtGui import QFont
from qfluentwidgets import FluentIcon as FIF
from qfluentwidgets import Theme, setTheme, setThemeColor

SPACE_1 = 4
SPACE_2 = 8
SPACE_3 = 12
SPACE_4 = 16
SPACE_5 = 20
SPACE_6 = 24
SPACE_8 = 32

CONTROL_HEIGHT = 32
CONTROL_WIDTH = 260
CARD_RADIUS = 6
PAGE_MARGIN = 28
CONTENT_MAX_WIDTH = 1000

FONT_PAGE_TITLE = 26
FONT_PAGE_SUBTITLE = 13
FONT_GROUP_TITLE = 14
FONT_BODY = 14
FONT_CAPTION = 12
FONT_METRIC = 32
FONT_METRIC_SMALL = 22

FONT_FAMILY = "Microsoft YaHei UI"
FONT_MONO = "Cascadia Mono"


def apply_appearance(theme: str = "auto", accent: str = "#0067c0") -> None:
    mapping = {"auto": Theme.AUTO, "light": Theme.LIGHT, "dark": Theme.DARK}
    setTheme(mapping.get(str(theme).lower(), Theme.AUTO))
    setThemeColor(accent)


def tune_qt_for_responsiveness(app) -> None:
    from PySide6.QtCore import Qt

    for effect in (
        Qt.UIEffect.UI_AnimateMenu,
        Qt.UIEffect.UI_AnimateCombo,
        Qt.UIEffect.UI_AnimateTooltip,
        Qt.UIEffect.UI_FadeMenu,
        Qt.UIEffect.UI_FadeTooltip,
    ):
        try:
            app.setEffectEnabled(effect, False)
        except Exception:
            pass


def apply_motion(level: str) -> bool:
    return str(level).lower() == "fancy"


_FANCY = False


def set_effects_level(level: str) -> bool:
    global _FANCY
    _FANCY = apply_motion(level)
    return _FANCY


def effects_are_fancy() -> bool:
    return _FANCY


def body_font(size: int = FONT_BODY, bold: bool = False) -> QFont:
    font = QFont(FONT_FAMILY, size)
    font.setBold(bold)
    return font


def mono_font(size: int = FONT_CAPTION) -> QFont:
    return QFont(FONT_MONO, size)


ICONS = {
    "dashboard": FIF.HOME,
    "source": FIF.CONNECT,
    "notify": FIF.MESSAGE,
    "power": FIF.POWER_BUTTON,
    "history": FIF.HISTORY,
    "bluetooth": FIF.BLUETOOTH,
    "logs": FIF.DOCUMENT,
    "about": FIF.INFO,
    "settings": FIF.SETTING,
}
