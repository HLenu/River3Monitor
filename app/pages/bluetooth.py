"""蓝牙工具页：扫描设备、枚举服务、一次性读取与地址绑定。"""

from __future__ import annotations

from PySide6.QtWidgets import QHBoxLayout, QTableWidgetItem, QWidget
from qfluentwidgets import CaptionLabel, PrimaryPushButton, PushButton, TableWidget

from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, make_button, make_label


class BluetoothPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("bluetoothPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("蓝牙工具", "扫描周边 EcoFlow 设备、验证 BLE 直连与服务特征"))

        self.hint = make_label(
            CaptionLabel,
            "说明：设备通过加密通道读取遥测（只读不写入）。"
            "同一时间设备只允许一个蓝牙连接，官方 App 连着时电脑可能连不上。",
            self,
            wrap=True,
        )
        self.hint.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(self.hint)

        self.table = TableWidget(self)
        self.table.setColumnCount(4)
        self.table.setHorizontalHeaderLabels(["设备名称", "BLE MAC 地址", "信号 RSSI", "状态"])
        self.table.setMinimumHeight(260)
        self.add(self.table)

        toolbar = QWidget(self)
        row = QHBoxLayout(toolbar)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "扫描周边设备", toolbar, self._scan))
        row.addWidget(make_button(PushButton, "单次读取遥测（12秒）", toolbar, self._read_once))
        row.addWidget(make_button(PushButton, "绑定选中设备到配置", toolbar, self._remember))
        row.addStretch(1)
        self.add(toolbar)
        self.add_stretch()

        self._load_saved()

    def _load_saved(self) -> None:
        addr = str(ConfigStore.get(self.cfg, "ble.address", "") or "")
        if addr:
            self.table.setRowCount(1)
            self.table.setItem(0, 0, QTableWidgetItem("当前绑定设备"))
            self.table.setItem(0, 1, QTableWidgetItem(addr))
            self.table.setItem(0, 2, QTableWidgetItem("--"))
            self.table.setItem(0, 3, QTableWidgetItem("已在 config.toml 中配置"))

    def _scan(self) -> None:
        self.ctx.run_task(["probe", "--ble"], announce="正在执行蓝牙设备探测扫描")

    def _read_once(self) -> None:
        self.ctx.run_task(["ble-read"], announce="正在执行单次蓝牙读取测试")

    def _remember(self) -> None:
        row = self.table.currentRow()
        if row < 0:
            self.ctx.toast.emit("warning", "请先在列表中选中一行设备")
            return
        addr_item = self.table.item(row, 1)
        if not addr_item or not addr_item.text():
            return
        addr = addr_item.text().strip()
        ConfigStore.set(self.cfg, "ble.address", addr)
        self.ctx.save()
        self.ctx.toast.emit("success", f"已将蓝牙地址 {addr} 保存至配置")
