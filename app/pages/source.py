"""监控与数据源页：通道选择、账号配置、多设备与连接探测。"""

from __future__ import annotations

from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import (
    ComboBox,
    LineEdit,
    PasswordLineEdit,
    PrimaryPushButton,
    PushButton,
    SpinBox,
)

from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input

SOURCE_LABELS = [
    ("auto", "自动（优先本地蓝牙直读，失败回退云端）"),
    ("ble", "只用本地蓝牙直读（局域/离线可用）"),
    ("app", "只用 EcoFlow App 账号（云端 MQTT）"),
    ("public", "开发者平台开放 API（仅海外支持）"),
    ("local", "本机 USB-UPS（针对带 USB HID 接口的机型）"),
    ("heartbeat", "只用市电心跳监听（UDP Heartbeat）"),
]

HOST_LABELS = [
    ("api-cn.ecoflow.com", "中国大陆（api-cn.ecoflow.com）"),
    ("api.ecoflow.com", "国际 / 美国（api.ecoflow.com）"),
    ("api-e.ecoflow.com", "欧洲（api-e.ecoflow.com）"),
    ("api-a.ecoflow.com", "亚太（api-a.ecoflow.com）"),
]


class SourcePage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("sourcePage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("监控与数据源", "配置数据采集来源、账号凭据与轮询周期"))

        self.add(SectionLabel("数据来源"))
        self.source_box = ComboBox(self)
        for key, label in SOURCE_LABELS:
            self.source_box.addItem(label, userData=key)
        self._select(self.source_box, ConfigStore.get(self.cfg, "ecoflow.source", "auto"))
        self.add(SettingRow("取数通道", self.source_box, "推荐「自动」：优先本地蓝牙直连，离线断网亦可正常工作"))

        self.sn_edit = make_input(LineEdit, self, width=300, placeholder="例如 R651XXXXXXXXXXXX")
        self.sn_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.device_sn", "")))
        self.add(SettingRow("设备序列号 SN", self.sn_edit, "可在 EcoFlow App 设备设置或机身铭牌查看"))

        self.email_edit = make_input(LineEdit, self, width=300, placeholder="注册邮箱或手机号")
        self.email_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_email", "")))
        self.add(SettingRow("App 账号", self.email_edit, "用于云端数据同步"))

        self.password_edit = PasswordLineEdit(self)
        self.password_edit.setFixedWidth(300)
        self.password_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_password", "")))
        self.add(SettingRow("App 密码", self.password_edit, "存储于本机配置，保存时自动经 Windows DPAPI 加密"))

        self.area_edit = make_input(LineEdit, self, width=120, text=str(ConfigStore.get(self.cfg, "ecoflow.app_area_code", "86")))
        self.add(SettingRow("手机号区号", self.area_edit, "若使用手机号登录需填写，中国大陆填 86"))

        self.host_box = ComboBox(self)
        for host, label in HOST_LABELS:
            self.host_box.addItem(label, userData=host)
        self._select(self.host_box, ConfigStore.get(self.cfg, "ecoflow.app_host", "api-cn.ecoflow.com"))
        self.add(SettingRow("云端接入服务器", self.host_box, "中国大陆账号请选择 api-cn"))

        self.add(SectionLabel("轮询频率"))
        self.poll_box = SpinBox(self)
        self.poll_box.setRange(2, 300)
        self.poll_box.setValue(int(ConfigStore.get(self.cfg, "monitor.poll_seconds", ConfigStore.get(self.cfg, "monitor.poll_interval", 10))))
        self.add(SettingRow("采样间隔（秒）", self.poll_box, "推荐 5~15 秒；越短实时性越高"))

        self.ble_addr_edit = make_input(LineEdit, self, width=300, placeholder="例如 XX:XX:XX:XX:XX:XX")
        self.ble_addr_edit.setText(str(ConfigStore.get(self.cfg, "ble.address", "")))
        self.add(SettingRow("固定蓝牙 MAC 地址", self.ble_addr_edit, "留空则通过设备 SN 或广播名自动扫描匹配"))

        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存配置", actions, self._save))
        row.addWidget(make_button(PushButton, "测试探测（Probe）", actions, self._probe))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

    def _select(self, combo: ComboBox, value: str) -> None:
        for idx in range(combo.count()):
            if combo.itemData(idx) == value:
                combo.setCurrentIndex(idx)
                return

    def _save(self) -> None:
        ConfigStore.set(self.cfg, "ecoflow.source", self.source_box.currentData())
        ConfigStore.set(self.cfg, "ecoflow.device_sn", self.sn_edit.text().strip())
        ConfigStore.set(self.cfg, "ecoflow.app_email", self.email_edit.text().strip())
        ConfigStore.set(self.cfg, "ecoflow.app_password", self.password_edit.text())
        ConfigStore.set(self.cfg, "ecoflow.app_area_code", self.area_edit.text().strip())
        ConfigStore.set(self.cfg, "ecoflow.app_host", self.host_box.currentData())
        poll_sec = int(self.poll_box.value())
        ConfigStore.set(self.cfg, "monitor.poll_seconds", poll_sec)
        ConfigStore.set(self.cfg, "monitor.poll_interval", poll_sec)
        ble_addr = self.ble_addr_edit.text().strip()
        ConfigStore.set(self.cfg, "ble.address", ble_addr)
        if ble_addr:
            ConfigStore.set(self.cfg, "ble.enabled", True)
        self.ctx.save()

    def _probe(self) -> None:
        self._save()
        self.ctx.run_task(["probe"], announce="正在执行设备连接探测")
