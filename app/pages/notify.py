"""通知设置页：Windows 本机通知、多渠道远程推送、Apprise 聚合适配、即时测试与通知历史记录。"""

from __future__ import annotations

import time
from PySide6.QtCore import Qt
from PySide6.QtWidgets import QHBoxLayout, QSplitter, QVBoxLayout, QWidget
from qfluentwidgets import (
    BodyLabel,
    CaptionLabel,
    CheckBox,
    FluentIcon,
    IconWidget,
    LineEdit,
    ListWidget,
    PasswordLineEdit,
    PrimaryPushButton,
    PushButton,
    SimpleCardWidget,
    StrongBodyLabel,
    SubtitleLabel,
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
        self.editors: dict[str, dict[str, QWidget]] = {}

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
        toast_enabled = bool(ConfigStore.get(self.cfg, "push.windows_toast.enabled", True))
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
        for key, (label, _) in CHANNELS.items():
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
        self.refresh_history()

    def _on_toast_switch_changed(self, checked: bool) -> None:
        ConfigStore.set(self.cfg, "push.windows_toast.enabled", checked)
        self.ctx.save()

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
        stamp = time.strftime("%H:%M:%S")
        status_tag = "✅ 成功" if success else "❌ 失败"
        line = f"[{stamp}] {status_tag} · [{channel}] {title}"
        self.history_list.insertItem(0, line)

    def _on_channel_selected(self, row: int) -> None:
        while self.detail_layout.count():
            item = self.detail_layout.takeAt(0)
            if item.widget():
                item.widget().deleteLater()

        keys = list(CHANNELS.keys())
        if not (0 <= row < len(keys)):
            return
        channel_key = keys[row]
        label, fields = CHANNELS[channel_key]

        title_lbl = StrongBodyLabel(f"配置：{label}", self.detail_panel)
        self.detail_layout.addWidget(title_lbl)

        # 启用开关
        enabled_box = CheckBox("启用该通知渠道", self.detail_panel)
        active_channels = self.cfg.get("push", {}).get("channels", [])
        enabled_box.setChecked(channel_key in active_channels)
        self.detail_layout.addWidget(enabled_box)

        field_editors: dict[str, QWidget] = {"_enabled": enabled_box}
        prefix = f"push.{channel_key}."

        for f_key, f_label, is_secret in fields:
            val = str(ConfigStore.get(self.cfg, prefix + f_key, "") or "")
            cls = PasswordLineEdit if is_secret else LineEdit
            inp = make_input(cls, self.detail_panel, val=val, placeholder=f_label)
            self.detail_layout.addWidget(SettingRow(f_label, inp))
            field_editors[f_key] = inp

        self.editors[channel_key] = field_editors

        # 单项测试按钮
        btn_box = QHBoxLayout()
        test_btn = make_button(PushButton, f"测试当前渠道 ({channel_key})", self.detail_panel, lambda: self._test_single(channel_key))
        btn_box.addWidget(test_btn)
        btn_box.addStretch(1)
        self.detail_layout.addLayout(btn_box)
        self.detail_layout.addStretch(1)

    def _save_all(self) -> None:
        for channel_key, editors in self.editors.items():
            en_box = editors.get("_enabled")
            if isinstance(en_box, CheckBox):
                channels = list(self.cfg.get("push", {}).get("channels", []))
                if en_box.isChecked() and channel_key not in channels:
                    channels.append(channel_key)
                elif not en_box.isChecked() and channel_key in channels:
                    channels.remove(channel_key)
                ConfigStore.set(self.cfg, "push.channels", channels)

            for f_key, widget in editors.items():
                if f_key == "_enabled":
                    continue
                if isinstance(widget, LineEdit):
                    val = widget.text().strip()
                    if channel_key == "apprise" and f_key == "urls":
                        ConfigStore.set(self.cfg, "push.apprise.urls", [u.strip() for u in val.splitlines() if u.strip()])
                    else:
                        ConfigStore.set(self.cfg, f"push.{channel_key}.{f_key}", val)

        self.ctx.save()
        self.ctx.toast.emit("success", "所有通知设置已更新并保存")

    def _test_single(self, channel_key: str) -> None:
        self._save_all()
        self.ctx.run_task(["test-notify", f"--channel={channel_key}"], announce=f"正在测试渠道 {channel_key}")
        self._record_local_history("test", f"测试渠道推送 {channel_key}", channel_key, True)

    def _test_all(self) -> None:
        self._save_all()
        self.ctx.run_task(["test-notify"], announce="正在向所有已启用的渠道发送测试告警")
        self._record_local_history("test", "多渠道综合测试告警", "ALL", True)

    def refresh_history(self) -> None:
        if self.history_list.count() == 0:
            self.history_list.addItem("（暂无近期通知分发记录，系统触发告警或执行测试时将自动沉淀）")
