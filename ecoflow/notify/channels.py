from __future__ import annotations

import base64
import json
import logging
import smtplib
import ssl
import subprocess
import urllib.error
import urllib.parse
import urllib.request
from email.message import EmailMessage
from typing import Any, Callable

from ecoflow.models import Notice
from ecoflow.notify.windows_toast import show_toast as native_windows_toast

logger = logging.getLogger("ecoflow.notify")


def windows_toast(title: str, body: str) -> tuple[bool, str]:
    return native_windows_toast(title, body)


def http_post_json(url: str, payload: dict[str, Any], timeout: int = 15, headers: dict[str, str] | None = None) -> tuple[bool, str]:
    data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    hdr = {"Content-Type": "application/json; charset=utf-8", "User-Agent": "ecoflow-ups-monitor/2.0"}
    hdr.update(headers or {})
    req = urllib.request.Request(url, data=data, headers=hdr, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read(262144).decode("utf-8", "replace")
        if not 200 <= resp.status < 300:
            return False, f"REJECTED: HTTP {resp.status}"
        return True, body
    except urllib.error.HTTPError as exc:
        exc.close()
        return False, f"REJECTED: HTTP {exc.code}"
    except Exception as exc:
        return False, f"UNKNOWN: 网络请求结果未确认（{type(exc).__name__}）"


def http_post_form(url: str, fields: dict[str, str], timeout: int = 15) -> tuple[bool, str]:
    data = urllib.parse.urlencode(fields).encode("utf-8")
    req = urllib.request.Request(
        url, data=data, headers={"Content-Type": "application/x-www-form-urlencoded"}, method="POST"
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read(262144).decode("utf-8", "replace")
        if not 200 <= resp.status < 300:
            return False, f"REJECTED: HTTP {resp.status}"
        return True, body
    except urllib.error.HTTPError as exc:
        exc.close()
        return False, f"REJECTED: HTTP {exc.code}"
    except Exception as exc:
        return False, f"UNKNOWN: 网络请求结果未确认（{type(exc).__name__}）"


def notification_result(channel: str, body: str) -> tuple[bool, str]:
    """校验各推送渠道的 HTTP 响应体，确认是否真正被远端服务受理。"""
    accepted = (True, "ACCEPTED: 服务端已受理，最终送达未确认")
    generic = (True, "ACCEPTED: HTTP 已受理，业务结果未确认")
    if not body.strip():
        return generic if channel == "webhook" else (False, "UNKNOWN: 响应为空")

    def invalid_constant(value: Any):
        raise ValueError("非法 JSON 常量")

    try:
        response = json.loads(body, parse_constant=invalid_constant)
    except (ValueError, TypeError):
        return False, "UNKNOWN: 响应不是合法 JSON"
    if not isinstance(response, dict):
        return False, "UNKNOWN: 响应不是 JSON 对象"

    malformed = False
    for key in ("ok", "success"):
        if key in response:
            if response[key] is False:
                return False, f"REJECTED: {key}=false"
            malformed |= type(response[key]) is not bool

    if response.get("error") not in (None, "", False, 0, {}, []):
        return False, "REJECTED: 响应包含 error"

    for key in ("errcode", "errno", "error_code", "StatusCode"):
        if key in response:
            val = response[key]
            if type(val) is int:
                if val != 0:
                    return False, f"REJECTED: {key}={val}"
            else:
                malformed = True

    if malformed:
        return False, "UNKNOWN: 业务结果字段格式异常"

    if channel == "webhook":
        if "code" in response:
            val = response["code"]
            if type(val) is not int:
                return False, "UNKNOWN: code 格式异常"
            if val != 0 and not (200 <= val < 300):
                return False, f"REJECTED: code={val}"
        if str(response.get("status", "")).lower() in ("error", "failed", "failure", "rejected"):
            return False, "REJECTED: status 表示失败"
        return generic

    if channel == "telegram":
        if response.get("ok") is True:
            result = response.get("result")
            if isinstance(result, dict) and type(result.get("message_id")) is int:
                return accepted
        return False, "UNKNOWN: 缺少 Telegram 消息确认"

    if channel == "ntfy":
        if (
            response.get("event") == "message"
            and isinstance(response.get("id"), str)
            and response["id"]
            and isinstance(response.get("topic"), str)
            and response["topic"]
        ):
            return accepted
        return False, "UNKNOWN: 缺少 ntfy 消息确认"

    if channel in ("wecom", "dingtalk"):
        key, expected = "errcode", 0
    elif channel == "feishu":
        key, expected = ("code" if "code" in response else "StatusCode"), 0
    elif channel == "serverchan":
        key, expected = "code", 0
        detail = response.get("data")
        if isinstance(detail, dict) and "errno" in detail:
            if type(detail["errno"]) is not int:
                return False, "UNKNOWN: Server酱 errno 格式异常"
            if detail["errno"] != 0:
                return False, f"REJECTED: errno={detail['errno']}"
    elif channel in ("pushplus", "bark"):
        key, expected = "code", 200
    else:
        return False, "UNKNOWN: 未定义渠道响应校验"

    if type(response.get(key)) is not int:
        return False, f"UNKNOWN: 缺少有效 {key}"
    if response[key] != expected:
        return False, f"REJECTED: {key}={response[key]}"
    return accepted


class Pusher:
    """各通知渠道的发信器集合。"""

    def __init__(self, cfg: Any, log: Callable[[str, str], None] | None = None):
        self.cfg = cfg
        self._log = log
        self._delivery_stop: Any = None

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def send(self, notice: Notice) -> dict[str, str]:
        results: dict[str, str] = {}
        for channel in self.cfg.channels:
            if self._delivery_stop is not None and self._delivery_stop.is_set():
                ok, info = False, "UNKNOWN: 停止发送，尚未尝试该渠道"
            else:
                ok, info = self._send_one(channel, notice)
            results[channel] = self._report_result(channel, notice, ok, info)
        return results

    def _report_result(self, channel: str, notice: Notice, ok: bool, info: str) -> str:
        if ok:
            label = "已接收" if info.startswith("ACCEPTED:") else "成功"
        else:
            label = "结果未知" if info.startswith("UNKNOWN:") else "失败"
        detail = "" if info == "ok" else f"（{info}）"
        self.log(f"推送[{channel}] {label}：{notice.title}{detail}", "INFO" if ok else "WARN")
        return "ok" if ok else f"失败: {info}"

    def _send_one(self, channel: str, notice: Notice) -> tuple[bool, str]:
        def post_json(*args: Any, **kwargs: Any) -> tuple[bool, str]:
            ok, info = http_post_json(*args, **kwargs)
            return notification_result(channel, info) if ok else (ok, info)

        def post_form(*args: Any, **kwargs: Any) -> tuple[bool, str]:
            ok, info = http_post_form(*args, **kwargs)
            return notification_result(channel, info) if ok else (ok, info)

        title, body = notice.title, notice.body
        try:
            if channel == "console":
                self.log(f"【{title}】\n{body}")
                return True, "ok"

            if channel == "wecom":
                hook = self.cfg.get("push.wecom.webhook", "")
                if not hook:
                    return False, "未配置 push.wecom.webhook"
                return post_json(hook, {"msgtype": "text", "text": {"content": f"{title}\n{body}"}})

            if channel == "dingtalk":
                hook = self.cfg.get("push.dingtalk.webhook", "")
                if not hook:
                    return False, "未配置 push.dingtalk.webhook"
                keyword = str(self.cfg.get("push.dingtalk.keyword", "") or "")
                text = f"{keyword} {title}\n{body}".strip()
                return post_json(hook, {"msgtype": "text", "text": {"content": text}})

            if channel == "feishu":
                hook = self.cfg.get("push.feishu.webhook", "")
                if not hook:
                    return False, "未配置 push.feishu.webhook"
                return post_json(hook, {"msg_type": "text", "content": {"text": f"{title}\n{body}"}})

            if channel == "serverchan":
                key = self.cfg.get("push.serverchan.sendkey", "")
                if not key:
                    return False, "未配置 push.serverchan.sendkey"
                return post_form(f"https://sctapi.ftqq.com/{key}.send", {"title": title, "desp": body})

            if channel == "pushplus":
                token = self.cfg.get("push.pushplus.token", "")
                if not token:
                    return False, "未配置 push.pushplus.token"
                return post_json(
                    "https://www.pushplus.plus/send",
                    {"token": token, "title": title, "content": body, "template": "txt"},
                )

            if channel == "bark":
                server = str(self.cfg.get("push.bark.server", "https://api.day.app")).rstrip("/")
                key = self.cfg.get("push.bark.key", "")
                if not key:
                    return False, "未配置 push.bark.key"
                payload = {
                    "title": title,
                    "body": body,
                    "sound": self.cfg.get("push.bark.sound", "alarm"),
                    "level": self.cfg.get("push.bark.level", "timeSensitive"),
                    "group": "睿3监控",
                }
                return post_json(f"{server}/{key}", payload)

            if channel == "ntfy":
                server = str(self.cfg.get("push.ntfy.server", "https://ntfy.sh")).rstrip("/")
                topic = self.cfg.get("push.ntfy.topic", "")
                if not topic:
                    return False, "未配置 push.ntfy.topic"
                headers = {"Content-Type": "application/json; charset=utf-8"}
                token = self.cfg.get("push.ntfy.token", "")
                if token:
                    headers["Authorization"] = f"Bearer {token}"
                return post_json(
                    server,
                    {
                        "topic": topic,
                        "title": title,
                        "message": body,
                        "priority": int(self.cfg.get("push.ntfy.priority", 4)),
                        "tags": ["electric_plug"],
                    },
                    headers=headers,
                )

            if channel == "telegram":
                token = self.cfg.get("push.telegram.bot_token", "")
                chat_id = self.cfg.get("push.telegram.chat_id", "")
                if not token or not chat_id:
                    return False, "未配置 push.telegram"
                return post_json(
                    f"https://api.telegram.org/bot{token}/sendMessage",
                    {"chat_id": chat_id, "text": f"{title}\n{body}"},
                )

            if channel == "smtp":
                return self._send_smtp(title, body)

            if channel == "webhook":
                url = self.cfg.get("push.webhook.url", "")
                if not url:
                    return False, "未配置 push.webhook.url"
                return post_json(
                    url,
                    {"source": "ecoflow-river3-monitor", "kind": notice.kind, "title": title, "text": body},
                )

            if channel == "apprise":
                urls = self.cfg.get("push.apprise.urls", [])
                if isinstance(urls, str):
                    urls = [u.strip() for u in urls.splitlines() if u.strip()]
                from ecoflow.notify.apprise_adapter import AppriseNotifier

                notifier = AppriseNotifier(urls)
                return notifier.notify(title, body, notify_type=notice.level)

            if channel == "windows_toast":
                return windows_toast(title, body)

            return False, f"未知渠道 {channel}"
        except Exception as exc:
            return False, str(exc)

    def _send_smtp(self, title: str, body: str) -> tuple[bool, str]:
        security = self.cfg.get("push.smtp.security", "ssl")
        if security not in ("ssl", "starttls", "none"):
            return False, f"REJECTED: 不支持的 SMTP security 模式 {security!r}"
        host = str(self.cfg.get("push.smtp.host", "") or "").strip()
        port = int(self.cfg.get("push.smtp.port", 465) or 465)
        username = str(self.cfg.get("push.smtp.username", "") or "").strip()
        password = str(self.cfg.get("push.smtp.password", "") or "")
        sender = str(self.cfg.get("push.smtp.from", "") or "").strip() or username
        raw_to = str(self.cfg.get("push.smtp.to", "") or "")
        recipients = [
            addr.strip()
            for addr in raw_to.replace("；", ";").replace("，", ",").replace(";", ",").split(",")
            if addr.strip()
        ]
        if not host:
            return False, "未配置 push.smtp.host"
        if not recipients:
            return False, "未配置 push.smtp.to（收件人）"

        prefix = str(self.cfg.get("push.smtp.subject_prefix", "[睿3 监控] ") or "")
        msg = EmailMessage()
        msg["Subject"] = f"{prefix}{title}"
        msg["From"] = sender or username
        msg["To"] = ", ".join(recipients)
        msg.set_content(body)

        try:
            if security == "ssl":
                server = smtplib.SMTP_SSL(host, port, timeout=25, context=ssl.create_default_context())
            else:
                server = smtplib.SMTP(host, port, timeout=25)
            with server:
                if security == "starttls":
                    server.starttls(context=ssl.create_default_context())
                if username:
                    server.login(username, password)
                refused = server.send_message(msg)
                if refused:
                    return False, "REJECTED: SMTP 未接受全部收件人"
        except smtplib.SMTPAuthenticationError as exc:
            return False, f"认证失败（{exc.smtp_code}）：请检查邮箱授权码"
        except Exception as exc:
            return False, f"{type(exc).__name__}: {exc}"
        return True, "ACCEPTED: SMTP 已受理，最终送达未确认"
