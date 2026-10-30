"""关于与诊断页：版本信息、外观风格、一键体检、配置加密与数据目录。"""

from __future__ import annotations

import os

from PySide6.QtWidgets import QWidget
from qfluentwidgets import CheckBox, ComboBox, PrimaryPushButton, PushButton

from app import APP_NAME, __version__, resources
from app.core.config_store import ConfigStore
from app.design import apply_appearance, set_effects_level
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button


class AboutPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("aboutPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader(APP_NAME, f"版本 {__version__} · EcoFlow RIVER 3 / UPS 监控与电源保护系统"))

        self.add(SectionLabel("外观个性化"))
        self.theme_box = ComboBox(self)
        for label, val in [("跟随系统", "auto"), ("浅色明亮", "light"), ("深色暗黑", "dark")]:
            self.theme_box.addItem(label, userData=val)
        saved_theme = str(ConfigStore.get(self.cfg, "ui.theme", "auto"))
        for idx in range(self.theme_box.count()):
            if self.theme_box.itemData(idx) == saved_theme:
                self.theme_box.setCurrentIndex(idx)
        self.theme_box.currentIndexChanged.connect(self._apply_theme)
        self.add(SettingRow("颜色主题", self.theme_box, "支持明暗主题自适应切换"))

        self.effects_box = ComboBox(self)
        for label, val in [("流畅优先（关闭云母，降低 GPU 开销）", "smooth"), ("视觉优先（Win11 云母磨砂材质）", "fancy")]:
            self.effects_box.addItem(label, userData=val)
        saved_eff = str(ConfigStore.get(self.cfg, "ui.effects", "smooth"))
        for idx in range(self.effects_box.count()):
            if self.effects_box.itemData(idx) == saved_eff:
                self.effects_box.setCurrentIndex(idx)
        self.effects_box.currentIndexChanged.connect(self._apply_effects)
        self.add(SettingRow("窗口材质特效", self.effects_box, "在集成显卡或远程桌面下建议选择「流畅优先」"))

        self.add(SectionLabel("常规与后台驻留"))
        self.tray_switch = CheckBox(self)
        self.tray_switch.setText("关闭窗口后最小化到托盘")
        self.tray_switch.setChecked(bool(ConfigStore.get(self.cfg, "ui.close_to_tray", True)))
        self.tray_switch.stateChanged.connect(self._apply_tray)
        self.add(SettingRow("系统托盘驻留", self.tray_switch, "点击窗口关闭按钮时不退出程序，最小化到系统托盘持续守护"))

        self.add(SectionLabel("诊断与维护"))
        self.add(
            SettingRow(
                "一键体检",
                make_button(PrimaryPushButton, "开始体检", self, self._doctor),
                "全面检查系统环境、依赖组件、数据源连通性与自启任务状态",
            )
        )
        self.add(
            SettingRow(
                "自动修复",
                make_button(PushButton, "体检并自动修复", self, self._doctor_fix),
                "自动补齐缺省配置项、修复计划任务、校正环境配置",
            )
        )
        self.add(
            SettingRow(
                "敏感数据加密",
                make_button(PushButton, "加密配置文件密码", self, self._encrypt_config),
                "使用 Windows DPAPI 加密 config.toml 中的密码和密钥",
            )
        )
        self.add(
            SettingRow(
                "数据目录",
                make_button(PushButton, "打开程序数据目录", self, self._open_data_dir),
                f"当前目录: {resources.app_dir()}",
            )
        )
        self.add_stretch()

    def _apply_theme(self) -> None:
        val = self.theme_box.currentData()
        ConfigStore.set(self.cfg, "ui.theme", val)
        self.ctx.save()
        apply_appearance(val)

    def _apply_effects(self) -> None:
        val = self.effects_box.currentData()
        ConfigStore.set(self.cfg, "ui.effects", val)
        self.ctx.save()
        set_effects_level(val)
        main_win = self.window()
        if hasattr(main_win, "setMicaEffectEnabled"):
            try:
                main_win.setMicaEffectEnabled(val == "fancy")
            except Exception:
                pass

    def _apply_tray(self, state: int) -> None:
        ConfigStore.set(self.cfg, "ui.close_to_tray", bool(state))
        self.ctx.save()

    def _doctor(self) -> None:
        self.ctx.run_task(["doctor"], announce="正在执行系统体检与诊断")

    def _doctor_fix(self) -> None:
        self.ctx.run_task(["doctor", "--fix"], announce="正在执行系统体检与自动修复")

    def _encrypt_config(self) -> None:
        self.ctx.run_task(["encrypt-config"], announce="正在使用 Windows DPAPI 加密敏感配置")

    def _open_data_dir(self) -> None:
        d = resources.app_dir()
        d.mkdir(parents=True, exist_ok=True)
        try:
            os.startfile(str(d))
        except Exception as exc:
            self.ctx.toast.emit("error", f"无法打开目录: {exc}")
