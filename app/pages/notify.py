"""通知页：左侧渠道列表 + 右侧属性表单（避免一页堆满输入框）。"""

from __future__ import annotations

from PySide6.QtWidgets import QHBoxLayout, QVBoxLayout, QWidget
from qfluentwidgets import (
    BodyLabel,
    ComboBox,
    LineEdit,
    ListWidget,
    PasswordLineEdit,
    PrimaryPushButton,
    PushButton,
    SimpleCardWidget,
    SpinBox,
)

from app.core.config_store import ConfigStore
from app.pages.base import BasePage
from app.widgets.common import PageHeader, SettingRow, make_button, make_input, make_label

# 渠道定义：key -> (显示名, [(配置字段, 标签, 是否密码)], 是否手机可达)
CHANNELS: dict[str, tuple[str, list[tuple[str, str, bool]], bool]] = {
    "wecom": ("企业微信群机器人", [("webhook", "Webhook 地址", False)], True),
    "dingtalk": ("钉钉群机器人", [("webhook", "Webhook 地址", False), ("keyword", "自定义关键词", False)], True),
    "feishu": ("飞书群机器人", [("webhook", "Webhook 地址", False)], True),
    "serverchan": ("Server酱（微信）", [("sendkey", "SendKey", True)], True),
    "pushplus": ("PushPlus（微信）", [("token", "Token", True)], True),
    "bark": ("Bark（iOS）", [("key", "设备 Key", True)], True),
    "ntfy": ("ntfy（安卓/网页）", [("topic", "Topic", False), ("server", "服务器", False)], True),
    "telegram": ("Telegram", [("bot_token", "Bot Token", True), ("chat_id", "Chat ID", False)], True),
    "webhook": ("自定义 Webhook", [("url", "URL", False)], True),
    "smtp": (
        "邮件（SMTP）",
        [
            ("host", "服务器", False),
            ("port", "端口", False),
            ("security", "加密方式 ssl/starttls/none", False),
            ("username", "发件邮箱", False),
            ("password", "授权码", True),
            ("to", "收件人（逗号分隔）", False),
        ],
        True,
    ),
}


class NotifyPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("notifyPage", parent)
        self.ctx = ctx
        self.cfg = ctx.cfg
        self.editors: dict[str, dict[str, QWidget]] = {}

        self.add(PageHeader("通知", "停电、低电量、恢复与每日小结推送到哪里"))

        body = QWidget(self)
        layout = QHBoxLayout(body)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(16)

        # 左：渠道列表
        self.list = ListWidget(body)
        self.list.setFixedWidth(240)
        self.list.setMinimumHeight(320)
        for key, (title, _fields, phone) in CHANNELS.items():
            enabled = self._enabled(key)
            mark = "●" if enabled else "○"
            self.list.addItem(f"{mark} {title}")
        self.list.currentRowChanged.connect(self._on_select)
        layout.addWidget(self.list, 0)

        # 右：属性表单
        self.panel = SimpleCardWidget(body)
        self.panel_layout = QVBoxLayout(self.panel)
        self.panel_layout.setContentsMargins(20, 18, 20, 18)
        self.panel_layout.setSpacing(6)
        layout.addWidget(self.panel, 1)
        self.add(body)

        # 底部开关与操作
        self.extra_row = QWidget(self)
        extra = QHBoxLayout(self.extra_row)
        extra.setContentsMargins(0, 0, 0, 0)
        self.toast_box = ComboBox(self.extra_row)
        self.toast_box.addItem("关闭", userData=False)
        self.toast_box.addItem("开启", userData=True)
        self.toast_box.setCurrentIndex(1 if ConfigStore.get(self.cfg, "push.windows_toast.enabled", False) else 0)
        extra.addWidget(make_label(BodyLabel, "电脑桌面通知：", self.extra_row))
        extra.addWidget(self.toast_box)
        extra.addSpacing(24)
        extra.addWidget(make_label(BodyLabel, "控制台日志：", self.extra_row))
        self.console_box = ComboBox(self.extra_row)
        self.console_box.addItem("启用", userData=True)
        self.console_box.addItem("关闭", userData=False)
        console_on = "console" in (ConfigStore.get(self.cfg, "push.channels", []) or [])
        self.console_box.setCurrentIndex(0 if console_on else 1)
        extra.addWidget(self.console_box)
        extra.addStretch(1)
        self.add(self.extra_row)

        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "保存配置", actions, self.save))
        row.addWidget(make_button(PushButton, "发送测试推送", actions, self.test_push))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

        if self.list.count():
            self.list.setCurrentRow(0)

    # ------------------------------------------------------------------
    def _enabled(self, key: str) -> bool:
        return key in (ConfigStore.get(self.cfg, "push.channels", []) or [])

    def _on_select(self, index: int) -> None:
        while self.panel_layout.count():
            item = self.panel_layout.takeAt(0)
            widget = item.widget()
            if widget is not None:
                widget.deleteLater()
        if index < 0:
            return
        key = list(CHANNELS)[index]
        title, fields, _phone = CHANNELS[key]
        header = make_label(BodyLabel, f"{title}", self.panel)
        font = header.font()
        font.setBold(True)
        font.setPointSize(14)
        header.setFont(font)
        self.panel_layout.addWidget(header)

        editors: dict[str, QWidget] = {}
        for field, label, secret in fields:
            if secret:
                widget = PasswordLineEdit(self.panel)
            elif field == "port":
                widget = SpinBox(self.panel)
                widget.setRange(1, 65535)
            else:
                widget = LineEdit(self.panel)
            widget.setFixedWidth(320)
            value = ConfigStore.get(self.cfg, f"push.{key}.{field}", "")
            if field == "port" and not value:
                value = 465
            if isinstance(widget, SpinBox):
                widget.setValue(int(value or 465))
            else:
                widget.setText(str(value or ""))
            editors[field] = widget
            self.panel_layout.addWidget(SettingRow(label, widget))
        self.editors[key] = editors

        enabled = self._enabled(key)
        toggle = ComboBox(self.panel)
        toggle.addItem("已启用", userData=True)
        toggle.addItem("未启用", userData=False)
        toggle.setCurrentIndex(0 if enabled else 1)
        toggle.setProperty("channel", key)
        toggle.currentIndexChanged.connect(lambda _i, box=toggle: self._toggle_from(box))
        self.panel_layout.addWidget(SettingRow("启用该渠道", toggle, "启用后保存配置，再点「发送测试推送」验证"))
        self.panel_layout.addStretch(1)

    def _toggle_from(self, box: ComboBox) -> None:
        key = box.property("channel")
        channels = list(ConfigStore.get(self.cfg, "push.channels", []) or [])
        want = bool(box.currentData())
        if want and key not in channels:
            channels.append(key)
        if not want and key in channels:
            channels.remove(key)
        ConfigStore.set(self.cfg, "push.channels", channels)
        row = [k for k in CHANNELS].index(key)
        title = CHANNELS[key][0]
        self.list.item(row).setText(f"{'●' if want else '○'} {title}")

    # ------------------------------------------------------------------
    def save(self) -> None:
        for key, editors in self.editors.items():
            for field, widget in editors.items():
                value = int(widget.value()) if isinstance(widget, SpinBox) else widget.text()
                ConfigStore.set(self.cfg, f"push.{key}.{field}", value)
        ConfigStore.set(self.cfg, "push.windows_toast.enabled", bool(self.toast_box.currentData()))
        channels = list(ConfigStore.get(self.cfg, "push.channels", []) or [])
        console_on = bool(self.console_box.currentData())
        if console_on and "console" not in channels:
            channels.append("console")
        if not console_on and "console" in channels:
            channels.remove("console")
        ConfigStore.set(self.cfg, "push.channels", channels)
        self.ctx.cfg = self.cfg
        self.ctx.save()

    def test_push(self) -> None:
        self.save()
        self.ctx.run_task(["test-notify"], announce="发送测试推送")
