"""电源保护页：低电量告警、自动安全关机、提醒时段、开机自启、局域网状态页与系统托盘。"""

from __future__ import annotations

from copy import deepcopy

from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import (
    CaptionLabel,
    CheckBox,
    LineEdit,
    PrimaryPushButton,
    PushButton,
    SpinBox,
)

from app.core import autostart
from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input, make_label


class PowerPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("powerPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("电源保护与后台运行", "低电量提醒档位、自动安全关机、计划任务守护与后台驻留"))

        # ---- 1. 低电量告警 ----
        self.add(SectionLabel("低电量告警档位"))
        default_th = [50, 30, 20, 10]
        curr_th = ConfigStore.get(self.cfg, "monitor.low_battery_thresholds", default_th)
        self.th_edit = make_input(LineEdit, self, width=300, text=",".join(str(x) for x in curr_th))
        self.add(SettingRow("告警档位（%）", self.th_edit, "逗号分隔，跌破每档时各推送一次告警"))

        self.safe_check = CheckBox(self)
        self.safe_check.setText("自动补齐安全档")
        self.safe_check.setChecked(bool(ConfigStore.get(self.cfg, "monitor.auto_safe_threshold", True)))
        self.add(SettingRow("自动补齐下限", self.safe_check, "若设备设有放电保护下限，自动在其上方加一道告警档位"))

        self.only_outage = CheckBox(self)
        self.only_outage.setText("仅在停电时触发")
        self.only_outage.setChecked(bool(ConfigStore.get(self.cfg, "monitor.low_battery_only_on_outage", True)))
        self.add(SettingRow("市电正常时静默", self.only_outage, "勾选后仅在市电中断用电池供电时发送低电量告警"))

        self.repeat_low = SpinBox(self)
        self.repeat_low.setRange(0, 240)
        self.repeat_low.setValue(int(ConfigStore.get(self.cfg, "monitor.repeat_low_battery_minutes", 10)))
        self.add(SettingRow("低电量重复提醒（分钟）", self.repeat_low, "持续处于低电量时重复提醒间隔（0 表示不重复，每档只提醒一次）"))

        self.quiet_edit = make_input(LineEdit, self, width=200, text=str(ConfigStore.get(self.cfg, "monitor.quiet_hours", "")))
        self.add(SettingRow("免打扰安静时段", self.quiet_edit, "例如 23:00-07:00，该时段内只推停电与紧急低电量告警"))

        self.digest_spin = SpinBox(self)
        self.digest_spin.setRange(-1, 23)
        self.digest_spin.setValue(int(ConfigStore.get(self.cfg, "monitor.digest_hour", 9)))
        self.add(SettingRow("每日运行小结时间（点）", self.digest_spin, "-1 表示关闭；每天指定整点推送昨日供电小结"))

        # ---- 2. 自动安全关机 ----
        self.add(SectionLabel("自动安全关机保护"))
        self.shutdown_enable = CheckBox(self)
        self.shutdown_enable.setText("启用电脑自动关机")
        self.shutdown_enable.setChecked(bool(ConfigStore.get(self.cfg, "safety.auto_shutdown", False)))
        self.add(SettingRow("安全关机开关", self.shutdown_enable, "停电且电量耗尽前执行 shutdown /s，保护系统与数据免受意外掉电破坏"))

        self.shutdown_bat = SpinBox(self)
        self.shutdown_bat.setRange(1, 95)
        self.shutdown_bat.setValue(int(ConfigStore.get(self.cfg, "safety.shutdown_at_soc", 10)))
        self.add(SettingRow("触发关机电量（%）", self.shutdown_bat, "建议比电池放电下限高 5% 左右"))

        self.grace_spin = SpinBox(self)
        self.grace_spin.setRange(10, 600)
        self.grace_spin.setValue(int(ConfigStore.get(self.cfg, "safety.grace_seconds", 60)))
        self.add(SettingRow("关机倒计时缓冲（秒）", self.grace_spin, "系统弹出倒计时提示窗口，留出保存未完成工作的时间"))

        self.shutdown_dry = CheckBox(self)
        self.shutdown_dry.setText("Dry-Run 演练模式（仅记录日志与发送通知，不真关机）")
        self.shutdown_dry.setChecked(bool(ConfigStore.get(self.cfg, "safety.dry_run", False)))
        self.add(SettingRow("演练模式", self.shutdown_dry, "首次部署建议开启演练，确认逻辑触发无误后再关闭"))

        self.cancel_on_recovery = CheckBox("市电恢复后取消关机", self)
        self.cancel_on_recovery.setChecked(bool(ConfigStore.get(self.cfg, "safety.cancel_on_power_restored", True)))
        self.add(SettingRow("恢复供电保护", self.cancel_on_recovery))

        self.custom_cmd_edit = make_input(LineEdit, self, width=300, text=str(ConfigStore.get(self.cfg, "safety.command", "")))
        self.add(SettingRow("自定义关机命令", self.custom_cmd_edit, "留空使用系统默认命令"))

        self.cancel_cmd_edit = make_input(LineEdit, self, width=300, text=str(ConfigStore.get(self.cfg, "safety.cancel_command", "")))
        self.add(SettingRow("自定义取消关机命令", self.cancel_cmd_edit))

        shutdown_actions = QWidget(self)
        s_row = QHBoxLayout(shutdown_actions)
        s_row.setContentsMargins(0, 0, 0, 0)
        s_row.addWidget(make_button(PushButton, "紧急取消关机（cancel-shutdown）", shutdown_actions, self._cancel_shutdown))
        s_row.addStretch(1)
        self.add(shutdown_actions)

        # ---- 3. Windows 计划任务原生自启 ----
        self.add(SectionLabel("Windows 开机自启守护"))
        self.task_status_lbl = make_label(CaptionLabel, f"当前状态: {autostart.status()}", self)
        self.add(SettingRow("计划任务状态", self.task_status_lbl, "使用 Windows Task Scheduler 原生接口，登录时后台静默守护，零 PowerShell 依赖"))

        task_actions = QWidget(self)
        t_row = QHBoxLayout(task_actions)
        t_row.setContentsMargins(0, 0, 0, 0)
        t_row.addWidget(make_button(PrimaryPushButton, "注册/更新自启动任务", task_actions, self._install_task))
        t_row.addWidget(make_button(PushButton, "注销自启动任务", task_actions, self._uninstall_task))
        t_row.addWidget(make_button(PushButton, "重启后台任务", task_actions, self._restart_task))
        t_row.addStretch(1)
        self.add(task_actions)

        # ---- 4. 局域网只读状态页 ----
        self.add(SectionLabel("局域网只读状态页"))
        self.web_check = CheckBox(self)
        self.web_check.setText("启用 Web 状态服务")
        self.web_check.setChecked(bool(ConfigStore.get(self.cfg, "web.enabled", False)))
        self.add(SettingRow("局域网状态页", self.web_check, "手机或平板同一局域网浏览器访问 http://电脑IP:端口 查看电量与曲线"))

        self.web_port = SpinBox(self)
        self.web_port.setRange(1024, 65535)
        self.web_port.setValue(int(ConfigStore.get(self.cfg, "web.port", 8765)))
        self.add(SettingRow("状态页监听端口", self.web_port))

        self.web_token = make_input(LineEdit, self, width=200, text=str(ConfigStore.get(self.cfg, "web.token", "")))
        self.add(SettingRow("访问口令 Token", self.web_token, "可选口令保护；设置后访问须添加 ?t=口令"))

        # ---- 5. 桌面小工具与托盘 ----
        self.add(SectionLabel("桌面小工具与系统托盘"))
        self.mini_bar_chk = CheckBox(self)
        self.mini_bar_chk.setText("显示桌面迷你悬浮条")
        self.mini_bar_chk.setChecked(bool(ConfigStore.get(self.cfg, "ui.mini_bar", False)))
        self.mini_bar_chk.stateChanged.connect(self._on_mini_bar_toggled)
        self.add(SettingRow("迷你悬浮条", self.mini_bar_chk, "置顶显示当前供电状态、电量与负载功率，支持拖动与双击返回主界面"))

        self.close_to_tray_chk = CheckBox(self)
        self.close_to_tray_chk.setText("关闭窗口后最小化到托盘")
        self.close_to_tray_chk.setChecked(bool(ConfigStore.get(self.cfg, "ui.close_to_tray", True)))
        self.close_to_tray_chk.toggled.connect(self._on_close_to_tray_toggled)
        self.add(SettingRow("托盘后台驻留", self.close_to_tray_chk, "点击窗口关闭按钮时不退出程序，最小化至右下角系统托盘"))

        # ---- 保存按钮 ----
        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存配置", actions, self._save))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

    def _on_mini_bar_toggled(self, state: int) -> None:
        win = self.window()
        if hasattr(win, "set_mini_bar_visible"):
            win.set_mini_bar_visible(bool(state), persist=True)

    def _on_close_to_tray_toggled(self, checked: bool) -> None:
        win = self.window()
        if hasattr(win, "set_close_to_tray"):
            win.set_close_to_tray(checked)

    def _save(self) -> None:
        data = deepcopy(self.cfg)
        thresholds = [int(value) for x in self.th_edit.text().split(",") if (value := x.strip()).isdecimal()]
        ConfigStore.set(data, "monitor.low_battery_thresholds", sorted(thresholds, reverse=True))
        ConfigStore.set(data, "monitor.auto_safe_threshold", self.safe_check.isChecked())
        ConfigStore.set(data, "monitor.low_battery_only_on_outage", self.only_outage.isChecked())
        ConfigStore.set(data, "monitor.repeat_low_battery_minutes", int(self.repeat_low.value()))
        ConfigStore.set(data, "monitor.quiet_hours", self.quiet_edit.text().strip())
        ConfigStore.set(data, "monitor.digest_hour", int(self.digest_spin.value()))

        ConfigStore.set(data, "safety.auto_shutdown", self.shutdown_enable.isChecked())
        ConfigStore.set(data, "safety.shutdown_at_soc", int(self.shutdown_bat.value()))
        ConfigStore.set(data, "safety.grace_seconds", int(self.grace_spin.value()))
        ConfigStore.set(data, "safety.dry_run", self.shutdown_dry.isChecked())
        ConfigStore.set(data, "safety.cancel_on_power_restored", self.cancel_on_recovery.isChecked())
        ConfigStore.set(data, "safety.command", self.custom_cmd_edit.text().strip())
        ConfigStore.set(data, "safety.cancel_command", self.cancel_cmd_edit.text().strip())

        ConfigStore.set(data, "web.enabled", self.web_check.isChecked())
        ConfigStore.set(data, "web.port", int(self.web_port.value()))
        ConfigStore.set(data, "web.token", self.web_token.text().strip())

        web_changed = data.get("web") != self.cfg.get("web")
        if not self.ctx.save(data):
            return
        if web_changed and self.ctx.monitor_running():
            self.ctx.restart_monitor()
        self.ctx.apply_safety_config()

        poll = max(3.0, float(ConfigStore.get(data, "monitor.poll_seconds", 10)))
        samples = max(1, int(ConfigStore.get(data, "monitor.confirm_samples", 2)))
        if self.shutdown_enable.isChecked() and self.grace_spin.value() <= poll * samples:
            self.ctx.toast.emit("warning", f"建议将关机倒计时设为超过 {poll * samples:g} 秒，留出确认市电恢复的时间")

    def _cancel_shutdown(self) -> None:
        self.ctx.run_task(["cancel-shutdown"], announce="正在执行取消关机指令")

    def _install_task(self) -> None:
        ok, msg = autostart.install()
        self.task_status_lbl.setText(f"当前状态: {autostart.status()}")
        self.ctx.toast.emit("success" if ok else "error", msg)

    def _uninstall_task(self) -> None:
        ok, msg = autostart.uninstall()
        self.task_status_lbl.setText(f"当前状态: {autostart.status()}")
        self.ctx.toast.emit("info" if ok else "error", msg)

    def _restart_task(self) -> None:
        ok, msg = autostart.restart()
        self.task_status_lbl.setText(f"当前状态: {autostart.status()}")
        self.ctx.toast.emit("info" if ok else "error", msg)
