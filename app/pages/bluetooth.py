"""蓝牙工具页：扫描、枚举服务、读一次、记住设备（诊断用，弱化位置）。"""

from __future__ import annotations

import json

from PySide6.QtWidgets import QHBoxLayout, QTableWidgetItem, QWidget
from qfluentwidgets import BodyLabel, CaptionLabel, PrimaryPushButton, PushButton, TableWidget

from app import resources
from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SettingRow, make_button, make_label


class BluetoothPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("bluetoothPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("蓝牙工具", "扫描设备、枚举服务、验证本机蓝牙链路（只读，不做绑定）"))

        self.hint = make_label(
            CaptionLabel,
            "说明：睿3 的电量/功率通过加密通道读取（只读、不写设置）。"
            "同一时间只允许一个蓝牙连接，官方 App 连着时电脑可能连不上。",
            self,
            wrap=True,
        )
        self.hint.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(self.hint)

        self.table = TableWidget(self)
        self.table.setColumnCount(4)
        self.table.setHorizontalHeaderLabels(["名称", "BLE 地址", "信号", "说明"])
        self.table.setMinimumHeight(260)
        self.add(self.table)

        toolbar = QWidget(self)
        row = QHBoxLayout(toolbar)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "扫描蓝牙设备", toolbar, self.scan))
        row.addWidget(make_button(PushButton, "只枚举服务（诊断）", toolbar, self.enumerate_services))
        row.addWidget(make_button(PushButton, "用蓝牙读一次（12 秒）", toolbar, self.read_once))
        row.addWidget(make_button(PushButton, "记住选中设备", toolbar, self.remember))
        row.addStretch(1)
        self.add(toolbar)

        configured = str(ConfigStore.get(self.cfg, "ble.address", "") or "")
        self.add(SettingRow("当前记住的设备", make_label(CaptionLabel, configured or "（未设置）", self),
                            "「记住选中设备」会把地址写入 config.toml 的 [ble] 段"))
        self.add_stretch()

    # ------------------------------------------------------------------
    def scan(self) -> None:
        out = resources.logs_dir() / "_ble_scan.json"
        self.ctx.run_task(
            ["ble-scan", "--seconds", "8", "--json", str(out)], announce="扫描蓝牙设备"
        )
        self._load_scan_when_ready(out)

    def _load_scan_when_ready(self, path) -> None:
        from PySide6.QtCore import QTimer

        def check() -> None:
            if not path.exists():
                return
            try:
                devices = json.loads(path.read_text(encoding="utf-8"))
            except Exception:
                return
            self.table.setRowCount(len(devices))
            for r, dev in enumerate(devices):
                self.table.setItem(r, 0, QTableWidgetItem(str(dev.get("name") or "(无名)")))
                self.table.setItem(r, 1, QTableWidgetItem(str(dev.get("address", ""))))
                self.table.setItem(r, 2, QTableWidgetItem(str(dev.get("rssi", ""))))
                desc = dev.get("family") or ("其它蓝牙设备" if not dev.get("is_ecoflow") else "")
                self.table.setItem(r, 3, QTableWidgetItem(str(desc)))

        QTimer.singleShot(9000, check)

    def _selected_address(self) -> str:
        row = self.table.currentRow()
        if row < 0:
            return ""
        item = self.table.item(row, 1)
        return item.text().strip() if item else ""

    def enumerate_services(self) -> None:
        address = self._selected_address()
        if not address:
            self.ctx.toast.emit("warning", "请先扫描并选中一个设备")
            return
        self.ctx.run_task(["ble-info", "--address", address], announce="枚举蓝牙服务")

    def read_once(self) -> None:
        sn = str(ConfigStore.get(self.cfg, "ecoflow.device_sn", "") or "")
        address = self._selected_address() or str(ConfigStore.get(self.cfg, "ble.address", "") or "")
        argv = ["ble-read", "--seconds", "12"]
        if sn:
            argv += ["--sn", sn]
        if address:
            argv += ["--address", address]
        self.ctx.run_task(argv, announce="用蓝牙读取一次")

    def remember(self) -> None:
        address = self._selected_address()
        if not address:
            self.ctx.toast.emit("warning", "请先扫描并选中一个设备")
            return
        row = self.table.currentRow()
        name_item = self.table.item(row, 0)
        name = name_item.text() if name_item else ""
        ConfigStore.set(self.cfg, "ble.address", address)
        ConfigStore.set(self.cfg, "ble.name", name)
        ConfigStore.set(self.cfg, "ble.enabled", True)
        self.ctx.save()
        self.ctx.toast.emit("success", f"已记住 {name}（{address}）")
