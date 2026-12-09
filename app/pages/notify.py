"""通知设置页：Windows 本机通知、多渠道远程推送、Apprise 聚合适配、即时测试与通知历史记录。"""

from __future__ import annotations

import re
import time
from copy import deepcopy
from typing import Any

from PySide6.QtCore import QSignalBlocker, Qt
from PySide6.QtWidgets import QHBoxLayout, QVBoxLayout, QWidget
from qfluentwidgets import (
    BodyLabel,
    CaptionLabel,
    CheckBox,
    FluentIcon,
    IconWidget,
    LineEdit,
    ListWidget,
    PasswordLineEdit,
    PlainTextEdit,
    PrimaryPushButton,
    PushButton,
    SimpleCardWidget,
    StrongBodyLabel,
    SwitchButton,
)

from app.core.config_store import ConfigStore
from app.design import SPACE_2, SPACE_3
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SectionLabel, SettingRow, make_button, make_input

CHANNELS: dict[str, tuple[str, list[tuple[str, str, bool]]]] = {
    "apprise": (
        "Apprise 统一聚合推送",
        [("urls", "Apprise 目标 URL (支持 ntfy://, bark://, tgram://, json:// 等，每行一个)", False)],
    ),
    "wecom": ("企业微信群机器人", [("webhook", "Webhook 完整地址", False)]),
    "dingtalk": ("钉钉群机器人", [("webhook", "Webhook 完整地址", False), ("keyword", "安全设置关键词 (可选)", False)]),
    "feishu": ("飞书群机器人", [("webhook", "Webhook 完整地址", False)]),
    "serverchan": ("Server酱（微信）", [("sendkey", "SendKey", True)]),
    "pushplus": ("PushPlus（微信）", [("token", "Token 密钥", True)]),
    "bark": ("Bark（iOS 客户端）", [("key", "设备 Key", True), ("server", "服务器地址 (默认 https://api.day.app)", False)]),
    "ntfy": ("ntfy（安卓/网页）", [("topic", "Topic 名称", False), ("server", "服务器地址 (默认 https://ntfy.sh)", False), ("token", "访问 Token (若需)", True)]),
    "telegram": ("Telegram 机器人", [("bot_token", "Bot Token", True), ("chat_id", "Chat ID", False)]),
    "webhook": ("自定义 Webhook", [("url", "目标 URL", False)]),
    "smtp": (
        "邮件（SMTP）",
        [
            ("host", "SMTP 服务器地址", False),
            ("port", "端口 (默认 465)", False),
            ("username", "发件邮箱账号", False),
            ("password", "邮箱授权码/密码", True),
            ("to", "接收通知的邮箱 (逗号分隔)", False),
        ],
    ),
}


class NotifyPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("notifyPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg
        channels = ConfigStore.get(self.cfg, "push.channels", [])
        self._drafts: dict[str, dict[str, Any]] = {
            key: {**deepcopy(ConfigStore.get(self.cfg, f"push.{key}", {})), "_enabled": key in channels}
            for key in CHANNELS
        }
        self._active_channel: str | None = None
        self.editors: dict[str, QWidget] = {}

        self.add(PageHeader("通知与告警系统", "配置市电断开、供电恢复、低电量与监控异常时的通知渠道与告警记录"))

        # --- 1. Windows 本机通知 (Windows-Toasts / WinRT) ---
        toast_card = SimpleCardWidget(self)
        toast_layout = QVBoxLayout(toast_card)
        toast_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        toast_layout.setSpacing(SPACE_2)

        toast_head = QHBoxLayout()
        toast_icon = IconWidget(FluentIcon.MESSAGE, toast_card)
        toast_icon.setFixedSize(22, 22)
        toast_head.addWidget(toast_icon)
        toast_title = StrongBodyLabel("Windows 本机系统通知 (Windows Toast)", toast_card)
        toast_head.addWidget(toast_title)
        toast_head.addStretch(1)

        self.toast_switch = SwitchButton(toast_card)
        toast_enabled = "windows_toast" in channels or bool(
            ConfigStore.get(self.cfg, "push.windows_toast.enabled", False)
        )
        self.toast_switch.setChecked(toast_enabled)
        self.toast_switch.checkedChanged.connect(self._on_toast_switch_changed)
        toast_head.addWidget(self.toast_switch)
        toast_layout.addLayout(toast_head)

        toast_desc = CaptionLabel("使用 Windows 原生 WinRT 接口直接弹出系统横幅气泡，零 PowerShell 依赖，秒级响应。", toast_card)
        toast_desc.setTextColor("#6b6b6b", "#9a9a9a")
        toast_layout.addWidget(toast_desc)

        toast_actions = QHBoxLayout()
        self.test_toast_btn = make_button(PushButton, "测试本机 Toast 通知", toast_card, self._test_windows_toast)
        toast_actions.addWidget(self.test_toast_btn)
        toast_actions.addStretch(1)
        toast_layout.addLayout(toast_actions)
        self.add(toast_card)

        # --- 2. 远程通知渠道配置 (PowerToys 风格两栏布局) ---
        self.add(SectionLabel("远程推送渠道 (Remote Notification)"))
        remote_card = SimpleCardWidget(self)
        r_layout = QVBoxLayout(remote_card)
        r_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        r_layout.setSpacing(SPACE_2)

        splitter = QWidget(remote_card)
        split_layout = QHBoxLayout(splitter)
        split_layout.setContentsMargins(0, 0, 0, 0)
        split_layout.setSpacing(SPACE_3)

        # 左侧列表
        self.channel_list = ListWidget(splitter)
        self.channel_list.setFixedWidth(220)
        for label, _ in CHANNELS.values():
            self.channel_list.addItem(label)
        self.channel_list.currentRowChanged.connect(self._on_channel_selected)
        split_layout.addWidget(self.channel_list)

        # 右侧编辑器面板
        self.detail_panel = QWidget(splitter)
        self.detail_layout = QVBoxLayout(self.detail_panel)
        self.detail_layout.setContentsMargins(SPACE_2, 0, 0, 0)
        self.detail_layout.setSpacing(SPACE_2)
        split_layout.addWidget(self.detail_panel, 1)

        r_layout.addWidget(splitter)
        self.add(remote_card)

        # --- 3. 全局保存与综合测试控制栏 ---
        bar = QWidget(self)
        bar_layout = QHBoxLayout(bar)
        bar_layout.setContentsMargins(0, SPACE_2, 0, SPACE_2)
        bar_layout.setSpacing(SPACE_2)
        bar_layout.addWidget(make_button(PrimaryPushButton, "保存所有通知配置", bar, self._save_all))
        bar_layout.addWidget(make_button(PushButton, "向所有已启用渠道发送测试告警", bar, self._test_all))
        bar_layout.addStretch(1)
        self.add(bar)

        # --- 4. 通知历史记录面板 (Uptime Kuma 风格) ---
        self.add(SectionLabel("最近通知发送记录"))
        hist_card = SimpleCardWidget(self)
        h_layout = QVBoxLayout(hist_card)
        h_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        h_layout.setSpacing(SPACE_2)

        h_head = QHBoxLayout()
        h_head.addWidget(StrongBodyLabel("通知分发审计 (最新 50 条)", hist_card))
        h_head.addStretch(1)
        h_head.addWidget(make_button(PushButton, "刷新记录", hist_card, self.refresh_history))
        h_layout.addLayout(h_head)

        self.history_list = ListWidget(hist_card)
        self.history_list.setMinimumHeight(130)
        self.history_list.setMaximumHeight(180)
        h_layout.addWidget(self.history_list)
        self.add(hist_card)

        # 默认选中第一项
        self.channel_list.setCurrentRow(0)
        self.ctx.notificationHistoryUpdated.connect(self.refresh_history)
        self.refresh_history()

    def _on_toast_switch_changed(self, checked: bool) -> None:
        data = deepcopy(self.cfg)
        ConfigStore.set(data, "push.windows_toast.enabled", checked)
        if not checked:
            channels = ConfigStore.get(data, "push.channels", [])
            ConfigStore.set(data, "push.channels", [
                channel for channel in channels if channel.strip().lower() != "windows_toast"
            ])
        if not self.ctx.save(data):
            with QSignalBlocker(self.toast_switch):
                self.toast_switch.setChecked(not checked)

    def _test_windows_toast(self) -> None:
        from ecoflow.notify.windows_toast import show_toast

        ok, info = show_toast("🔔 睿3 供电监控测试", "Windows 本机通知链路正常，WinRT 原生触发成功！")
        if ok:
            self.ctx.toast.emit("success", "Windows Toast 已发送")
            self._record_local_history("test", "🔔 睿3 供电监控测试", "Windows Toast", True)
        else:
            self.ctx.toast.emit("error", f"Toast 发送失败: {info}")
            self._record_local_history("test", "🔔 睿3 供电监控测试", f"Toast 失败: {info}", False)

    def _record_local_history(self, ev_type: str, title: str, channel: str, success: bool) -> None:
        self.ctx.record_notification({
            "time": time.strftime("%Y-%m-%d %H:%M:%S"),
            "event_type": ev_type,
            "title": title,
            "results": {channel: "ok" if success else "failed"},
            "success": success,
        })

    def _flush_draft(self) -> None:
        if self._active_channel is None:
            return
        draft = self._drafts[self._active_channel]
        for key, widget in self.editors.items():
            if isinstance(widget, CheckBox):
                draft[key] = widget.isChecked()
            elif isinstance(widget, PlainTextEdit):
                draft[key] = [url.strip() for url in re.split(r"[,;\n]", widget.toPlainText()) if url.strip()]
            else:
                value = widget.text().strip()
                if self._active_channel == "smtp" and key == "port" and value.isdecimal():
                    draft[key] = int(value)
                elif value != str(draft.get(key) or ""):
                    draft[key] = value

    def _on_channel_selected(self, row: int) -> None:
        self._flush_draft()
        self.editors.clear()
        self._active_channel = None
        while self.detail_layout.count():
            item = self.detail_layout.takeAt(0)
            if widget := item.widget():
                widget.hide()
                widget.deleteLater()

        if not 0 <= row < len(CHANNELS):
            return
        channel_key = list(CHANNELS)[row]
        self._active_channel = channel_key
        label, fields = CHANNELS[channel_key]
        draft = self._drafts[channel_key]

        self.detail_layout.addWidget(StrongBodyLabel(f"配置：{label}", self.detail_panel))

        enabled_box = CheckBox("启用该通知渠道", self.detail_panel)
        enabled_box.setChecked(draft["_enabled"])
        self.detail_layout.addWidget(enabled_box)
        self.editors["_enabled"] = enabled_box

        for key, field_label, is_secret in fields:
            value = draft.get(key)
            if channel_key == "apprise" and key == "urls":
                inp = PlainTextEdit(self.detail_panel)
                inp.setFixedHeight(80)
                inp.setPlaceholderText("每行一个 URL，也可用逗号或分号分隔")
                inp.setPlainText("\n".join(value) if isinstance(value, list) else str(value or ""))
            else:
                cls = PasswordLineEdit if is_secret else LineEdit
                inp = make_input(cls, self.detail_panel, val=str(value or ""), placeholder=field_label)
            self.detail_layout.addWidget(SettingRow(field_label, inp))
            self.editors[key] = inp

        test_btn = make_button(
            PushButton, f"测试当前渠道 ({channel_key})", self.detail_panel,
            lambda: self._test_single(channel_key),
        )
        self.detail_layout.addWidget(test_btn, alignment=Qt.AlignmentFlag.AlignLeft)
        self.detail_layout.addStretch(1)

    def _save_all(self) -> bool:
        self._flush_draft()
        data = deepcopy(self.cfg)
        channels = list(ConfigStore.get(data, "push.channels", []))
        for channel, draft in self._drafts.items():
            if draft["_enabled"] and channel not in channels:
                channels.append(channel)
            elif not draft["_enabled"] and channel in channels:
                channels.remove(channel)
            ConfigStore.set(data, f"push.{channel}", {key: value for key, value in draft.items() if key != "_enabled"})

        ConfigStore.set(data, "push.channels", channels)
        return self.ctx.save(data)

    def _test_single(self, channel_key: str) -> None:
        if self._save_all():
            self.ctx.run_task(
                ["test-notify", "--channel", channel_key], announce=f"正在测试渠道 {channel_key}",
                on_done=lambda code: self._test_finished(f"测试渠道推送 {channel_key}", channel_key, code),
            )

    def _test_all(self) -> None:
        if self._save_all():
            self.ctx.run_task(
                ["test-notify"], announce="正在向所有已启用的渠道发送测试告警",
                on_done=lambda code: self._test_finished("多渠道综合测试告警", "ALL", code),
            )

    def _test_finished(self, title: str, channel: str, code: int) -> None:
        self._record_local_history("test", title, channel, code == 0)
        if code == 0:
            self.ctx.toast.emit("success", f"{title}成功")
        else:
            self.ctx.toast.emit("error", f"{title}失败（退出码 {code}）")

    def refresh_history(self) -> None:
        self.history_list.clear()
        for record in self.ctx.get_notification_history():
            channels = ", ".join(record["results"])
            status = "✅ 成功" if record["success"] else "❌ 失败"
            self.history_list.addItem(f"[{record['time']}] {status} · [{channels}] {record['title']}")
        if self.history_list.count() == 0:
            self.history_list.addItem("（暂无近期通知分发记录，系统触发告警或执行测试时将自动沉淀）")
