"""电源保护：告警档位、自动安全关机、静默时段、随身自启、日报、局域网状态页。"""

from __future__ import annotations

import subprocess

from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import (
    BodyLabel,
    CheckBox,
    ComboBox,
    LineEdit,
    MessageBox,
    PasswordLineEdit,
    PrimaryPushButton,
    PushButton,
    SpinBox,
)

from app.core.config_store import ConfigStore
from app.core import autostart
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input, make_label


class PowerPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("powerPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("电源保护", "低电量提醒、断电前安全关机与后台运行方式"))

        # ---- 低电量告警 ----
        self.add(SectionLabel("低电量告警"))
        self.thresholds_edit = make_input(
            LineEdit, self, width=300,
            text=",".join(str(x) for x in ConfigStore.get(self.cfg, "monitor.low_battery_thresholds", [50, 30, 20, 10])),
        )
        self.add(SettingRow("告警档位（%）", self.thresholds_edit, "逗号分隔，例如 50,30,20,15；跌破每档各提醒一次"))

        self.safe_check = CheckBox(self)
        self.safe_check.setText("自动补安全档")
        self.safe_check.setChecked(bool(ConfigStore.get(self.cfg, "monitor.auto_safe_threshold", True)))
        self.add(SettingRow("低于放电下限的档位无效", self.safe_check, "设备触及放电下限会直接断电，程序会自动补一档"))

        self.only_outage = CheckBox(self)
        self.only_outage.setText("只在停电时提醒")
        self.only_outage.setChecked(bool(ConfigStore.get(self.cfg, "monitor.low_battery_only_on_outage", True)))
        self.add(SettingRow("低电量提醒时机", self.only_outage, "取消勾选则市电正常时也提醒"))

        # ---- 自动安全关机 ----
        self.add(SectionLabel("自动安全关机"))
        self.shutdown_check = CheckBox(self)
        self.shutdown_check.setText("启用")
        self.shutdown_check.setChecked(bool(ConfigStore.get(self.cfg, "safety.auto_shutdown", False)))
        self.add(SettingRow("停电中电量过低时自动关机", self.shutdown_check, "让电脑在电池耗尽前干净关机；随时可用 cancel-shutdown 取消"))

        self.shutdown_soc = SpinBox(self)
        self.shutdown_soc.setRange(1, 95)
        self.shutdown_soc.setValue(int(ConfigStore.get(self.cfg, "safety.shutdown_at_soc", 10)))
        self.add(SettingRow("关机阈值（%）", self.shutdown_soc, "建议比放电下限高 5% 左右"))

        self.grace_spin = SpinBox(self)
        self.grace_spin.setRange(10, 600)
        self.grace_spin.setValue(int(ConfigStore.get(self.cfg, "safety.grace_seconds", 60)))
        self.add(SettingRow("关机倒计时（秒）", self.grace_spin, "留出保存工作的时间"))

        # ---- 提醒行为 ----
        self.add(SectionLabel("提醒行为"))
        self.repeat_low = SpinBox(self)
        self.repeat_low.setRange(0, 240)
        self.repeat_low.setValue(int(ConfigStore.get(self.cfg, "monitor.repeat_low_battery_minutes", 10)))
        self.add(SettingRow("低电量重复提醒（分钟）", self.repeat_low, "0 = 不重复"))

        self.quiet_edit = make_input(LineEdit, self, width=200, text=str(ConfigStore.get(self.cfg, "monitor.quiet_hours", "")))
        self.add(SettingRow("安静时段", self.quiet_edit, "例如 23:30-07:00，该时段只推停电与紧急低电量"))

        self.digest_spin = SpinBox(self)
        self.digest_spin.setRange(-1, 23)
        self.digest_spin.setValue(int(ConfigStore.get(self.cfg, "monitor.digest_hour", 9)))
        self.add(SettingRow("每日小结时间（点）", self.digest_spin, "-1 = 关闭；每天推一条昨日统计"))

        # ---- 桌面小工具 ----
        self.add(SectionLabel("桌面小工具"))
        self.mini_check = CheckBox(self)
        self.mini_check.setText("启用")
        self.mini_check.setChecked(bool(ConfigStore.get(self.cfg, "ui.mini_bar", False)))
        self.mini_check.stateChanged.connect(self._toggle_mini_bar)
        self.add(SettingRow("迷你悬浮条（桌面置顶小条）", self.mini_check,
                            "随时看电量 / 功率；可拖动，双击回主界面，右键有菜单"))

        # ---- 后台运行 ----
        self.add(SectionLabel("后台运行与远程查看"))
        self.autostart_box = ComboBox(self)
        self.autostart_box.addItem("已安装", userData=True)
        self.autostart_box.addItem("未安装", userData=False)
        self.autostart_box.setEnabled(False)
        self._refresh_autostart()
        self.add(SettingRow("开机自启（登录后自动后台监控）", self.autostart_box, "安装包安装时可勾选；这里也可随时安装/移除"))

        self.web_check = CheckBox(self)
        self.web_check.setText("启用")
        self.web_check.setChecked(bool(ConfigStore.get(self.cfg, "web.enabled", False)))
        self.add(SettingRow("局域网只读状态页", self.web_check, "手机浏览器打开 http://电脑IP:端口/ 查看电量与曲线"))

        self.web_port = SpinBox(self)
        self.web_port.setRange(1024, 65535)
        self.web_port.setValue(int(ConfigStore.get(self.cfg, "web.port", 8765)))
        self.add(SettingRow("状态页端口", self.web_port))

        self.web_token = make_input(LineEdit, self, width=200, text=str(ConfigStore.get(self.cfg, "web.token", "")))
        self.add(SettingRow("状态页口令", self.web_token, "可留空；填了访问时要加 ?t=口令"))

        # ---- 操作 ----
        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存配置", actions, self.save))
        row.addWidget(make_button(PushButton, "安装开机自启", actions, lambda: self._task("install")))
        row.addWidget(make_button(PushButton, "移除开机自启", actions, lambda: self._task("remove")))
        row.addWidget(make_button(PushButton, "取消关机倒计时", actions, self.cancel_shutdown))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

    # ------------------------------------------------------------------
    def _refresh_autostart(self) -> None:
        try:
            installed = autostart.is_installed()
        except Exception:
            installed = False
        self.autostart_box.setCurrentIndex(0 if installed else 1)

    def _task(self, action: str) -> None:
        self.save()
        ok, info = autostart.install() if action == "install" else autostart.remove()
        if ok:
            self.ctx.toast.emit("success", "已安装开机自启" if action == "install" else "已移除开机自启")
        else:
            self.ctx.toast.emit("error", f"操作失败：{info}")
        self._refresh_autostart()

    def cancel_shutdown(self) -> None:
        self.ctx.run_task(["cancel-shutdown"], announce="取消关机倒计时")

    # ------------------------------------------------------------------
    def _toggle_mini_bar(self) -> None:
        """勾选/取消即时生效（是否持久化由「保存配置」决定）。"""
        window = self.window()
        if hasattr(window, "set_mini_bar_visible"):
            window.set_mini_bar_visible(bool(self.mini_check.isChecked()))

    def sync_mini_bar(self, visible: bool) -> None:
        """供主窗口回写（例如在小条右键菜单里关掉时）。"""
        self.mini_check.blockSignals(True)
        self.mini_check.setChecked(bool(visible))
        self.mini_check.blockSignals(False)

    def collect(self) -> dict:
        raw = self.thresholds_edit.text().replace("，", ",")
        try:
            thresholds = sorted({int(float(x)) for x in raw.split(",") if x.strip()}, reverse=True)
        except Exception:
            thresholds = [50, 30, 20, 10]
        ConfigStore.set(self.cfg, "monitor.low_battery_thresholds", thresholds or [50, 30, 20, 10])
        ConfigStore.set(self.cfg, "monitor.auto_safe_threshold", self.safe_check.isChecked())
        ConfigStore.set(self.cfg, "monitor.low_battery_only_on_outage", self.only_outage.isChecked())
        ConfigStore.set(self.cfg, "monitor.repeat_low_battery_minutes", int(self.repeat_low.value()))
        ConfigStore.set(self.cfg, "monitor.quiet_hours", self.quiet_edit.text().strip())
        ConfigStore.set(self.cfg, "monitor.digest_hour", int(self.digest_spin.value()))
        ConfigStore.set(self.cfg, "safety.auto_shutdown", self.shutdown_check.isChecked())
        ConfigStore.set(self.cfg, "safety.shutdown_at_soc", int(self.shutdown_soc.value()))
        ConfigStore.set(self.cfg, "safety.grace_seconds", int(self.grace_spin.value()))
        ConfigStore.set(self.cfg, "web.enabled", self.web_check.isChecked())
        ConfigStore.set(self.cfg, "web.port", int(self.web_port.value()))
        ConfigStore.set(self.cfg, "web.token", self.web_token.text().strip())
        ConfigStore.set(self.cfg, "ui.mini_bar", self.mini_check.isChecked())
        return self.cfg

    def save(self) -> None:
        self.collect()
        self.ctx.cfg = self.cfg
        self.ctx.save()
        if self.shutdown_check.isChecked():
            MessageBox(
                "已启用自动安全关机",
                "停电中电量跌破阈值时，程序会执行系统关机（带倒计时）。\n"
                "想临时取消：点「取消关机倒计时」，或运行 cancel-shutdown。",
                self,
            ).exec()
