"""设置与工具聚合中心：PowerToys 风格选项卡管理数据源、蓝牙、诊断、外观及实时日志。"""

from __future__ import annotations

import json
import os
from collections import deque
from copy import deepcopy

from PySide6.QtCore import Qt
from PySide6.QtGui import QFont
from PySide6.QtWidgets import QHBoxLayout, QStackedWidget, QTableWidgetItem, QVBoxLayout, QWidget
from qfluentwidgets import (
    CaptionLabel,
    CheckBox,
    ComboBox,
    LineEdit,
    PasswordLineEdit,
    PlainTextEdit,
    PrimaryPushButton,
    PushButton,
    SegmentedWidget,
    SimpleCardWidget,
    SpinBox,
    StrongBodyLabel,
    TableWidget,
)

from app import APP_NAME, __version__, resources
from app.core.config_store import ConfigStore
from app.design import FONT_MONO, SPACE_2, SPACE_3, apply_appearance, set_effects_level
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input, make_label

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


class SettingsPage(BasePage):
    MAX_LOG_LINES = 2000

    def __init__(self, ctx, parent=None):
        super().__init__("settingsPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg

        self.add(PageHeader("设置与工具中心", f"版本 {__version__} · 数据源、蓝牙直读、系统诊断、外观偏好与实时日志"))

        # 顶部分段导航
        self.pivot = SegmentedWidget(self)
        self.stacked = QStackedWidget(self)

        # 1. 数据源
        self.tab_source = self._build_source_tab()
        self.stacked.addWidget(self.tab_source)
        self.pivot.addItem(routeKey="source", text="数据源与账号", onClick=lambda: self.stacked.setCurrentWidget(self.tab_source))

        # 2. 蓝牙工具
        self.tab_ble = self._build_ble_tab()
        self.stacked.addWidget(self.tab_ble)
        self.pivot.addItem(routeKey="ble", text="蓝牙工具", onClick=lambda: self.stacked.setCurrentWidget(self.tab_ble))

        # 3. 诊断与维护
        self.tab_diag = self._build_diag_tab()
        self.stacked.addWidget(self.tab_diag)
        self.pivot.addItem(routeKey="diag", text="系统诊断", onClick=lambda: self.stacked.setCurrentWidget(self.tab_diag))

        # 4. 外观与托盘
        self.tab_ui = self._build_ui_tab()
        self.stacked.addWidget(self.tab_ui)
        self.pivot.addItem(routeKey="ui", text="外观与托盘", onClick=lambda: self.stacked.setCurrentWidget(self.tab_ui))

        # 5. 运行日志
        self.tab_logs = self._build_logs_tab()
        self.stacked.addWidget(self.tab_logs)
        self.pivot.addItem(routeKey="logs", text="运行日志", onClick=lambda: self.stacked.setCurrentWidget(self.tab_logs))

        self.add(self.pivot)
        self.add(self.stacked, 1)

        self.pivot.setCurrentItem("source")
        self.stacked.setCurrentWidget(self.tab_source)

    # ---- 1. 数据源与账号 --------------------------------------------------
    def _build_source_tab(self) -> QWidget:
        widget = QWidget(self)
        layout = QVBoxLayout(widget)
        layout.setContentsMargins(0, SPACE_2, 0, 0)
        layout.setSpacing(SPACE_2)

        layout.addWidget(SectionLabel("数据来源通道"))
        self.source_box = ComboBox(widget)
        for key, label in SOURCE_LABELS:
            self.source_box.addItem(label, userData=key)
        self._select_combo(self.source_box, ConfigStore.get(self.cfg, "ecoflow.source", "auto"))
        layout.addWidget(SettingRow("取数通道", self.source_box, "推荐「自动」：优先本地蓝牙直连，离线断网亦可正常工作"))

        self.sn_edit = make_input(LineEdit, widget, width=320, placeholder="例如 R651XXXXXXXXXXXX")
        self.sn_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.device_sn", "")))
        layout.addWidget(SettingRow("设备序列号 SN", self.sn_edit, "可在 EcoFlow App 设备设置或机身铭牌查看"))

        self.email_edit = make_input(LineEdit, widget, width=320, placeholder="注册邮箱或手机号")
        self.email_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_email", "")))
        layout.addWidget(SettingRow("App 账号", self.email_edit, "用于云端数据同步"))

        self.password_edit = PasswordLineEdit(widget)
        self.password_edit.setFixedWidth(320)
        self.password_edit.setText(str(ConfigStore.get(self.cfg, "ecoflow.app_password", "")))
        layout.addWidget(SettingRow("App 密码", self.password_edit, "存储于本机配置，保存时自动经 Windows DPAPI 加密"))

        self.area_edit = make_input(LineEdit, widget, width=120, text=str(ConfigStore.get(self.cfg, "ecoflow.app_area_code", "86")))
        layout.addWidget(SettingRow("手机号区号", self.area_edit, "若使用手机号登录需填写，中国大陆填 86"))

        self.host_box = ComboBox(widget)
        for host, label in HOST_LABELS:
            self.host_box.addItem(label, userData=host)
        self._select_combo(self.host_box, ConfigStore.get(self.cfg, "ecoflow.app_host", "api-cn.ecoflow.com"))
        layout.addWidget(SettingRow("云端接入服务器", self.host_box, "中国大陆账号请选择 api-cn"))

        layout.addWidget(SectionLabel("轮询频率与蓝牙"))
        self.poll_box = SpinBox(widget)
        self.poll_box.setRange(3, 300)
        self.poll_box.setValue(int(ConfigStore.get(self.cfg, "monitor.poll_seconds", 10)))
        layout.addWidget(SettingRow("采样间隔（秒）", self.poll_box, "推荐 5~15 秒；越短实时性越高"))

        self.ble_addr_edit = make_input(LineEdit, widget, width=320, placeholder="例如 XX:XX:XX:XX:XX:XX")
        self.ble_addr_edit.setText(str(ConfigStore.get(self.cfg, "ble.address", "")))
        layout.addWidget(SettingRow("固定蓝牙 MAC 地址", self.ble_addr_edit, "留空则通过设备 SN 或广播名自动扫描匹配"))

        actions = QWidget(widget)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, SPACE_2, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存数据源配置", actions, self._save_source))
        row.addWidget(make_button(PushButton, "测试设备探测（Probe）", actions, self._probe))
        row.addStretch(1)
        layout.addWidget(actions)
        layout.addStretch(1)
        return widget

    def _select_combo(self, combo: ComboBox, value: str) -> None:
        for idx in range(combo.count()):
            if combo.itemData(idx) == value:
                combo.setCurrentIndex(idx)
                return

    def _save_source(self) -> bool:
        data = deepcopy(self.cfg)
        ConfigStore.set(data, "ecoflow.source", self.source_box.currentData())
        ConfigStore.set(data, "ecoflow.device_sn", self.sn_edit.text().strip())
        ConfigStore.set(data, "ecoflow.app_email", self.email_edit.text().strip())
        ConfigStore.set(data, "ecoflow.app_password", self.password_edit.text())
        ConfigStore.set(data, "ecoflow.app_area_code", self.area_edit.text().strip())
        ConfigStore.set(data, "ecoflow.app_host", self.host_box.currentData())
        poll_sec = int(self.poll_box.value())
        ConfigStore.set(data, "monitor.poll_seconds", poll_sec)
        ble_addr = self.ble_addr_edit.text().strip()
        ConfigStore.set(data, "ble.address", ble_addr)
        if ble_addr:
            ConfigStore.set(data, "ble.enabled", True)
        return self.ctx.save(data)

    def _probe(self) -> None:
        if self._save_source():
            self.ctx.run_task(["probe"], announce="正在执行设备连接探测")

    # ---- 2. 蓝牙工具 ------------------------------------------------------
    def _build_ble_tab(self) -> QWidget:
        widget = QWidget(self)
        layout = QVBoxLayout(widget)
        layout.setContentsMargins(0, SPACE_2, 0, 0)
        layout.setSpacing(SPACE_2)

        hint = make_label(
            CaptionLabel,
            "说明：电脑与睿3蓝牙直连无需走云端。同一时间设备只允许一个蓝牙连接，手机官方 App 打开时电脑可能连接受限。",
            widget,
            wrap=True,
        )
        hint.setTextColor("#6b6b6b", "#9a9a9a")
        layout.addWidget(hint)

        self.ble_table = TableWidget(widget)
        self.ble_table.setColumnCount(4)
        self.ble_table.setHorizontalHeaderLabels(["设备名称", "BLE MAC 地址", "信号 RSSI", "状态"])
        self.ble_table.setMinimumHeight(240)
        layout.addWidget(self.ble_table)

        toolbar = QWidget(widget)
        row = QHBoxLayout(toolbar)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "扫描周边设备", toolbar, self._scan_ble))
        row.addWidget(make_button(PushButton, "单次读取遥测（12秒）", toolbar, lambda: self.ctx.run_task(["ble-read"], announce="正在执行单次蓝牙读取测试")))
        row.addWidget(make_button(PushButton, "绑定选中设备到配置", toolbar, self._bind_selected_ble))
        row.addStretch(1)
        layout.addWidget(toolbar)
        layout.addStretch(1)

        addr = str(ConfigStore.get(self.cfg, "ble.address", "") or "")
        if addr:
            self.ble_table.setRowCount(1)
            self.ble_table.setItem(0, 0, QTableWidgetItem("当前绑定设备"))
            self.ble_table.setItem(0, 1, QTableWidgetItem(addr))
            self.ble_table.setItem(0, 2, QTableWidgetItem("--"))
            self.ble_table.setItem(0, 3, QTableWidgetItem("已在 config.toml 中配置"))
        return widget

    def _scan_ble(self) -> None:
        self.ctx.run_task(["probe", "--ble"], announce="正在扫描蓝牙设备", on_done=self._load_ble_scan)

    def _load_ble_scan(self, code: int) -> None:
        if code != 0:
            self.ctx.toast.emit("error", "蓝牙扫描失败，请查看运行日志")
            return
        scan_file = self.ctx.store.base_dir / "state" / "ble_scan.json"
        try:
            devices = json.loads(scan_file.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            self.ctx.toast.emit("error", f"无法读取蓝牙扫描结果: {exc}")
            return

        def is_ecoflow(device: dict) -> bool:
            name = device["name"].upper()
            return "ECOFLOW" in name or name.startswith(("EF-", "RIVER", "DELTA"))

        devices.sort(key=lambda d: (is_ecoflow(d), d["rssi"] if d["rssi"] is not None else -float("inf")), reverse=True)
        bound_address = str(ConfigStore.get(self.cfg, "ble.address", "") or "").casefold()
        self.ble_table.setRowCount(len(devices))
        for row, device in enumerate(devices):
            address = device["address"]
            rssi = device["rssi"]
            state = "已绑定" if address.casefold() == bound_address else ("EcoFlow" if is_ecoflow(device) else "已发现")
            for col, value in enumerate((device["name"], address, f"{rssi} dBm" if rssi is not None else "--", state)):
                self.ble_table.setItem(row, col, QTableWidgetItem(value))

    def _bind_selected_ble(self) -> None:
        row = self.ble_table.currentRow()
        if row < 0:
            self.ctx.toast.emit("warning", "请先在列表中选中一行设备")
            return
        addr_item = self.ble_table.item(row, 1)
        if not addr_item or not addr_item.text():
            return
        addr = addr_item.text().strip()
        data = deepcopy(self.cfg)
        ConfigStore.set(data, "ble.address", addr)
        ConfigStore.set(data, "ble.enabled", True)
        if self.ctx.save(data):
            self.ble_addr_edit.setText(addr)
            self.ctx.toast.emit("success", f"已将蓝牙地址 {addr} 保存至配置")

    # ---- 3. 诊断与维护 ----------------------------------------------------
    def _build_diag_tab(self) -> QWidget:
        widget = QWidget(self)
        layout = QVBoxLayout(widget)
        layout.setContentsMargins(0, SPACE_2, 0, 0)
        layout.setSpacing(SPACE_2)

        layout.addWidget(SectionLabel("系统健康与一键体检"))
        layout.addWidget(
            SettingRow(
                "一键体检",
                make_button(PrimaryPushButton, "开始体检", widget, lambda: self.ctx.run_task(["doctor"], announce="正在执行系统体检与诊断")),
                "全面检查系统环境、依赖组件、数据源连通性与自启任务状态",
            )
        )
        layout.addWidget(
            SettingRow(
                "自动修复",
                make_button(PushButton, "体检并自动修复", widget, lambda: self.ctx.run_task(["doctor", "--fix"], announce="正在执行系统体检与自动修复")),
                "自动补齐缺省配置项、修复计划任务、校正环境配置",
            )
        )
        layout.addWidget(
            SettingRow(
                "敏感数据加密",
                make_button(PushButton, "加密配置文件密码", widget, lambda: self.ctx.run_task(["encrypt-config"], announce="正在使用 Windows DPAPI 加密敏感配置")),
                "使用 Windows DPAPI 加密 config.toml 中的密码和密钥",
            )
        )
        layout.addWidget(
            SettingRow(
                "数据目录",
                make_button(PushButton, "打开程序数据目录", widget, self._open_data_dir),
                f"当前目录: {resources.app_dir()}",
            )
        )
        layout.addStretch(1)
        return widget

    def _open_data_dir(self) -> None:
        d = resources.app_dir()
        d.mkdir(parents=True, exist_ok=True)
        try:
            os.startfile(str(d))
        except Exception as exc:
            self.ctx.toast.emit("error", f"无法打开目录: {exc}")

    # ---- 4. 外观与托盘 ----------------------------------------------------
    def _build_ui_tab(self) -> QWidget:
        widget = QWidget(self)
        layout = QVBoxLayout(widget)
        layout.setContentsMargins(0, SPACE_2, 0, 0)
        layout.setSpacing(SPACE_2)

        layout.addWidget(SectionLabel("外观个性化"))
        self.theme_box = ComboBox(widget)
        for label, val in [("跟随系统", "auto"), ("浅色明亮", "light"), ("深色暗黑", "dark")]:
            self.theme_box.addItem(label, userData=val)
        self._select_combo(self.theme_box, str(ConfigStore.get(self.cfg, "ui.theme", "auto")))
        self.theme_box.currentIndexChanged.connect(self._apply_theme)
        layout.addWidget(SettingRow("颜色主题", self.theme_box, "支持浅色、深色及跟随 Windows 系统设置"))

        self.effects_box = ComboBox(widget)
        for label, val in [("流畅优先（关闭云母磨砂，降低显卡开销）", "smooth"), ("视觉优先（Win11 云母材质磨砂特效）", "fancy")]:
            self.effects_box.addItem(label, userData=val)
        self._select_combo(self.effects_box, str(ConfigStore.get(self.cfg, "ui.effects", "smooth")))
        self.effects_box.currentIndexChanged.connect(self._apply_effects)
        layout.addWidget(SettingRow("窗口材质特效", self.effects_box, "在集成显卡或远程桌面下建议选择「流畅优先」"))

        layout.addWidget(SectionLabel("后台驻留与悬浮条"))
        self.close_to_tray_chk = CheckBox(widget)
        self.close_to_tray_chk.setText("关闭窗口后最小化到托盘")
        self.close_to_tray_chk.setChecked(bool(ConfigStore.get(self.cfg, "ui.close_to_tray", True)))
        self.close_to_tray_chk.toggled.connect(self._toggle_close_to_tray)
        layout.addWidget(SettingRow("系统托盘驻留", self.close_to_tray_chk, "点击右上角关闭按钮时不退出程序，最小化到系统托盘持续守护"))

        self.mini_bar_chk = CheckBox(widget)
        self.mini_bar_chk.setText("显示桌面迷你悬浮条")
        self.mini_bar_chk.setChecked(bool(ConfigStore.get(self.cfg, "ui.mini_bar", False)))
        self.mini_bar_chk.stateChanged.connect(self._toggle_mini_bar)
        layout.addWidget(SettingRow("迷你悬浮条", self.mini_bar_chk, "置顶显示当前供电状态、电量与负载功率，支持拖拽移动"))

        layout.addStretch(1)
        return widget

    def _apply_theme(self) -> None:
        val = self.theme_box.currentData()
        data = deepcopy(self.cfg)
        ConfigStore.set(data, "ui.theme", val)
        if self.ctx.save(data):
            apply_appearance(val)

    def _apply_effects(self) -> None:
        val = self.effects_box.currentData()
        data = deepcopy(self.cfg)
        ConfigStore.set(data, "ui.effects", val)
        if not self.ctx.save(data):
            return
        set_effects_level(val)
        main_win = self.window()
        if hasattr(main_win, "setMicaEffectEnabled"):
            try:
                main_win.setMicaEffectEnabled(val == "fancy")
            except Exception:
                pass

    def _toggle_close_to_tray(self, checked: bool) -> None:
        win = self.window()
        if hasattr(win, "set_close_to_tray"):
            win.set_close_to_tray(checked)

    def _toggle_mini_bar(self, state: int) -> None:
        win = self.window()
        if hasattr(win, "set_mini_bar_visible"):
            win.set_mini_bar_visible(bool(state), persist=True)

    # ---- 5. 运行日志 ------------------------------------------------------
    def _build_logs_tab(self) -> QWidget:
        widget = QWidget(self)
        layout = QVBoxLayout(widget)
        layout.setContentsMargins(0, SPACE_2, 0, 0)
        layout.setSpacing(SPACE_2)

        self.log_view = PlainTextEdit(widget)
        self.log_view.setReadOnly(True)
        self.log_view.setMinimumHeight(380)
        self.log_view.setFont(QFont(FONT_MONO, 9))
        self.log_view.setStyleSheet("PlainTextEdit{background:#101823;color:#d6e2f0;border:1px solid #2a3542;border-radius:6px;}")
        self.log_view.setMaximumBlockCount(self.MAX_LOG_LINES)
        self.log_view.setUndoRedoEnabled(False)
        self.log_view.setLineWrapMode(PlainTextEdit.LineWrapMode.NoWrap)
        layout.addWidget(self.log_view, 1)

        bar = QWidget(widget)
        row = QHBoxLayout(bar)
        row.setContentsMargins(0, 0, 0, 0)
        self.level_box = ComboBox(bar)
        for label, val in [("全部日志", ""), ("仅警告/错误 (WARN)", "WARN"), ("仅错误 (ERROR)", "ERROR")]:
            self.level_box.addItem(label, userData=val)
        self.level_box.currentIndexChanged.connect(self._on_log_level)
        row.addWidget(self.level_box)

        self.keyword_edit = make_input(LineEdit, bar, width=220, placeholder="按关键字筛选日志")
        self.keyword_edit.textChanged.connect(self._on_log_keyword)
        row.addWidget(self.keyword_edit)

        row.addStretch(1)
        row.addWidget(make_button(PushButton, "清空显示", bar, self._clear_log))
        row.addWidget(make_button(PushButton, "打开日志文件", bar, self._open_log_file))
        layout.addWidget(bar)

        self._log_lines: deque[str] = deque(maxlen=self.MAX_LOG_LINES)
        self.log_filter_level = ""
        self.log_filter_text = ""
        self.ctx.logLine.connect(self._append_log)
        return widget

    def _append_log(self, line: str) -> None:
        full = len(self._log_lines) == self.MAX_LOG_LINES
        evicted = full and self._matches_log(self._log_lines[0])
        self._log_lines.append(line)
        if evicted and (self.log_filter_level or self.log_filter_text):
            self._refresh_log()
        elif self._matches_log(line):
            self.log_view.appendPlainText(line)

    def _matches_log(self, line: str) -> bool:
        upper = line.upper()
        prefix, sep, rest = upper.partition("]")
        token = rest.lstrip().split(None, 1)[0] if sep else ""
        if self.log_filter_level == "ERROR":
            if prefix not in ("[ERROR", "[CRITICAL") and token not in ("ERROR", "CRITICAL"):
                return False
        elif self.log_filter_level == "WARN":
            if prefix not in ("[WARN", "[WARNING", "[ERROR", "[CRITICAL") and token not in (
                "WARN", "WARNING", "ERROR", "CRITICAL"
            ):
                return False
        return self.log_filter_text in line.casefold()

    def _refresh_log(self) -> None:
        self.log_view.setPlainText("\n".join(line for line in self._log_lines if self._matches_log(line)))
        self.log_view.verticalScrollBar().setValue(self.log_view.verticalScrollBar().maximum())

    def _clear_log(self) -> None:
        self._log_lines.clear()
        self.log_view.clear()

    def _on_log_level(self) -> None:
        self.log_filter_level = self.level_box.currentData() or ""
        self._refresh_log()

    def _on_log_keyword(self, text: str) -> None:
        self.log_filter_text = text.strip().casefold()
        self._refresh_log()

    def _open_log_file(self) -> None:
        log_file = resources.logs_dir() / "monitor.log"
        if not log_file.exists():
            log_file.parent.mkdir(parents=True, exist_ok=True)
            log_file.write_text("", encoding="utf-8")
        try:
            os.startfile(str(log_file))
        except Exception as exc:
            self.ctx.toast.emit("error", f"无法打开文件: {exc}")
