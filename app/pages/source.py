"""监控与数据源：通道选择、账号、采集参数、多设备。"""

from __future__ import annotations

from PySide6.QtWidgets import QHBoxLayout, QTableWidgetItem, QWidget
from qfluentwidgets import (
    BodyLabel,
    ComboBox,
    LineEdit,
    PasswordLineEdit,
    PrimaryPushButton,
    PushButton,
    SpinBox,
    TableWidget,
)

from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input, make_label

SOURCE_LABELS = [
    ("auto", "自动（优先蓝牙直读，失败回退云端）"),
    ("ble", "只用蓝牙直读（本地、断网可用）"),
    ("app", "只用 EcoFlow App 账号（云端）"),
    ("public", "开发者平台密钥（仅非中国大陆账号）"),
    ("local", "本机 USB-UPS（仅睿3 Plus/Max）"),
    ("heartbeat", "只用市电心跳"),
]
HOST_LABELS = [
    ("api-cn.ecoflow.com", "中国大陆（api-cn）"),
    ("api.ecoflow.com", "国际 / 美国"),
    ("api-e.ecoflow.com", "欧洲"),
    ("api-a.ecoflow.com", "亚太"),
]


class SourcePage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("sourcePage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("监控与数据源", "选择数据从哪来、用哪个账号、多久读一次"))

        # ---- 数据源 ----
        self.add(SectionLabel("数据源"))
        self.source_box = ComboBox(self)
        for key, label in SOURCE_LABELS:
            self.source_box.addItem(label, userData=key)
        self._select(self.source_box, ConfigStore.get(self.cfg, "ecoflow.source", "auto"))
        self.add(SettingRow("取数通道", self.source_box, "推荐「自动」：优先本地蓝牙，连不上再走云端"))

        self.sn_edit = make_input(LineEdit, self, width=300, placeholder="R651XXXXXXXXXXXX")
        self.sn_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.device_sn", "")))
        self.add(SettingRow("设备序列号 SN", self.sn_edit, "EcoFlow App → 选中睿3 → 齿轮 → 设备信息 → SN"))

        self.email_edit = make_input(LineEdit, self, width=300, placeholder="邮箱或手机号")
        self.email_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_email", "")))
        self.add(SettingRow("App 账号", self.email_edit, "手机号注册的就填手机号"))

        self.password_edit = PasswordLineEdit(self)
        self.password_edit.setFixedWidth(300)
        self.password_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_password", "")))
        self.add(SettingRow("App 密码", self.password_edit, "保存在本机；可用「关于」页的加密功能加密存储"))

        self.area_edit = make_input(LineEdit, self, width=120, text=str(ConfigStore.get(self.cfg, "ecoflow.app_area_code", "86")))
        self.add(SettingRow("手机号区号", self.area_edit, "仅手机号登录时需要，中国大陆 86"))

        self.host_box = ComboBox(self)
        for host, label in HOST_LABELS:
            self.host_box.addItem(label, userData=host)
        self._select(self.host_box, ConfigStore.get(self.cfg, "ecoflow.app_host", "api-cn.ecoflow.com"))
        self.add(SettingRow("账号所属区域", self.host_box, "大陆版 App 账号用 api-cn；选错会报「账号不存在或密码错误」"))

        # ---- 采集参数 ----
        self.add(SectionLabel("采集与判定"))
        self.poll_spin = SpinBox(self)
        self.poll_spin.setRange(3, 600)
        self.poll_spin.setValue(int(ConfigStore.get(self.cfg, "monitor.poll_seconds", 10)))
        self.add(SettingRow("轮询间隔（秒）", self.poll_spin, "越小越及时；云端通道建议 ≥10 秒"))

        self.confirm_spin = SpinBox(self)
        self.confirm_spin.setRange(1, 10)
        self.confirm_spin.setValue(int(ConfigStore.get(self.cfg, "monitor.confirm_samples", 2)))
        self.add(SettingRow("确认次数", self.confirm_spin, "连续几次判定异常才推送（防抖）"))

        self.rule_box = ComboBox(self)
        for key, label in [("auto", "自动（推荐）"), ("ac_power", "按输入功率"), ("ac_vol", "按输入电压"), ("chg_state", "按充放电状态")]:
            self.rule_box.addItem(label, userData=key)
        self._select(self.rule_box, ConfigStore.get(self.cfg, "monitor.grid_rule", "auto"))
        self.add(SettingRow("停电判定规则", self.rule_box, "睿3 基础版不上报输入电压，保持「自动」即可"))

        # ---- 多设备 ----
        self.add(SectionLabel("额外设备（可选）"))
        self.table = TableWidget(self)
        self.table.setColumnCount(3)
        self.table.setHorizontalHeaderLabels(["名称", "通道", "序列号 SN"])
        self.table.setMinimumHeight(120)
        self._load_devices()
        self.add(self.table)

        toolbar = QWidget(self)
        row = QHBoxLayout(toolbar)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(make_button(PushButton, "添加一行", toolbar, self._add_device_row))
        row.addWidget(make_button(PushButton, "删除选中", toolbar, self._remove_device_row))
        row.addStretch(1)
        self.add(toolbar)

        # ---- 操作 ----
        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存配置", actions, self.save))
        row.addWidget(make_button(PushButton, "测试连接并读取数据", actions, self.test_connection))
        row.addWidget(make_button(PushButton, "导出原始字段（dump）", actions, lambda: self.ctx.run_task(["dump"], announce="导出原始字段")))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

    # ------------------------------------------------------------------
    @staticmethod
    def _select(box: ComboBox, value) -> None:
        for index in range(box.count()):
            if box.itemData(index) == value:
                box.setCurrentIndex(index)
                return

    def _load_devices(self) -> None:
        devices = ConfigStore.get(self.cfg, "device", []) or []
        self.table.setRowCount(len(devices))
        for r, entry in enumerate(devices):
            self.table.setItem(r, 0, QTableWidgetItem(str(entry.get("name", ""))))
            self.table.setItem(r, 1, QTableWidgetItem(str(entry.get("source", "app"))))
            self.table.setItem(r, 2, QTableWidgetItem(str(entry.get("sn", ""))))

    def _add_device_row(self) -> None:
        rows = self.table.rowCount()
        self.table.insertRow(rows)
        self.table.setItem(rows, 0, QTableWidgetItem("新设备"))
        self.table.setItem(rows, 1, QTableWidgetItem("app"))
        self.table.setItem(rows, 2, QTableWidgetItem(""))

    def _remove_device_row(self) -> None:
        row = self.table.currentRow()
        if row >= 0:
            self.table.removeRow(row)

    # ------------------------------------------------------------------
    def collect(self) -> dict:
        cfg = self.cfg
        ConfigStore.set(cfg, "ecoflow.source", self.source_box.currentData())
        ConfigStore.set(cfg, "ecoflow.device_sn", self.sn_edit.text().strip())
        ConfigStore.set(cfg, "ecoflow.app_email", self.email_edit.text().strip())
        ConfigStore.set(cfg, "ecoflow.app_password", self.password_edit.text())
        ConfigStore.set(cfg, "ecoflow.app_area_code", self.area_edit.text().strip() or "86")
        ConfigStore.set(cfg, "ecoflow.app_host", self.host_box.currentData())
        ConfigStore.set(cfg, "monitor.poll_seconds", int(self.poll_spin.value()))
        ConfigStore.set(cfg, "monitor.confirm_samples", int(self.confirm_spin.value()))
        ConfigStore.set(cfg, "monitor.grid_rule", self.rule_box.currentData())
        devices = []
        for r in range(self.table.rowCount()):
            name = self.table.item(r, 0).text().strip() if self.table.item(r, 0) else ""
            source = self.table.item(r, 1).text().strip() if self.table.item(r, 1) else "app"
            sn = self.table.item(r, 2).text().strip() if self.table.item(r, 2) else ""
            if sn:
                devices.append({"name": name or sn, "source": source or "app", "sn": sn})
        cfg["device"] = devices
        return cfg

    def save(self) -> None:
        self.collect()
        self.ctx.cfg = self.cfg
        self.ctx.save()

    def test_connection(self) -> None:
        self.save()
        self.ctx.run_task(["probe", "--no-notify"], announce="测试连接并读取数据")
