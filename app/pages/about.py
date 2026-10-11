"""关于与诊断：版本、主题、体检、配置加密、目录、数据位置。"""

from __future__ import annotations

import os

from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import BodyLabel, CaptionLabel, ComboBox, PrimaryPushButton, PushButton

from app import APP_NAME, __version__, resources
from app.core.config_store import ConfigStore
from app.design import apply_appearance
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_label


class AboutPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("aboutPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader(APP_NAME, f"版本 {__version__}　·　EcoFlow RIVER 3 停电 / 低电量推送"))

        self.add(SectionLabel("外观"))
        self.theme_box = ComboBox(self)
        for label, value in [("跟随系统", "auto"), ("浅色", "light"), ("深色", "dark")]:
            self.theme_box.addItem(label, userData=value)
        saved = str(ConfigStore.get(self.cfg, "ui.theme", "auto"))
        for index in range(self.theme_box.count()):
            if self.theme_box.itemData(index) == saved:
                self.theme_box.setCurrentIndex(index)
        self.theme_box.currentIndexChanged.connect(self._apply_theme)
        self.add(SettingRow("主题", self.theme_box, "默认跟随 Windows 系统设置"))

        self.effects_box = ComboBox(self)
        for label, value in [("流畅优先（默认，关闭云母材质）", "smooth"), ("视觉效果优先（Win11 云母材质）", "fancy")]:
            self.effects_box.addItem(label, userData=value)
        saved_effects = str(ConfigStore.get(self.cfg, "ui.effects", "smooth"))
        for index in range(self.effects_box.count()):
            if self.effects_box.itemData(index) == saved_effects:
                self.effects_box.setCurrentIndex(index)
        self.effects_box.currentIndexChanged.connect(self._apply_effects)
        self.add(SettingRow("窗口特效", self.effects_box, "若感觉界面动画不够跟手，选「关闭特效」可明显改善"))

        self.add(SectionLabel("诊断与维护"))
        self.add(SettingRow("一键体检", make_button(PrimaryPushButton, "开始体检", self, self._doctor),
                            "检查环境、配置、设备、推送与开机自启，并实测推送一条"))
        self.add(SettingRow("自动修复", make_button(PushButton, "体检并修复", self, self._doctor_fix),
                            "清理过期文件、补齐配置项、必要时重启后台任务"))
        self.add(SettingRow("配置加密", make_button(PushButton, "加密敏感字段", self, self._encrypt),
                            "用 Windows DPAPI 加密 config.toml 里的密码与密钥（本机当前用户可解）"))

        self.add(SectionLabel("数据位置"))
        self.path_label = make_label(CaptionLabel, str(resources.app_dir()), self, wrap=True)
        self.add(SettingRow("程序与数据目录", make_button(PushButton, "打开目录", self, self._open_dir)))
        self.path_label.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(self.path_label)
        log_row = QWidget(self)
        row = QHBoxLayout(log_row)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(make_button(PushButton, "打开日志目录", log_row, self._open_logs))
        row.addWidget(make_button(PushButton, "打开配置文件", log_row, self._open_config))
        row.addStretch(1)
        self.add(log_row)

        self.add(SectionLabel("说明"))
        note = make_label(
            CaptionLabel,
            "本程序只读设备数据，不修改睿3 的任何设置；蓝牙通道不会执行绑定。"
            "卸载程序不会删除 config.toml 与日志，便于保留历史记录。",
            self,
            wrap=True,
        )
        note.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(note)
        self.add_stretch()

    # ------------------------------------------------------------------
    def _apply_theme(self, _index: int) -> None:
        theme = self.theme_box.currentData() or "auto"
        ConfigStore.set(self.cfg, "ui.theme", theme)
        self.ctx.cfg = self.cfg
        self.ctx.save()
        apply_appearance(theme)

    def _apply_effects(self, _index: int) -> None:
        value = self.effects_box.currentData() or "smooth"
        ConfigStore.set(self.cfg, "ui.effects", value)
        self.ctx.cfg = self.cfg
        self.ctx.save()
        window = self.window()
        try:
            window.setMicaEffectEnabled(value == "fancy")
        except Exception:
            pass
        self.ctx.toast.emit("info", "已切换窗口特效（若仍不跟手，可再关闭导航/滚动的平滑动画）")

    def _doctor(self) -> None:
        self.ctx.run_task(["doctor", "--no-notify"], announce="一键体检")

    def _doctor_fix(self) -> None:
        self.ctx.run_task(["doctor", "--fix"], announce="体检并自动修复")

    def _encrypt(self) -> None:
        self.ctx.run_task(["encrypt-config"], announce="加密配置中的敏感字段")

    def _open_dir(self) -> None:
        os.startfile(str(resources.app_dir()))  # noqa: S606

    def _open_logs(self) -> None:
        os.startfile(str(resources.logs_dir()))  # noqa: S606

    def _open_config(self) -> None:
        path = resources.config_path()
        if path.exists():
            os.startfile(str(path))  # noqa: S606
