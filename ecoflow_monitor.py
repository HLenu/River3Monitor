#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
EcoFlow 睿 3（RIVER 3）停电 / 低电量 推送监控
================================================

把睿 3 当成台式机的 UPS 时，本程序负责：
  1. 通过 EcoFlow 开放平台（IoT OpenAPI）读取设备的实时数据；
  2. 判断「市电中断（停电，已切电池供电）」和「电量过低」；
  3. 通过微信 / 钉钉 / 飞书 / ntfy / Bark / Server酱 等渠道推送到手机。

只依赖 Python 标准库（Python 3.11+，用 tomllib 读配置）。无需 pip 安装任何东西。

常用命令：
    python ecoflow_monitor.py selftest      # 离线自检（不联网，验证判断逻辑）
    python ecoflow_monitor.py probe         # 测通：列设备、看数据字段、试推送
    python ecoflow_monitor.py dump          # 抓一次全部原始数据（排查字段名用）
    python ecoflow_monitor.py test-notify   # 只测试推送渠道
    python ecoflow_monitor.py run           # 正式监控（常驻运行）

配置文件：同目录下的 config.toml（从 config.example.toml 复制修改）。
"""

from __future__ import annotations

import argparse
import base64
import dataclasses
import hashlib
import heapq
import hmac
import json
import math
import os
import random
import re
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timedelta
from enum import Enum
from pathlib import Path

APP_NAME = "睿3 监控"
VERSION = "1.0.1"
_OUTPUT_LOCK = threading.RLock()

# 后台运行时不弹黑框（Windows）
CREATE_NO_WINDOW = 0x08000000 if sys.platform == "win32" else 0

try:  # Python 3.11+
    import tomllib
except ModuleNotFoundError:  # pragma: no cover
    try:
        import tomli as tomllib  # type: ignore
    except ModuleNotFoundError:
        tomllib = None  # type: ignore


# --------------------------------------------------------------------------------------
# 基础工具
# --------------------------------------------------------------------------------------


def setup_console() -> None:
    """Windows 控制台默认 GBK，中文日志会乱码/报错，这里强制 UTF-8。"""
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[attr-defined]
        except Exception:
            pass


def now_str(ts: float | None = None) -> str:
    return datetime.fromtimestamp(ts if ts is not None else time.time()).strftime("%Y-%m-%d %H:%M:%S")


def hhmm(ts: float | None = None) -> str:
    return datetime.fromtimestamp(ts if ts is not None else time.time()).strftime("%H:%M:%S")


def fmt_minutes(minutes: float | None) -> str:
    if minutes is None:
        return "未知"
    minutes = max(0, int(round(minutes)))
    if minutes >= 60:
        return f"{minutes // 60} 小时 {minutes % 60} 分钟"
    return f"{minutes} 分钟"


# 充放电状态 → 中文（遥测行里带「放电/充电/空闲」字样，界面据此判断市电是否在）
CHG_STATE_TEXT = {0: "空闲", 1: "放电中", 2: "充电中"}


def telemetry_line(
    metrics: "Metrics",
    *,
    remain_minutes: float | None = None,
    temp: float | None = None,
) -> str:
    """统一的遥测摘要行（所有取数通道格式一致）。

    界面「状态」页的四个格子是从日志行解析出来的（app/core/status.py）：
    电量 / 输出功率 / 市电输入 / 预计可用。以前只有蓝牙通道打这一行，
    云端（app）通道只打「采样：…」，于是「市电输入」「预计可用」永远是 "--"。
    """
    parts: list[str] = []
    if metrics.soc is not None:
        parts.append(f"电量 {float(metrics.soc):.1f}%")
    if metrics.out_w is not None:
        parts.append(f"输出 {float(metrics.out_w):.0f} W")
    if metrics.ac_in_w is not None:
        parts.append(f"输入 {float(metrics.ac_in_w):.0f} W")
    state = CHG_STATE_TEXT.get(metrics.chg_state if metrics.chg_state is not None else -1, "状态未知")
    parts.append(state)
    if remain_minutes:
        parts.append(f"剩余 {fmt_minutes(remain_minutes)}")
    if temp is not None:
        parts.append(f"电芯 {float(temp):.0f}℃")
    return "遥测：" + " · ".join(parts)


def fmt_duration(seconds: float) -> str:
    seconds = max(0, int(round(seconds)))
    if seconds < 60:
        return f"{seconds} 秒"
    return fmt_minutes(seconds / 60)


def script_dir() -> Path:
    return Path(__file__).resolve().parent


class ApiError(Exception):
    def __init__(self, message: str, code: str | None = None, http_status: int | None = None):
        super().__init__(message)
        self.code = code
        self.http_status = http_status


# --------------------------------------------------------------------------------------
# 配置
# --------------------------------------------------------------------------------------


DEFAULT_CONFIG = {
    "ecoflow": {
        # 数据来源：auto / app / public / local
        #   app    = EcoFlow App 账号（邮箱+密码），不需要开发者平台注册（睿3 走这条）
        #   public = 开发者平台 AccessKey/SecretKey
        #   local  = 睿3 Plus/Max 用 USB-B 线接到电脑后，Windows 直接读 UPS 状态
        "source": "auto",
        "app_email": "",
        "app_password": "",
        "app_area_code": "86",
        "access_key": "",
        "secret_key": "",
        # 中国大陆/全球账号一般用 api.ecoflow.com；欧洲 api-e.ecoflow.com；亚太 api-a.ecoflow.com
        "host": "api.ecoflow.com",
        "device_sn": "",
        "device_name_match": "RIVER 3",
    },
    "monitor": {
        "poll_seconds": 10,
        "confirm_samples": 2,
        "grid_rule": "auto",  # auto | ac_vol | ac_power | chg_state
        "ac_vol_threshold": 100,  # 交流输入电压低于该值 → 判断为停电（单位 V）
        "ac_power_threshold": 5,  # 交流输入功率低于该值 → 视为无市电（单位 W，留一点余量）
        # 睿3 的放电下限默认是 5%：档位设到下限或更低没有意义（设备会直接切输出），
        # 所以默认最低档取 10%。想更精细可在界面里自己加。
        "low_battery_thresholds": [50, 30, 20, 10],
        "capacity_wh": 245,  # 电池容量（Wh）：睿3 普通版 245，按机身标签为准，仅用于估算续航
        "low_battery_only_on_outage": True,
        "low_battery_hysteresis": 3,  # 电量回升超过阈值 + 该值后，重置提醒
        "auto_safe_threshold": True,  # 低于设备放电下限的档位没有意义：自动补一个下限+5% 的档
        "repeat_low_battery_minutes": 10,  # 仍低于阈值时，每隔多久再提醒一次（0 = 不重复）
        "repeat_outage_minutes": 30,  # 停电持续期间，每隔多久播报一次当前电量（0 = 不重复）
        "notify_recovery": True,
        "notify_on_start": False,
        "notify_device_offline_after": 5,  # 连续 N 次取不到数据后告警（0 = 关闭）
        "quiet_hours": "",  # 例如 "23:30-07:00"：该时段只推停电与 <=10% 的低电量
        "quiet_hours_min_soc": 10,
        "log_file": "logs/monitor.log",
        "state_file": "state/monitor_state.json",
        "history_file": "logs/history.csv",
        "digest_hour": 9,  # 每天几点发一条「昨日小结」（-1 = 关闭）
        "http_timeout": 20,
    },
    # 低电量自动安全关机（默认关闭；开启后到点会执行系统关机，带倒计时可取消）
    "safety": {
        "auto_shutdown": False,
        "shutdown_at_soc": 10,
        "only_on_outage": True,
        "grace_seconds": 60,
        # 留空用 Windows 默认：shutdown /s /t {seconds} /c "睿3 电量不足"
        "command": "",
    },
    # 局域网只读状态页（手机浏览器直接看，不用装 App）
    "web": {
        "enabled": False,
        "port": 8765,
        "token": "",
        "bind": "0.0.0.0",
    },
    # 市电心跳：由「插在市电墙上」的小设备（ESP32/旧手机/树莓派等）每秒朝本机发一个 UDP 包，
    # 断电台立刻沉默 → 本机 3 秒内判定停电。走局域网，不需要互联网。
    "heartbeat": {
        "enabled": False,
        "port": 9999,
        "timeout_seconds": 3,
        "note": "",
    },
    "push": {
        "channels": ["console"],
        "wecom": {"webhook": ""},
        "dingtalk": {"webhook": "", "keyword": ""},
        "feishu": {"webhook": ""},
        "serverchan": {"sendkey": ""},
        "pushplus": {"token": ""},
        "bark": {"server": "https://api.day.app", "key": "", "sound": "alarm", "level": "timeSensitive"},
        "ntfy": {"server": "https://ntfy.sh", "topic": "", "token": "", "priority": 4},
        "telegram": {"bot_token": "", "chat_id": ""},
        "webhook": {"url": "", "method": "POST"},
        # 邮件推送（SMTP）：国内邮箱一般要用「授权码」而不是登录密码
        "smtp": {
            "host": "",            # 如 smtp.qq.com / smtp.163.com / smtp.gmail.com
            "port": 465,
            "security": "ssl",     # ssl（465）/ starttls（587/25）/ none（仅本地测试）
            "username": "",
            "password": "",        # 多为「授权码」
            "from": "",            # 留空则用 username
            "to": "",              # 收件人，多个用逗号分隔
            "subject_prefix": "[睿3 监控] ",
        },
        "windows_toast": {"enabled": False},
    },
    # 蓝牙直读（Type 7 加密，只读）：本地取数，断网也能用
    "ble": {
        "address": "",
        "name": "",
        "user_id": "",
        "enabled": False,
    },
}


def _deep_merge(base: dict, overlay: dict) -> dict:
    out = dict(base)
    for k, v in (overlay or {}).items():
        if isinstance(v, dict) and isinstance(out.get(k), dict):
            out[k] = _deep_merge(out[k], v)
        else:
            out[k] = v
    return out


class Config:
    def __init__(self, data: dict, base_dir: Path):
        self.data = data
        self.base_dir = base_dir

    @classmethod
    def load(cls, path: Path) -> "Config":
        if tomllib is None:
            raise SystemExit(
                "当前 Python 版本不支持读取 TOML 配置（需要 3.11+）。\n"
                "请升级 Python，或执行：py -m pip install tomli"
            )
        if not path.exists():
            # 首次运行（尤其是刚装好、还没开过界面）：直接生成一份默认配置，
            # 而不是甩一句「找不到配置文件」——装到任何机器上都能先跑起来。
            try:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(_dump_toml(json.loads(json.dumps(DEFAULT_CONFIG))), encoding="utf-8")
                print(
                    f"[提示] 没找到配置文件，已按默认值生成：{path}\n"
                    f"       请启动图形界面（或在文件里填好账号 / 推送渠道）后再开始监控。"
                )
            except Exception as exc:
                raise SystemExit(
                    f"找不到配置文件：{path}（自动生成失败：{exc}）\n"
                    f"请先复制 config.example.toml 为 config.toml 并填写账号信息。"
                )
        with path.open("rb") as fh:
            user_cfg = tomllib.load(fh)
        # 配置里的密码/密钥可能是 DPAPI 加密的，这里透明解密
        try:
            import ecoflow_secrets

            ecoflow_secrets.decrypt_config_dict(user_cfg)
        except Exception:
            pass
        return cls(_deep_merge(DEFAULT_CONFIG, user_cfg), path.parent)

    def get(self, path: str, default=None):
        cur = self.data
        for part in path.split("."):
            if not isinstance(cur, dict) or part not in cur:
                return default
            cur = cur[part]
        return cur

    def path(self, rel: str) -> Path:
        p = Path(rel)
        return p if p.is_absolute() else (self.base_dir / p)

    # --- 常用项 ---
    @property
    def host(self) -> str:
        return str(self.get("ecoflow.host", "api.ecoflow.com")).strip()

    @property
    def app_host(self) -> str:
        """App 账号通道的接口主机；账号在哪个区域就用哪个。

        没显式配 app_host 时按区号兜底：中国大陆（86）走 api-cn，其余走 host
        （默认 api.ecoflow.com）——否则新装的默认配置用大陆号登录会报「账号不存在」。
        """
        explicit = str(self.get("ecoflow.app_host", "") or "").strip()
        if explicit:
            return explicit
        area = str(self.get("ecoflow.app_area_code", "") or "").strip()
        if area.startswith("86"):
            return "api-cn.ecoflow.com"
        return self.host

    @property
    def source(self) -> str:
        return str(self.get("ecoflow.source", "auto")).strip().lower()

    @property
    def app_email(self) -> str:
        return str(self.get("ecoflow.app_email", "")).strip()

    @property
    def app_password(self) -> str:
        return str(self.get("ecoflow.app_password", "")).strip()

    @property
    def app_area_code(self) -> str:
        return str(self.get("ecoflow.app_area_code", "86")).strip() or "86"

    @property
    def access_key(self) -> str:
        return str(self.get("ecoflow.access_key", "")).strip()

    @property
    def secret_key(self) -> str:
        return str(self.get("ecoflow.secret_key", "")).strip()

    @property
    def device_sn(self) -> str:
        return str(self.get("ecoflow.device_sn", "")).strip()

    @property
    def device_name_match(self) -> str:
        return str(self.get("ecoflow.device_name_match", "RIVER 3")).strip()

    @property
    def channels(self) -> list[str]:
        ch = self.get("push.channels", ["console"])
        out = [str(x).strip().lower() for x in ch if str(x).strip()]
        if self.get("push.windows_toast.enabled", False) and "windows_toast" not in out:
            out.append("windows_toast")
        return out


# --------------------------------------------------------------------------------------
# 日志
# --------------------------------------------------------------------------------------


class Logger:
    def __init__(self, cfg: Config):
        self.cfg = cfg
        self.file: Path | None = None
        rel = cfg.get("monitor.log_file", "logs/monitor.log")
        if rel:
            self.file = cfg.path(str(rel))
            try:
                self.file.parent.mkdir(parents=True, exist_ok=True)
                if self.file.exists() and self.file.stat().st_size > 5 * 1024 * 1024:
                    self.file.replace(self.file.with_suffix(self.file.suffix + ".1"))
            except OSError:
                pass

    def __call__(self, msg: str, level: str = "INFO") -> None:
        line = f"[{now_str()}] {level:<5} {msg}"
        with _OUTPUT_LOCK:
            try:
                print(line, flush=True)
            except UnicodeEncodeError:
                # 控制台代码页不是 UTF-8 时（例如老式 GBK 控制台），降级输出，绝不让日志把监控打崩
                try:
                    enc = getattr(sys.stdout, "encoding", None) or "utf-8"
                    print(line.encode(enc, "replace").decode(enc, "replace"), flush=True)
                except Exception:
                    pass
            except (OSError, ValueError):
                # 标准输出不可用时仍继续尝试文件输出，不能中断监控。
                pass
            if self.file:
                try:
                    with self.file.open("a", encoding="utf-8") as fh:
                        fh.write(line + "\n")
                except (OSError, ValueError):
                    pass


# --------------------------------------------------------------------------------------
# EcoFlow 开放平台客户端
# --------------------------------------------------------------------------------------


class EcoFlowClient:
    """EcoFlow IoT OpenAPI（签名规则：HMAC-SHA256(secretKey, 排序后的参数串)）。"""

    def __init__(self, host: str, access_key: str, secret_key: str, timeout: int = 20):
        self.host = host.strip()
        self.access_key = access_key.strip()
        self.secret_key = secret_key.strip()
        self.timeout = timeout
        self.base_url = f"https://{self.host}/iot-open/sign"

    # -- 签名 --------------------------------------------------------------
    def _sign(self, params: dict[str, str], nonce: str, timestamp: str) -> tuple[str, str]:
        params_str = "&".join(f"{k}={v}" for k, v in sorted(params.items(), key=lambda kv: kv[0]))
        target = f"accessKey={self.access_key}&nonce={nonce}&timestamp={timestamp}"
        if params_str:
            target = params_str + "&" + target
        sign = hmac.new(self.secret_key.encode("utf-8"), target.encode("utf-8"), hashlib.sha256).hexdigest()
        return sign, params_str

    # -- 请求 --------------------------------------------------------------
    def call(self, endpoint: str, params: dict[str, str] | None = None) -> dict:
        params = params or {}
        nonce = str(random.randint(10000, 1000000))
        timestamp = str(int(time.time() * 1000))
        sign, params_str = self._sign(params, nonce, timestamp)
        url = f"{self.base_url}{endpoint}"
        if params_str:
            url += "?" + params_str
        req = urllib.request.Request(
            url,
            headers={
                "accessKey": self.access_key,
                "nonce": nonce,
                "timestamp": timestamp,
                "sign": sign,
                "Accept": "application/json",
                "User-Agent": f"ecoflow-monitor/{VERSION}",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                body = resp.read().decode("utf-8", "replace")
                status = resp.status
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", "replace") if exc.fp else ""
            raise ApiError(f"HTTP {exc.code}: {body[:300]}", http_status=exc.code) from exc
        except Exception as exc:  # 网络异常
            raise ApiError(f"网络请求失败：{exc}") from exc

        try:
            payload = json.loads(body)
        except json.JSONDecodeError as exc:
            raise ApiError(f"响应不是合法 JSON（HTTP {status}）：{body[:300]}") from exc

        code = payload.get("code")
        message = str(payload.get("message", ""))
        ok = (code is None or str(code) in ("0", "None")) and message.lower() in ("success", "")
        if not ok:
            raise ApiError(message or "接口返回失败", code=None if code is None else str(code), http_status=status)
        return payload

    # -- 业务接口 ----------------------------------------------------------
    def device_list(self) -> list[dict]:
        data = self.call("/device/list").get("data")
        return list(data or [])

    def quota_all(self, sn: str) -> dict:
        data = self.call("/device/quota/all", {"sn": sn}).get("data")
        return flatten_quota(data, sn)


def flatten_quota(data, sn: str) -> dict:
    """部分设备（带子设备/多电池包）返回嵌套结构，这里尽量压平成一层 {字段: 值}。"""
    if not isinstance(data, dict):
        return {}
    flat: dict = {}

    def walk(node, prefix: str = "") -> None:
        if not isinstance(node, dict):
            if prefix:
                flat[prefix.rstrip(".")] = node
            return
        for k, v in node.items():
            key = f"{prefix}{k}"
            if isinstance(v, dict):
                walk(v, key + ".")
            else:
                flat[key] = v

    walk(data)
    # 去掉很长的模块前缀（例如 bms_bmsStatus.pd.soc → pd.soc 也保留一份短名）
    short: dict = {}
    for k, v in flat.items():
        parts = k.split(".")
        if len(parts) > 2:
            short[".".join(parts[-2:])] = v
    for k, v in short.items():
        flat.setdefault(k, v)
    return flat


# --------------------------------------------------------------------------------------
# 最小 MQTT 3.1.1 客户端（标准库实现，用于 EcoFlow App 账号通道）
# --------------------------------------------------------------------------------------


class MqttError(Exception):
    def __init__(self, message: str = "", *, return_code: int | None = None):
        super().__init__(message)
        self.return_code = return_code


# 报文类型（已右移 4 位后的值）
MQTT_CONNACK = 2
MQTT_PUBLISH = 3
MQTT_PUBACK = 4
MQTT_SUBACK = 9
MQTT_PINGRESP = 13


def _mqtt_str(value: str) -> bytes:
    data = value.encode("utf-8")
    return struct.pack(">H", len(data)) + data


def _mqtt_remaining_length(length: int) -> bytes:
    out = bytearray()
    while True:
        byte = length % 128
        length //= 128
        if length:
            byte |= 0x80
        out.append(byte)
        if not length:
            return bytes(out)


class MqttClient:
    """够用就好的 MQTT 客户端：CONNECT / SUBSCRIBE / PUBLISH(QoS0) / PING，自带重连。"""

    def __init__(
        self,
        host: str,
        port: int = 1883,
        client_id: str = "ecoflow-monitor",
        username: str | None = None,
        password: str | None = None,
        use_tls: bool = True,
        keepalive: int = 60,
        on_message=None,
        log=None,
        tls_insecure: bool = False,
        on_auth_failure=None,
    ):
        self.host = host
        self.port = int(port)
        self.client_id = client_id
        self.username = username
        self.password = password
        self.use_tls = use_tls
        self.keepalive = max(10, int(keepalive))
        self.on_message = on_message
        self.log = log or (lambda *a, **k: None)
        self.tls_insecure = tls_insecure
        self.on_auth_failure = on_auth_failure

        self._sock: socket.socket | None = None
        self._lock = threading.RLock()  # 可重入：connect() 持锁期间还会调用 _send()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._reader_running = False
        self._need_resub = False
        self._packet_id = 0
        self._last_tx = 0.0
        self._ping_sent_at: float | None = None
        self._subscriptions: list[tuple[str, int]] = []
        self.connected = False
        self.messages_received = 0

    # -- 连接 --------------------------------------------------------------
    def _next_packet_id(self) -> int:
        self._packet_id = (self._packet_id % 65535) + 1
        return self._packet_id

    def _open_socket(self, timeout: float) -> socket.socket:
        raw = socket.create_connection((self.host, self.port), timeout=timeout)
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        if not self.use_tls:
            return raw
        try:
            context = self._tls_context(verify=not self.tls_insecure)
            return context.wrap_socket(raw, server_hostname=self.host)
        except Exception:
            try:
                raw.close()
            except Exception:
                pass
            raise

    @staticmethod
    def _tls_context(verify: bool) -> ssl.SSLContext:
        context = ssl.create_default_context()
        if not verify:
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
        return context

    def connect(self, timeout: float = 15) -> None:
        with self._lock:
            self._close_socket()
            sock = self._open_socket(timeout)
            sock.settimeout(timeout)
            flags = 0x02  # clean session
            payload = _mqtt_str(self.client_id)
            if self.username is not None:
                flags |= 0x80
                payload += _mqtt_str(self.username)
            if self.password is not None:
                flags |= 0x40
                payload += _mqtt_str(self.password)
            variable = _mqtt_str("MQTT") + bytes([4, flags]) + struct.pack(">H", self.keepalive)
            body = variable + payload
            sock.sendall(bytes([0x10]) + _mqtt_remaining_length(len(body)) + body)
            self._sock = sock
            self._last_tx = time.monotonic()
            ptype, _flags, ack = self._read_packet(timeout)
            if ptype != MQTT_CONNACK or len(ack) < 2:
                raise MqttError(f"CONNACK 异常：type={ptype:#x} body={ack!r}")
            if ack[1] != 0:
                codes = {
                    1: "协议版本不支持",
                    2: "clientId 不被接受",
                    3: "服务端不可用",
                    4: "用户名或密码错误",
                    5: "未授权",
                }
                self._close_socket()
                raise MqttError(f"MQTT 连接被拒绝：{codes.get(ack[1], ack[1])}", return_code=ack[1])
            try:
                for topic, qos in self._subscriptions:
                    self._subscribe_locked(topic, qos, timeout)
            except Exception:
                self._close_socket()
                raise
            self.connected = True

    # -- 读写 --------------------------------------------------------------
    def _close_socket(self) -> None:
        self.connected = False
        self._ping_sent_at = None
        if self._sock is not None:
            try:
                self._sock.close()
            except Exception:
                pass
            self._sock = None

    def _send(self, data: bytes) -> None:
        if self._sock is None:
            raise MqttError("尚未连接")
        with self._lock:
            self._sock.sendall(data)
            self._last_tx = time.monotonic()

    def _read_exact(self, count: int, started: bool = False) -> bytes:
        assert self._sock is not None
        chunks = b""
        while len(chunks) < count:
            try:
                piece = self._sock.recv(count - len(chunks))
            except socket.timeout:
                if started or chunks:
                    # 一包读到一半超时 → 流已经错位，必须重连
                    raise MqttError("读取报文超时（数据流已错位）")
                raise
            if not piece:
                raise MqttError("连接被对端关闭")
            chunks += piece
        return chunks

    def _read_packet(self, timeout: float) -> tuple[int, int, bytes]:
        assert self._sock is not None
        self._sock.settimeout(timeout)
        header = self._read_exact(1)[0]
        multiplier = 1
        length = 0
        while True:
            byte = self._read_exact(1, started=True)[0]
            length += (byte & 0x7F) * multiplier
            if not byte & 0x80:
                break
            multiplier *= 128
            if multiplier > 128 ** 3:
                raise MqttError("剩余长度字段非法")
        body = self._read_exact(length, started=True) if length else b""
        return header >> 4, header & 0x0F, body

    # -- 命令 --------------------------------------------------------------
    def _subscribe_locked(self, topic: str, qos: int, timeout: float) -> None:
        packet_id = self._next_packet_id()
        body = struct.pack(">H", packet_id) + _mqtt_str(topic) + bytes([qos])
        packet = bytes([0x82]) + _mqtt_remaining_length(len(body)) + body
        self._send(packet)
        # 订阅后，服务端很可能先把在途/积压的 PUBLISH 推下来，SUBACK 排在它后面。
        # 睿3 的 property 主题数据很密，实测就撞上过「SUBACK 异常：type=0x3」，
        # 直接把监控进程打死（计划任务里表现为启动即退出、LastTaskResult=1）。
        # 所以这里循环读：PUBLISH 交给 on_message 正常处理，SUBACK 才算订阅完成。
        deadline = time.monotonic() + max(1.0, float(timeout))
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise MqttError(f"等待 SUBACK 超时（topic={topic}）")
            ptype, flags, ack = self._read_packet(remaining)
            if ptype == MQTT_SUBACK:
                if flags != 0 or len(ack) != 3:
                    raise MqttError("SUBACK 格式异常")
                ack_id = struct.unpack(">H", ack[:2])[0]
                if ack_id != packet_id:
                    self.log(f"忽略不匹配的 SUBACK：{ack_id}，当前订阅编号 {packet_id}", "WARN")
                    continue
                granted = ack[2]
                if granted == 0x80:
                    raise MqttError(f"MQTT 订阅被拒绝（topic={topic}）")
                if granted not in (0, 1, 2) or granted > qos:
                    raise MqttError(f"SUBACK 返回码异常：{granted:#x}")
                return
            self._dispatch(ptype, flags, ack)
            if ptype not in (MQTT_PUBLISH, MQTT_PUBACK, MQTT_PINGRESP):
                self.log(f"订阅 {topic} 时收到非预期报文 type={ptype:#x}，已忽略", "WARN")

    def subscribe(self, topic: str, qos: int = 0, timeout: float = 10) -> None:
        if (topic, qos) not in self._subscriptions:
            self._subscriptions.append((topic, qos))
        if not self.connected:
            return
        if self._reader_running:
            # 读取线程在跑时，不能从这里再去读 socket（会抢包），交给读取线程补订
            self._need_resub = True
            return
        with self._lock:
            try:
                self._subscribe_locked(topic, qos, timeout)
            except Exception:
                self._close_socket()
                raise

    def publish(self, topic: str, payload, qos: int = 0, timeout: float = 10) -> None:
        if isinstance(payload, str):
            payload = payload.encode("utf-8")
        body = _mqtt_str(topic)
        if qos:
            body += struct.pack(">H", self._next_packet_id())
        body += payload
        packet = bytes([0x30 | (qos << 1)]) + _mqtt_remaining_length(len(body)) + body
        self._send(packet)

    def ping(self) -> None:
        with self._lock:
            if self._ping_sent_at is not None:
                return
            self._send(b"\xc0\x00")
            self._ping_sent_at = self._last_tx

    def _check_keepalive(self) -> None:
        with self._lock:
            now = time.monotonic()
            if self._ping_sent_at is not None:
                if now - self._ping_sent_at >= self.keepalive * 0.5:
                    raise MqttError("PINGRESP 超时，触发重连")
                return
            if now - self._last_tx >= self.keepalive * 0.7:
                self.ping()

    # -- 后台循环 ----------------------------------------------------------
    def _dispatch(self, ptype: int, flags: int, body: bytes) -> None:
        if ptype == MQTT_PINGRESP:
            if flags != 0 or body:
                raise MqttError("PINGRESP 格式异常")
            with self._lock:
                self._ping_sent_at = None
            return
        if ptype == 3:  # PUBLISH
            topic_len = struct.unpack(">H", body[:2])[0]
            topic = body[2 : 2 + topic_len].decode("utf-8", "replace")
            rest = body[2 + topic_len :]
            qos = (flags & 0x06) >> 1
            if qos > 0:
                packet_id = struct.unpack(">H", rest[:2])[0]
                rest = rest[2:]
                try:
                    self._send(bytes([0x40, 0x02]) + struct.pack(">H", packet_id))  # PUBACK
                except Exception:
                    pass
            self.messages_received += 1
            if self.on_message:
                try:
                    self.on_message(topic, rest)
                except Exception as exc:
                    self.log(f"处理 MQTT 消息出错：{exc!r}", "WARN")

    def start(self) -> None:
        self._thread = threading.Thread(target=self._run, name="mqtt", daemon=True)
        self._thread.start()

    def _run(self) -> None:
        backoff = 2
        self._reader_running = True
        while not self._stop.is_set():
            try:
                if not self.connected:
                    self.connect()
                    backoff = 2
                    self.log(f"MQTT 已连接：{self.host}:{self.port}")
                if self._need_resub:
                    self._need_resub = False
                    for topic, qos in self._subscriptions:
                        try:
                            with self._lock:
                                self._subscribe_locked(topic, qos, 10)
                        except Exception as exc:
                            self.log(f"补订阅 {topic} 失败：{exc}", "WARN")
                            raise
                self._check_keepalive()
                ptype, flags, body = self._read_packet(2)
                self._dispatch(ptype, flags, body)
            except socket.timeout:
                pass  # 下一轮检查独立的 PINGRESP 截止时间
            except Exception as exc:
                if self.connected:
                    self.log(f"MQTT 连接中断：{exc}，{backoff} 秒后重连", "WARN")
                self._close_socket()
                if (isinstance(exc, MqttError) and exc.return_code in (4, 5)
                        and self.on_auth_failure is not None and not self._stop.is_set()):
                    try:
                        self.on_auth_failure()
                    except Exception as refresh_exc:
                        self.log(f"刷新 MQTT 凭证失败：{refresh_exc}", "WARN")
                self._stop.wait(backoff)
                backoff = min(backoff * 2, 60)
        self._reader_running = False

    def stop(self) -> None:
        self._stop.set()
        try:
            if self._sock is not None:
                self._sock.sendall(b"\xe0\x00")  # DISCONNECT
        except Exception:
            pass
        self._close_socket()
        if self._thread and self._thread.is_alive():
            self._thread.join(timeout=3)


# --------------------------------------------------------------------------------------
# EcoFlow App 账号（私有 API）数据源
# --------------------------------------------------------------------------------------


def normalize_login_identity(account: str, area_code: str = "86") -> tuple[str, str, str]:
    """把用户填的账号整理成 (邮箱, 手机号, 区号)。

    容错三种常见填法：
      · 邮箱：含 @ → 直接用邮箱；
      · 手机号 + 区号：13800138000 / 86；
      · 手机号带国家码：8613800138000 → 拆成 手机号 13800138000 / 区号 86；
      · 区号栏误填了整串号码（8613800138000）→ 自动取前 2 位当区号。
    """
    acct = (account or "").strip()
    area = re.sub(r"\D", "", str(area_code or ""))
    if "@" in acct:
        return acct, "", area[:3] if len(area) > 3 else (area or "86")

    digits = re.sub(r"\D", "", acct)
    if not digits:  # 账号栏没填，但区号栏里塞了整串号码
        if len(area) > 3:
            for cut in (2, 3, 1):
                rest = area[cut:]
                if 10 <= len(rest) <= 15:
                    return "", rest, area[:cut]
        return "", "", area or "86"

    if len(area) > 3:  # 区号栏被填成了整串号码
        area = area[:2] if area[:2] in ("86", "91", "81", "82", "65", "66", "60", "62", "84", "44", "49", "33", "39", "1") else area[:3]
    area = area or "86"
    # 手机号里带了国家码则去掉
    if digits.startswith(area) and len(digits) > len(area) + 9:
        digits = digits[len(area):]
    return "", digits, area


def mask_account(value: str) -> str:
    value = str(value or "")
    if "@" in value:
        name, _, domain = value.partition("@")
        return (name[:2] + "***@" + domain) if len(name) > 2 else ("***@" + domain)
    digits = re.sub(r"\D", "", value)
    return digits[:3] + "****" + digits[-4:] if len(digits) >= 7 else "***"


def build_login_body(account: str, password: str, area_code: str = "86") -> dict:
    """组装登录请求体。

    实测：`/auth/login` 的 `email` 字段必须是真的邮箱（填手机号会返回 2025
    "Please enter a valid email address"）；手机号注册的账号要用 `phone` + `areaCode`。
    """
    email, phone, area = normalize_login_identity(account, area_code)
    body = {
        "password": base64.b64encode(password.encode("utf-8")).decode("ascii"),
        "scene": "IOT_APP",
        "userType": "ECOFLOW",
    }
    if email:
        body["email"] = email
    else:
        body["phone"] = phone
        body["areaCode"] = area
    return body


class EcoFlowAppClient:
    """用 EcoFlow App 的邮箱/密码登录（不需要开发者平台的 AccessKey）。"""

    def __init__(self, host: str, email: str, password: str, timeout: int = 20, area_code: str = "86"):
        self.host = host.strip()
        self.email = email.strip()
        self.password = password
        self.timeout = timeout
        self.area_code = (area_code or "86").strip().lstrip("+")
        self.token: str | None = None
        self.user_id: str | None = None
        self.user_name: str = ""

    def _request(self, method: str, path: str, body: bytes | None, headers: dict, retries: int = 3) -> dict:
        url = f"https://{self.host}{path}"
        last_error: Exception | None = None
        raw = ""
        for attempt in range(1, retries + 1):
            req = urllib.request.Request(url, data=body, headers=headers, method=method)
            try:
                with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                    raw = resp.read().decode("utf-8", "replace")
                last_error = None
                break
            except urllib.error.HTTPError as exc:
                # 认证响应可能包含 Token 或 MQTT 凭据，不写入异常文本。
                exc.close()
                # HTTP 层错误里，5xx 才值得重试
                if exc.code >= 500 and attempt < retries:
                    last_error = ApiError(f"App 接口 HTTP {exc.code}（{path}）", http_status=exc.code)
                    time.sleep(2 * attempt)
                    continue
                raise ApiError(f"App 接口 HTTP {exc.code}（{path}）", http_status=exc.code) from exc
            except Exception as exc:  # 超时/断网等
                last_error = exc
                if attempt < retries:
                    time.sleep(2 * attempt)
                    continue
        if last_error is not None:
            raise ApiError(f"网络请求失败（已重试 {retries} 次）：{last_error}") from last_error
        try:
            payload = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise ApiError(f"App 接口响应不是合法 JSON（{path}）") from exc
        message = str(payload.get("message", ""))
        code = payload.get("code")
        ok = message.lower() in ("success", "") or str(code) in ("0", "200")
        if not ok or "data" not in payload:
            raise ApiError(f"App 接口返回失败（{path}，code={code}）", code=None if code is None else str(code))
        return payload

    def login(self) -> dict:
        body = json.dumps(build_login_body(self.email, self.password, self.area_code)).encode("utf-8")
        payload = self._request(
            "POST",
            "/auth/login",
            body,
            {"lang": "en_US", "content-type": "application/json", "User-Agent": f"ecoflow-monitor/{VERSION}"},
        )
        data = payload.get("data") or {}
        try:
            self.token = str(data["token"])
            self.user_id = str(data["user"]["userId"])
            self.user_name = str(data["user"].get("name", ""))
        except (KeyError, TypeError) as exc:
            raise ApiError(f"登录响应缺少字段：{exc}") from exc
        return data

    def certification(self) -> dict:
        if not self.token:
            raise ApiError("尚未登录")
        body = urllib.parse.urlencode({"userId": self.user_id or ""}).encode("utf-8")
        payload = self._request(
            "GET",
            "/iot-auth/app/certification",
            body,
            {
                "lang": "en_US",
                "authorization": f"Bearer {self.token}",
                "content-type": "application/json",
                "User-Agent": f"ecoflow-monitor/{VERSION}",
            },
        )
        return payload.get("data") or {}


class AppSource:
    """通过 App 账号 + MQTT 实时读取睿3 数据（与 EcoFlow App 同一条通道）。"""

    def __init__(self, cfg: Config, log: Logger, sn: str, decoder: ProtoDecoder):
        self.cfg = cfg
        self.log = log
        self.sn = sn
        self.decoder = decoder
        self.client: EcoFlowAppClient | None = None
        self.mqtt: MqttClient | None = None
        self.latest: dict = {}
        self._field_received_at: dict[str, float] = {}
        self.raw_last: bytes = b""
        self.raw_count = 0
        self.decoded_count = 0
        self._lock = threading.Lock()
        self._new_data = threading.Event()
        self._last_get = 0.0
        self._read_sequence = 0
        self._next_credential_refresh = 0.0

    # -- 主题 --------------------------------------------------------------
    @property
    def topic_property(self) -> str:
        return f"/app/device/property/{self.sn}"

    def topic_get(self) -> str:
        return f"/app/{self.client.user_id}/{self.sn}/thing/property/get"

    def topic_get_reply(self) -> str:
        return f"/app/{self.client.user_id}/{self.sn}/thing/property/get_reply"

    # -- 生命周期 ----------------------------------------------------------
    def start(self) -> None:
        email, phone, area = normalize_login_identity(self.cfg.app_email, self.cfg.app_area_code)
        if not email and not phone:
            raise ApiError("App 账号为空：请在 config.toml 里填 app_email（邮箱或手机号）")
        if not email and area != self.cfg.app_area_code:
            self.log(f"已自动修正登录信息：区号 {self.cfg.app_area_code} → {area}，账号 {mask_account(phone)}")
        self.client = EcoFlowAppClient(
            self.cfg.app_host,
            self.cfg.app_email,
            self.cfg.app_password,
            int(self.cfg.get("monitor.http_timeout", 20)),
            area,
        )
        data = self.client.login()
        kind = "邮箱" if "@" in self.cfg.app_email else f"手机号(+{self.cfg.app_area_code})"
        self.log(f"登录成功（{kind}）：{self.client.user_name or self.cfg.app_email}（userId {self.client.user_id}）")
        cert = self.client.certification()
        url, port, username, password = self._mqtt_credentials(cert)
        client_id = f"ANDROID_{uuid_hex().upper()}_{self.client.user_id}"
        self.log(f"获取到 MQTT 凭证：{url}:{port}")
        self.mqtt = MqttClient(
            host=url,
            port=port,
            client_id=client_id,
            username=username,
            password=password,
            use_tls=port != 1883,
            on_message=self._on_message,
            log=self.log,
            on_auth_failure=self._refresh_credentials,
        )
        # 先同步连接并订阅（此时还没有读取线程，避免两个线程抢同一个 socket 的包），
        # 之后再启动读取线程负责收数据与断线重连。
        try:
            self.mqtt.connect(timeout=20)
        except MqttError as exc:
            raise ApiError(f"MQTT 连接失败：{exc}") from exc
        self.log(f"MQTT 已连接：{url}:{port}")
        self.mqtt.subscribe(self.topic_property, 0)
        self.mqtt.subscribe(self.topic_get_reply(), 0)
        self.log(f"已订阅：{self.topic_property} 和 get_reply")
        self.mqtt.start()

    @staticmethod
    def _mqtt_credentials(cert: dict) -> tuple[str, int, str, str]:
        try:
            values = (cert["url"], cert["port"], cert["certificateAccount"], cert["certificatePassword"])
            if any(value is None for value in values):
                raise ValueError("空凭证字段")
            host, port, username, password = str(values[0]), int(values[1]), str(values[2]), str(values[3])
            if not host or not username or not password or not 1 <= port <= 65535:
                raise ValueError("无效凭证字段")
        except (KeyError, TypeError, ValueError, OverflowError) as exc:
            raise ApiError("MQTT 凭证字段缺失或格式无效") from exc
        return host, port, username, password

    def _refresh_credentials(self) -> None:
        """认证被明确拒绝后续期；失败不覆盖当前登录与 MQTT 凭证。"""
        mqtt, old_client = self.mqtt, self.client
        if mqtt is None or old_client is None or mqtt._stop.is_set():
            return
        now = time.monotonic()
        if now < self._next_credential_refresh:
            return
        self._next_credential_refresh = now + 60.0
        _, _, area = normalize_login_identity(self.cfg.app_email, self.cfg.app_area_code)
        refreshed = EcoFlowAppClient(
            self.cfg.app_host, self.cfg.app_email, self.cfg.app_password,
            int(self.cfg.get("monitor.http_timeout", 20)), area,
        )
        self.log("MQTT 认证失效，尝试重新登录并获取凭证", "WARN")
        refreshed.login()
        if mqtt._stop.is_set():
            return
        if refreshed.user_id != old_client.user_id:
            raise ApiError("续期登录身份发生变化，保留原通道；请重新启动监控")
        host, port, username, password = self._mqtt_credentials(refreshed.certification())
        with mqtt._lock:
            if mqtt._stop.is_set() or self.mqtt is not mqtt:
                return
            mqtt.host, mqtt.port = host, port
            mqtt.username, mqtt.password = username, password
            mqtt.use_tls = port != 1883
            self.client = refreshed
        self.log("MQTT 凭证已更新，使用现有订阅重连")

    def _on_message(self, topic: str, payload: bytes) -> None:
        self.raw_count += 1
        self.raw_last = payload
        decoded = decode_river3_payload(self.decoder, payload)
        if not decoded:
            # get_reply 可能是 JSON（含 quotaMap），单独兜一下
            decoded = self._try_json_quota(payload)
        if not decoded:
            return
        with self._lock:
            self.latest.update(decoded)
            received_at = time.monotonic()
            self._field_received_at.update(dict.fromkeys(decoded, received_at))
            self.decoded_count += 1
            self._new_data.set()

    @staticmethod
    def _try_json_quota(payload: bytes) -> dict:
        try:
            obj = json.loads(payload.decode("utf-8", "replace"))
        except Exception:
            return {}
        if not isinstance(obj, dict):
            return {}
        quota = obj.get("quotaMap") or (obj.get("data") or {}).get("quotaMap")
        return quota if isinstance(quota, dict) else {}

    def request_refresh(self) -> None:
        if not self.mqtt or not self.mqtt.connected:
            return
        payload = json.dumps(
            {"version": "1.1", "moduleType": 0, "operateType": "latestQuotas", "params": {}}
        )
        try:
            self.mqtt.publish(self.topic_get(), payload)
            self._last_get = time.monotonic()
        except Exception as exc:
            self.log(f"发送刷新请求失败：{exc}", "WARN")

    def read(self, wait: float = 5.0) -> dict | None:
        """返回最近一次合并到的数据快照；若迟迟没有新数据则返回 None（按读取失败处理）。"""
        if not self._new_data.is_set() and time.monotonic() - self._last_get > 30:
            self.request_refresh()
        self._new_data.wait(wait)
        with self._lock:
            self._new_data.clear()
            now = time.monotonic()
            self._read_sequence = self.decoded_count
            snapshot = {key: value for key, value in self.latest.items()
                        if now - self._field_received_at[key] <= 30.0}
        if not snapshot:
            return None
        return snapshot

    def close(self) -> None:
        if self.mqtt:
            self.mqtt.stop()


def uuid_hex() -> str:
    import uuid

    return uuid.uuid4().hex


# --------------------------------------------------------------------------------------
# 市电心跳（局域网）：墙上小设备每秒发包，断电台立刻沉默 → 判定停电
# --------------------------------------------------------------------------------------


class HeartbeatListener:
    """监听 UDP 心跳。返回「市电是否在线」：True 在线 / False 已静默（停电）/ None 从未收到过包。"""

    def __init__(self, port: int = 9999, timeout: float = 3.0, log=None):
        self.port = int(port)
        self.timeout = max(1.0, float(timeout))
        self.log = log or (lambda *a, **k: None)
        self.sock: socket.socket | None = None
        self.last_seen: float | None = None
        self.last_sender: str = ""
        self.packets = 0
        self._thread: threading.Thread | None = None
        self._stop = threading.Event()

    def start(self) -> None:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("0.0.0.0", self.port))
        sock.settimeout(1.0)
        self.sock = sock
        self._thread = threading.Thread(target=self._run, name="heartbeat", daemon=True)
        self._thread.start()
        self.log(f"市电心跳监听中：UDP {self.port}（{self.timeout:g} 秒收不到包即判定停电）")

    def _run(self) -> None:
        assert self.sock is not None
        while not self._stop.is_set():
            try:
                data, addr = self.sock.recvfrom(512)
                self.packets += 1
                self.last_seen = time.monotonic()
                if addr[0] != self.last_sender:
                    self.last_sender = addr[0]
                    self.log(f"收到了来自 {addr[0]} 的市电心跳")
                del data
            except socket.timeout:
                continue
            except OSError:
                break

    def status(self) -> bool | None:
        if self.last_seen is None:
            return None  # 还没收到过任何包，无法判断（避免误报）
        return (time.monotonic() - self.last_seen) <= self.timeout

    def stop(self) -> None:
        self._stop.set()
        if self.sock is not None:
            try:
                self.sock.close()
            except Exception:
                pass

    def read(self) -> dict | None:
        state = self.status()
        if state is None:
            return None
        return {
            "local_ac_line": 1 if state else 0,
            "local_ac_line_text": "接通" if state else "断开（心跳静默）",
        }


def heartbeat_send(host: str, port: int, seconds: float, interval: float = 1.0) -> None:
    """本机当一次「心跳发送方」，用于测试告警链路（真用时发送方要插在市电墙上）。"""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    deadline = time.monotonic() + max(1.0, seconds)
    sent = 0
    print(f"开始向 {host}:{port} 发心跳，持续 {seconds:g} 秒（每 {interval:g} 秒一个）……")
    while time.monotonic() < deadline:
        try:
            sock.sendto(f"hb {time.time():.3f}".encode(), (host, port))
            sent += 1
        except Exception as exc:
            print(f"发送失败：{exc}")
            break
        time.sleep(interval)
    sock.close()
    print(f"已发送 {sent} 个心跳包，结束。")


# --------------------------------------------------------------------------------------
# 蓝牙直读数据源（Re: 睿3 Type 7 加密通道，只读）
# --------------------------------------------------------------------------------------


class BleSource:
    """把 ecoflow_ble 的蓝牙直读包装成监控数据源（后台线程常驻 + 断线重连）。"""

    def __init__(self, cfg: Config, log: Logger):
        self.cfg = cfg
        self.log = log
        self.telemetry: dict = {}
        self._field_received_at: dict[str, float] = {}
        self._sample_sequence = 0
        self._read_sequence = 0
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.thread: threading.Thread | None = None
        self.state = "未启动"
        self.auth_result: int | None = None
        self.last_update = 0.0
        self.reconnects = 0

    # -- 生命周期 ----------------------------------------------------------
    def start(self) -> None:
        try:
            import ecoflow_ble  # noqa: F401
        except Exception as exc:
            raise SystemExit(f"蓝牙通道不可用：{exc}")
        try:
            import bleak  # noqa: F401
        except ModuleNotFoundError:
            raise SystemExit("蓝牙通道需要 bleak：py -3 -m pip install bleak")
        try:
            import cryptography  # noqa: F401
        except ModuleNotFoundError:
            raise SystemExit("蓝牙通道需要 cryptography：py -3 -m pip install cryptography")
        self.thread = threading.Thread(target=self._run, name="ble", daemon=True)
        self.thread.start()

    def _run(self) -> None:
        import asyncio

        import ecoflow_ble as ble

        cfg = self.cfg
        address = str(cfg.get("ble.address", "") or "").strip()
        serial = cfg.device_sn or str(cfg.get("ble.sn", "") or "").strip()
        name_hint = str(cfg.get("ble.name", "") or "EF-R3")
        backoff = 5
        while not self.stop_event.is_set():
            try:
                if not address:
                    self.state = "扫描设备中"
                    address = asyncio.new_event_loop().run_until_complete(ble.find_address(name_hint)) or ""
                    if not address:
                        raise RuntimeError("没扫描到睿3（确认设备开机、在近处、没被手机 App 连着）")
                user_id = ble.resolve_user_id(
                    str(cfg.get("ble.user_id", "") or "auto"),
                    cfg_data=cfg.data,
                    cache_path=cfg.path("state/ble_user_id.txt"),
                    log_fn=self.log,
                )
                if not user_id:
                    self.log(
                        "没有得到 userId：蓝牙认证哈希算不对，设备会回 0x06。"
                        "请在「监控与数据源」页填好 App 账号（程序会自动取 userId），"
                        "或在 config.toml 的 [ble] user_id 里直接填 App 的用户 ID。",
                        "ERROR",
                    )
                self.state = "连接中"
                device = ble.River3Ble(address, serial, user_id, allow_auth=True, log_fn=self.log)
                self.state = "已连接"
                def on_update(telemetry):
                    self._on_update(telemetry, field_times=device._field_received_at)

                asyncio.run(device.run_forever(self.stop_event, on_update=on_update))
                if self.stop_event.is_set():
                    break
                raise RuntimeError("蓝牙连接结束")
            except SystemExit:
                raise
            except Exception as exc:
                if self.stop_event.is_set():
                    break
                self.reconnects += 1
                self.state = f"重连中（{exc}）"
                if "认证未通过" in str(exc):
                    backoff = 60
                self.log(f"蓝牙通道异常：{exc}；{backoff} 秒后重连", "WARN")
                self.stop_event.wait(backoff)
                backoff = min(backoff * 2, 120)
        self.state = "已停止"

    def _on_update(self, telemetry: dict, *, field_times: dict | None = None) -> None:
        if not telemetry:
            return
        received_at = time.monotonic()
        with self.lock:
            self.telemetry = dict(telemetry)
            self._field_received_at = (dict(field_times) if field_times is not None
                                       else dict.fromkeys(telemetry, received_at))
            self.last_update = received_at
            self._sample_sequence += 1
        if self.auth_result is None:
            self.auth_result = 0
            self.state = "已认证，接收数据中"

    # -- 数据读取 ----------------------------------------------------------
    def read(self) -> dict | None:
        stale = 30.0
        with self.lock:
            now = time.monotonic()
            self._read_sequence = self._sample_sequence
            snapshot = {key: value for key, value in self.telemetry.items()
                        if key in self._field_received_at
                        and now - self._field_received_at[key] <= stale}
            had_data = bool(self.telemetry)
        if not snapshot and had_data:
            self.log(f"蓝牙数据已 {stale:.0f} 秒没有更新", "WARN")
        return snapshot or None

    def stop(self) -> None:
        self.stop_event.set()
        if self.thread and self.thread.is_alive():
            self.thread.join(timeout=5)


def local_source_read() -> dict | None:
    """本机 USB-HID UPS（睿3 Plus/Max 的 USB-B 口接到电脑时）直读。"""
    status = local_power_status()
    if not status.get("available"):
        return None
    ac_line = status.get("ac_line")
    if ac_line not in ("接通", "断开（电池供电）"):
        return None  # 状态未知时宁可不判断，避免误报停电
    percent = status.get("battery_percent")
    if percent is None and ac_line == "接通":
        # 没有电池设备时（普通台式机）不应该走这条通道
        return None
    out = {
        "local_ac_line": 1 if ac_line == "接通" else 0,
        "local_ac_line_text": ac_line,
    }
    if isinstance(percent, int) and 0 <= percent <= 100:
        out["local_battery_percent"] = percent
    minutes = status.get("battery_minutes")
    if isinstance(minutes, int) and 0 < minutes < 24 * 60:
        out["local_battery_minutes"] = minutes
    return out


# --------------------------------------------------------------------------------------


# --------------------------------------------------------------------------------------
# 睿3 私有协议（protobuf）解码 —— 纯标准库实现，字段表来自官方 ef_river3.proto
# --------------------------------------------------------------------------------------

# 由 tools_build_fieldmap.py 从 EcoFlow 官方协议定义导出（消息名 → 字段名 → 编号/类型）
FIELDMAP_FILE = "river3_fieldmap.json"

# cmdFunc / cmdId → 消息类型（与固件实际下发的一致）
RIVER3_CMD_MAP = {
    (254, 21): "River3DisplayPropertyUpload",
    (254, 22): "River3RuntimePropertyUpload",
    (32, 2): "River3CMSHeartBeatReport",
}
RIVER3_BMS_HEARTBEAT = {
    (3, 1), (3, 2), (3, 30), (3, 50),
    (32, 1), (32, 3), (32, 50), (32, 51), (32, 52),
    (254, 24), (254, 25), (254, 26), (254, 27), (254, 28), (254, 29), (254, 30),
}

WIRE_VARINT = 0
WIRE_64BIT = 1
WIRE_LENGTH = 2
WIRE_32BIT = 5
VARINT_TYPES = {"int32", "int64", "uint32", "uint64", "bool", "enum", "sint32", "sint64"}


def load_fieldmap(base_dir: Path) -> dict:
    """读字段表：先看数据目录，再回落到程序自带的只读资源目录。

    安装目录不可写时（例如「为所有用户安装」装进 Program Files），
    数据目录会回退到 %LOCALAPPDATA%，字段表仍在安装目录/打包资源里 ——
    不回落到资源目录的话，云端通道会一个字段都解不出来。
    """
    candidates = [base_dir / FIELDMAP_FILE]
    try:
        from app import resources  # 打包/源码运行都能定位到只读资源

        candidates.append(resources.resource(FIELDMAP_FILE))
    except Exception:
        pass
    for path in candidates:
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            continue
    return {}


class ProtoDecoder:
    """最小 protobuf 解码器：按字段表把二进制解成嵌套 dict（够用且无第三方依赖）。"""

    def __init__(self, fieldmap: dict):
        self.fieldmap = fieldmap or {}
        # 预索引：消息名 → 字段号 → 字段描述
        self.by_num: dict[str, dict[int, dict]] = {}
        for msg_name, fields in self.fieldmap.items():
            index = {}
            for fname, spec in fields.items():
                item = dict(spec)
                item["name"] = fname
                index[int(spec["num"])] = item
            self.by_num[msg_name] = index

    @property
    def ready(self) -> bool:
        return bool(self.fieldmap)

    # -- 基础读取 ----------------------------------------------------------
    @staticmethod
    def _read_varint(buf: bytes, i: int) -> tuple[int, int]:
        result = 0
        shift = 0
        while True:
            if i >= len(buf):
                raise ValueError("varint 越界")
            byte = buf[i]
            i += 1
            result |= (byte & 0x7F) << shift
            if not byte & 0x80:
                return result, i
            shift += 7
            if shift > 70:
                raise ValueError("varint 过长")

    def decode(self, message_name: str, data: bytes) -> dict:
        return self._message(message_name, bytes(data))

    def _message(self, message_name: str, buf: bytes) -> dict:
        fields = self.by_num.get(message_name)
        out: dict = {}
        i = 0
        while i < len(buf):
            key, i = self._read_varint(buf, i)
            field_no = key >> 3
            wire = key & 7
            if wire == WIRE_VARINT:
                raw, i = self._read_varint(buf, i)
            elif wire == WIRE_64BIT:
                raw = buf[i : i + 8]
                i += 8
            elif wire == WIRE_LENGTH:
                size, i = self._read_varint(buf, i)
                raw = buf[i : i + size]
                i += size
            elif wire == WIRE_32BIT:
                raw = buf[i : i + 4]
                i += 4
            else:
                raise ValueError(f"不支持的 wire type {wire}")

            spec = (fields or {}).get(field_no)
            if spec is None:  # 字段表里没有 → 跳过（保持向前兼容）
                continue
            value = self._convert(spec, wire, raw)
            name = spec["name"]
            if spec.get("label") == "repeated":
                bucket = out.setdefault(name, [])
                if isinstance(value, list) and wire == WIRE_LENGTH and spec["type"] != "message":
                    bucket.extend(value)
                else:
                    bucket.append(value)
            else:
                out[name] = value
        return out

    def _convert(self, spec: dict, wire: int, raw):
        ftype = spec["type"]
        if ftype == "message":
            sub = str(spec.get("msg", "")).split(".")[-1]
            if not sub or sub not in self.fieldmap:
                return raw
            return self._message(sub, raw)
        if ftype == "string":
            return raw.decode("utf-8", "replace")
        if ftype == "bytes":
            return raw
        if ftype == "double":
            return struct.unpack("<d", raw)[0]
        if ftype == "float":
            return struct.unpack("<f", raw)[0]
        if ftype == "fixed64":
            return struct.unpack("<Q", raw)[0]
        if ftype == "sfixed64":
            return struct.unpack("<q", raw)[0]
        if ftype == "fixed32":
            return struct.unpack("<I", raw)[0]
        if ftype == "sfixed32":
            return struct.unpack("<i", raw)[0]
        if ftype in ("sint32", "sint64"):
            value = raw if isinstance(raw, int) else 0
            return (value >> 1) ^ -(value & 1)
        if ftype == "bool":
            return bool(raw)
        # packed repeated 数字：整块解成列表
        if spec.get("label") == "repeated" and wire == WIRE_LENGTH and ftype in VARINT_TYPES:
            values = []
            j = 0
            while j < len(raw):
                v, j = self._read_varint(raw, j)
                values.append(self._fix_signed(ftype, v))
            return values
        value = raw if isinstance(raw, int) else 0
        return self._fix_signed(ftype, value)

    @staticmethod
    def _fix_signed(ftype: str, value: int):
        if ftype in ("int32", "int64") and value >= 1 << 63:
            return value - (1 << 64)
        if ftype == "int32" and value >= 1 << 31:
            return value - (1 << 32)
        return value


def flatten_dict(node, parent: str = "", sep: str = "_") -> dict:
    items: dict = {}
    for key, value in (node or {}).items():
        new_key = f"{parent}{sep}{key}" if parent else key
        if isinstance(value, dict):
            items.update(flatten_dict(value, new_key, sep=sep))
        else:
            items[new_key] = value
    return items


def _maybe_base64(data: bytes) -> bytes:
    """EC 私有通道有时把整包再套一层 base64 文本。"""
    try:
        text = data.decode("ascii")
    except UnicodeDecodeError:
        return data
    stripped = "".join(text.split())
    if len(stripped) < 8 or len(stripped) % 4:
        return data
    if not re.fullmatch(r"[A-Za-z0-9+/]+={0,2}", stripped):
        return data
    try:
        decoded = base64.b64decode(stripped, validate=True)
        return decoded if decoded else data
    except Exception:
        return data


def decode_river3_payload(decoder: ProtoDecoder, raw: bytes) -> dict:
    """把睿3 的 MQTT 报文解成扁平字典：{字段名: 值}。"""
    if not decoder.ready or not raw:
        return {}
    payload = _maybe_base64(raw)
    try:
        header_msg = decoder.decode("River3HeaderMessage", payload)
    except Exception:
        return {}
    merged: dict = {}
    for header in header_msg.get("header") or []:
        if not isinstance(header, dict):
            continue
        pdata = header.get("pdata") or b""
        if not pdata:
            continue
        src = int(header.get("src", 0) or 0)
        enc_type = int(header.get("enc_type", 0) or 0)
        seq = int(header.get("seq", 0) or 0)
        if enc_type == 1 and src != 32:  # 固件对部分报文做了逐字节 XOR
            # 注意：seq 是 32 位整数，异或后必须只保留低 8 位
            pdata = bytes((byte ^ seq) & 0xFF for byte in pdata)
        cmd = (int(header.get("cmd_func", 0) or 0), int(header.get("cmd_id", 0) or 0))
        msg_name = RIVER3_CMD_MAP.get(cmd)
        if msg_name is None and cmd in RIVER3_BMS_HEARTBEAT:
            msg_name = "River3BMSHeartBeatReport"
        if msg_name is None:
            continue
        try:
            merged.update(flatten_dict(decoder.decode(msg_name, pdata)))
        except Exception:
            continue
    return merged


# 由官方 protobuf 定义生成的真实格式样本（明文显示报文 + XOR 混淆的运行报文），用于自检
RIVER3_SAMPLE_B64 = (
    "ClMKNx0AwJhDJQAAUkO1AwDAmEOYDAHQDAGVDwAAsELwD1e1EAAAsELwEGT4EAXIEQL4FgKFFwAATUMQIDAAQP4BSBVwAcoBDFI2NT"
    "VURVNUMDAwMQouChL/XpcWOhmnV2lp6WX/VTw8CBgQATABQP4BSBZwWsoBDFI2NTVURVNUMDAwMQ=="
)
RIVER3_SAMPLE_EXPECTED = {
    "bms_batt_soc": 88.0,
    "pow_get_ac_in": 305.5,
    "pow_in_sum_w": 305.5,
    "bms_chg_dsg_state": 2,
    "bms_dsg_rem_time": 87,
    "cms_max_chg_soc": 100,
    "plug_in_info_ac_charger_flag": 1,
    "flow_info_ac_out": 2,
    "plug_in_info_ac_in_vol": 224.3,
    "bms_batt_vol": 52.6,
    "device_sn": None,  # header 字段，不在扁平结果里校验
}


# --------------------------------------------------------------------------------------
# 指标提取（兼容新旧两代字段命名）
# --------------------------------------------------------------------------------------


class GridState(Enum):
    UNKNOWN = "unknown"

    def __bool__(self) -> bool:
        raise TypeError("UNKNOWN 市电状态必须显式判断，不能转成布尔值")


def grid_wire_value(state: bool | GridState) -> bool | None:
    """仅在旧 JSON/CSV 输出边界把 UNKNOWN 编码为 null/空值。"""
    return state if isinstance(state, bool) else None


def status_line(metrics: Metrics | None, grid: bool | GridState, *,
                ts: float, source: str, fresh: bool) -> str:
    """版本 1 的当前状态协议；不包含历史或诊断原始数据。"""
    return json.dumps({
        "type": "river3_status",
        "version": 1,
        "ts": ts,
        "source": {"ble": "ble", "app": "cloud", "public": "cloud",
                   "cloud": "cloud", "local": "local", "heartbeat": "local"}[source],
        "grid": "online" if grid is True else "offline" if grid is False else "unknown",
        "fresh": fresh,
        "soc": metrics.soc if metrics is not None else None,
        "out_w": metrics.out_w if metrics is not None else None,
        "in_w": (metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w)
                if metrics is not None else None,
    }, allow_nan=False, separators=(",", ":"))


def emit_status_line(line: str) -> None:
    """输出协议行；管道关闭不能中断监控。"""
    with _OUTPUT_LOCK:
        try:
            print(line, flush=True)
        except (OSError, ValueError):
            pass


@dataclasses.dataclass
class Metrics:
    soc: float | None = None
    ac_in_vol: float | None = None
    ac_in_w: float | None = None
    in_sum_w: float | None = None
    pv_w: float | None = None
    chg_state: int | None = None  # 0 空闲 / 1 放电 / 2 充电
    remain_min: float | None = None
    ac_line: bool | None = None  # 本机 UPS 直读：市电是否在线
    max_chg_soc: float | None = None  # 充电上限（用于识别「高于上限时带市电放电」的特殊状态）
    out_w: float | None = None  # 当前输出功率（用来估算还能撑多久）
    min_dsg_soc: float | None = None  # 放电下限
    used_keys: dict = dataclasses.field(default_factory=dict)
    raw: dict = dataclasses.field(default_factory=dict)

    def grid_on(self, rule: str, ac_vol_threshold: float, ac_power_threshold: float) -> bool | GridState:
        """判断市电是否正常。UNKNOWN 表示缺少信息或 auto 无法排除停电。

        优先级（原因见 README 第 6 节）：
          1. 本机 USB-UPS 直读；
          2. 交流输入功率 + 充放电状态（睿3 固件里这两个字段总是带值，最可信）；
          3. 交流输入电压（部分固件根本不刷新，可能残留旧值，只作兜底）；
          4. 仅充放电状态；
          5. 输入总功率。
        """
        if self.ac_line is not None:  # 本机 USB-UPS 直读最可靠，优先
            return bool(self.ac_line)
        if rule == "ac_vol":
            return self.ac_in_vol >= ac_vol_threshold if self.ac_in_vol is not None else GridState.UNKNOWN

        power_known = self.ac_in_w is not None or self.in_sum_w is not None
        power = self.ac_in_w if self.ac_in_w is not None else self.in_sum_w

        # 高于充电上限时可能带市电放电，但同样的指标也可能来自真正的停电。
        above_ceiling = (
            self.soc is not None and self.max_chg_soc is not None and self.soc > self.max_chg_soc + 1
        )

        if rule in ("auto", "ac_power") and power is not None and self.chg_state is not None:
            if power > ac_power_threshold:
                return True
            if self.chg_state == 1:  # 正在放电且没有输入功率
                if above_ceiling:
                    # 显式功率规则保留旧判定；auto 缺少可靠市电信号时不猜测。
                    return GridState.UNKNOWN if rule == "auto" else True
                return False
            return True  # 空闲 / 充电 → 市电在
        if rule == "ac_power" and power is not None:
            return power > ac_power_threshold
        if rule in ("auto", "ac_vol") and self.ac_in_vol is not None and not power_known:
            return self.ac_in_vol >= ac_vol_threshold
        if rule in ("auto", "chg_state") and self.chg_state is not None:
            return self.chg_state != 1
        if rule == "auto" and self.ac_in_vol is not None:
            return self.ac_in_vol >= ac_vol_threshold
        if rule == "auto" and power is not None:
            return power > ac_power_threshold
        return GridState.UNKNOWN


# 有序候选：前面的优先（同一指标有多个字段时，优先取语义最准确的）
KEY_CANDIDATES: dict[str, list[str]] = {
    "soc": [
        r"^local_battery_percent$",
        r"^f32_show_soc$",
        r"^bms_batt_soc$",
        r"^cms_batt_soc$",
        r"^bms_bmsStatus\.soc$",
        r"^pd\.soc$",
        r"^ems_batt_soc$",
        r"^act_soc$",
        r"^soc$",
        r"batt_soc$",
        r"(^|\.)soc$",
    ],
    "ac_in_vol": [
        r"^plug_in_info_ac_in_vol$",
        r"^inv\.acInVol$",
        r"^ac_in_vol$",
        r"ac_in_vol",
        r"acInVol",
        r"ac_input_vol",
    ],
    "ac_in_w": [
        r"^pow_get_ac_in$",
        r"^inv\.inputWatts$",
        r"^ac_in_w$",
        r"ac_in_watt",
        r"acInWatts",
        r"^inv\.acInWatts$",
    ],
    "in_sum_w": [r"^pow_in_sum_w$", r"^pd\.wattsInSum$", r"^watts_in_sum$", r"^inv\.inputWatts$", r"in_sum_w"],
    "pv_w": [r"^pow_get_pv$", r"^mppt\.inWatts$", r"^pv_in_w$", r"^mppt\.pvInWatts$", r"pv.*watt"],
    "chg_state": [r"^bms_chg_dsg_state$", r"^pd\.chgDsgState$", r"^bms_emsStatus\.chgState$", r"chg_dsg_state", r"chgDsgState"],
    "remain_min": [r"^bms_dsg_rem_time$", r"^pd\.remainTime$", r"^cms_dsg_rem_time$", r"dsg_rem_time", r"remainTime"],
    "out_w": [r"^pow_out_sum_w$", r"^pd\.wattsOutSum$", r"^pow_get_ac_out$", r"^inv\.outputWatts$", r"outputWatts"],
    "min_dsg_soc": [r"^cms_min_dsg_soc$", r"^ems\.minDsgSoc$", r"min_dsg_soc"],
    "local_battery_minutes": [r"^local_battery_minutes$"],
    "local_ac_line": [r"^local_ac_line$"],
    "max_chg_soc": [r"^cms_max_chg_soc$", r"^ems\.maxChargeSoc$", r"max_chg_soc"],
}


def extract_metrics(raw: dict) -> Metrics:
    m = Metrics(raw=dict(raw))

    def pick(field: str):
        # 带 msg32_2_1_ 这类嵌套前缀的键优先级最低，避免盖掉顶层同名字段
        keys = sorted(
            (k for k in raw if isinstance(k, str)),
            key=lambda k: (1 if re.match(r"^msg\d+_\d+", k) else 0, len(k)),
        )
        for pattern in KEY_CANDIDATES[field]:
            for real_key in keys:
                if re.search(pattern, real_key, re.IGNORECASE):
                    value = raw[real_key]
                    if isinstance(value, bool) or value is None:
                        continue
                    try:
                        value = float(value)
                    except (TypeError, ValueError, OverflowError):
                        continue
                    if not math.isfinite(value):
                        continue
                    # 已支持的 SOC 和充放电限值字段使用百分比，不能按数值大小猜单位。
                    if field in ("soc", "max_chg_soc", "min_dsg_soc") and not 0 <= value <= 100:
                        continue
                    if field == "chg_state" and value not in (0, 1, 2):
                        continue
                    if field == "local_ac_line" and value not in (0, 1):
                        continue
                    if field in ("ac_in_vol", "ac_in_w", "in_sum_w", "pv_w", "remain_min", "local_battery_minutes") and value < 0:
                        continue
                    return real_key, value
        return None, None

    for field in (
        "soc",
        "ac_in_vol",
        "ac_in_w",
        "in_sum_w",
        "pv_w",
        "remain_min",
        "max_chg_soc",
        "out_w",
        "min_dsg_soc",
    ):
        key, value = pick(field)
        if key is not None:
            setattr(m, field, value)
            m.used_keys[field] = key

    key, value = pick("chg_state")
    if key is not None:
        m.chg_state = int(value)
        m.used_keys["chg_state"] = key

    if m.out_w is not None and m.out_w < 0:  # 部分固件把交流输出记为负数
        m.out_w = abs(m.out_w)

    key, value = pick("local_ac_line")
    if key is not None:
        m.ac_line = bool(int(value))
        m.used_keys["ac_line"] = key
    key, value = pick("local_battery_minutes")
    if key is not None and value > 0:
        m.remain_min = float(value)
        m.used_keys["remain_min"] = key

    # 部分固件把剩余时间给成小时，>600 分钟基本可以确定单位异常，做一次兜底纠正
    if (
        m.remain_min is not None
        and m.used_keys.get("remain_min") != "local_battery_minutes"
        and m.remain_min > 600
        and m.remain_min <= 2400
    ):
        m.remain_min = m.remain_min / 60.0
    return m


def estimate_runtime_minutes(metrics: Metrics, capacity_wh: float, fallback_floor: float = 5.0) -> float | None:
    """按「剩余电量 × 容量 ÷ 当前负载」估算还能撑多久。

    设备自己上报的剩余时间字段单位不可靠（同一台机器上充电/放电两个字段差一个数量级），
    所以告警里优先用这个自算值，只在负载太小、算不出时才回退到设备值。
    """
    load = metrics.out_w if metrics.out_w else (metrics.ac_in_w or 0.0)
    if metrics.soc is None or capacity_wh <= 0 or not load or load < 5:
        return None
    floor = metrics.min_dsg_soc if metrics.min_dsg_soc is not None else fallback_floor
    usable_soc = max(0.0, float(metrics.soc) - float(floor))
    return capacity_wh * usable_soc / 100.0 / float(load) * 60.0


# --------------------------------------------------------------------------------------
# 判断状态机
# --------------------------------------------------------------------------------------


@dataclasses.dataclass
class Notice:
    kind: str  # outage | low_battery | recovery | device_offline | startup
    title: str = ""
    body: str = ""
    urgent: bool = False


class SafetyGuard:
    """低电量自动安全关机：新鲜采样明确停电时执行带倒计时的关机，并报告结果。

    默认关闭。开启后只在「停电中且电量跌破阈值」时触发一次，
    执行的是系统自带关机命令（`shutdown /s /t 60`），期间随时可用
    `py -3 ecoflow_monitor.py cancel-shutdown`（或 `shutdown /a`）取消。
    """

    def __init__(self, cfg: Config, log: Logger):
        self.cfg = cfg
        self.log = log
        self.enabled = bool(cfg.get("safety.auto_shutdown", False))
        self.threshold = float(cfg.get("safety.shutdown_at_soc", 10))
        self.only_on_outage = bool(cfg.get("safety.only_on_outage", True))
        self.grace = max(10, int(cfg.get("safety.grace_seconds", 60)))
        self.triggered = False

    def check(self, metrics: Metrics, grid_on: bool | GridState, *, fresh: bool = True) -> Notice | None:
        if not fresh or not self.enabled or self.triggered or metrics.soc is None:
            return None
        if grid_on is GridState.UNKNOWN:
            return None
        observed = metrics.grid_on(
            str(self.cfg.get("monitor.grid_rule", "auto")).lower(),
            float(self.cfg.get("monitor.ac_vol_threshold", 100)),
            float(self.cfg.get("monitor.ac_power_threshold", 5)),
        )
        if observed is not False:  # 新鲜采样必须明确停电，不能沿用上次确认的停电状态
            return None
        if self.only_on_outage and grid_on is not False:
            return None
        if float(metrics.soc) > self.threshold:
            return None

        command = ""
        try:
            template = str(self.cfg.get("safety.command", "") or "")
            command = template.format(seconds=self.grace) if template else (
                f'shutdown /s /t {self.grace} /c "RIVER 3 battery low ({metrics.soc:.0f}%)"'
            )
            self.triggered = True  # 执行期间抑制重复调用，只有执行成功才保持锁定。
            ok, info = self._run(command)
        except Exception as exc:
            ok, info = False, f"{type(exc).__name__}: {exc}"
        self.triggered = bool(ok)
        state = "已执行" if ok else f"执行失败（{info}）"
        self.log(f"低电量安全关机：{state} → {command}", "WARN" if ok else "ERROR")
        if not ok:
            return Notice(
                "shutdown", "⏻ 低电量安全关机执行失败",
                f"{script_name()}\n剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
                f"关机命令执行失败：{info}\n未确认关机倒计时已启动。下一份新鲜停电采样会重新检查。",
                urgent=True,
            )

        body = (
            f"{script_name()}\n"
            f"剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
            f"已发出关机命令：{command}\n"
            f"倒计时：{self.grace} 秒\n"
            f"想取消：在电脑上执行 py -3 ecoflow_monitor.py cancel-shutdown（或 shutdown /a）\n"
            f"提示：这样可以让电脑在电池耗尽前干净关机，避免硬断电丢数据。"
        )
        return Notice("shutdown", f"⏻ 电量低，{self.grace} 秒后自动关机", body, urgent=True)

    def _run(self, command: str) -> tuple[bool, str]:
        try:
            proc = subprocess.run(command, shell=True, capture_output=True, text=True,
                                  timeout=20, creationflags=CREATE_NO_WINDOW)
            if proc.returncode == 0:
                return True, "ok"
            return False, (proc.stderr or proc.stdout or "").strip()[:120]
        except Exception as exc:
            return False, str(exc)


def cancel_shutdown(log: Logger) -> int:
    """取消 Windows 的关机倒计时（`shutdown /a`）。"""
    try:
        proc = subprocess.run("shutdown /a", shell=True, capture_output=True, text=True, timeout=15,
                              creationflags=CREATE_NO_WINDOW)
        out = (proc.stdout or proc.stderr or "").strip()
        if proc.returncode == 0:
            log(f"已取消关机倒计时（{out or 'OK'}）")
            return 0
        log(f"取消失败：{out or proc.returncode}", "WARN")
        return 1
    except Exception as exc:
        log(f"取消失败：{exc}", "ERROR")
        return 1


class Machine:
    """输入采样值，输出需要发送的通知（带防抖、去重、重复提醒）。"""

    def __init__(self, cfg: Config, log: Logger):
        self.cfg = cfg
        self.log = log
        self.grid_on: bool | GridState = GridState.UNKNOWN  # 已确认的状态
        self.pending: int = 0  # 连续相反采样的次数
        self.pending_value: bool | GridState = GridState.UNKNOWN
        self.outage_started_at: float | None = None
        self.last_outage_reminder: float = 0.0
        self.notified_thresholds: set[float] = set()
        self.last_low_reminder: float = 0.0
        self.low_reminder_level: float | None = None
        self.offline_streak: int = 0
        self.offline_alerted: bool = False
        self._floor_warned = False
        self.device_floor: float | None = None
        self.outage_start_soc: float | None = None
        self.outage_samples: list[tuple[float, float | None]] = []
        self.device_name: str = "睿3"

    # -- 门槛参数 ----------------------------------------------------------
    @property
    def confirm_samples(self) -> int:
        return max(1, int(self.cfg.get("monitor.confirm_samples", 2)))

    @property
    def thresholds(self) -> list[float]:
        vals = [float(x) for x in self.cfg.get("monitor.low_battery_thresholds", [50, 30, 20, 10])]
        return sorted({v for v in vals if v > 0}, reverse=True)

    def effective_thresholds(self) -> list[float]:
        """实际用于告警的档位。

        低于设备放电下限的档位没有意义（设备会在下限处直接切断输出），
        所以当下限已知且不低于最低档时，自动补一个「下限 + 5%」的档，保证断电前一定提醒得到。
        """
        vals = self.thresholds
        floor = self.device_floor
        if (
            self.cfg.get("monitor.auto_safe_threshold", True)
            and floor is not None
            and vals
            and min(vals) <= floor
        ):
            safe = min(95.0, float(floor) + 5.0)
            if safe not in vals:
                vals = sorted(set(vals) | {safe}, reverse=True)
        return vals

    def in_quiet_hours(self, ts: float) -> bool:
        spec = str(self.cfg.get("monitor.quiet_hours", "") or "").strip()
        if not spec or "-" not in spec:
            return False
        try:
            start_s, end_s = spec.split("-", 1)
            sh, sm = [int(x) for x in start_s.strip().split(":")]
            eh, em = [int(x) for x in end_s.strip().split(":")]
        except ValueError:
            return False
        t = datetime.fromtimestamp(ts)
        cur = t.hour * 60 + t.minute
        start, end = sh * 60 + sm, eh * 60 + em
        if start <= end:
            return start <= cur < end
        return cur >= start or cur < end  # 跨零点

    # -- 主入口 ------------------------------------------------------------
    def feed(self, metrics: Metrics | None, ts: float | None = None, *, fresh: bool = True) -> list[Notice]:
        ts = time.time() if ts is None else ts
        if metrics is None:
            return self._feed_failure(ts)
        self.offline_streak = 0
        self.offline_alerted = False

        observed = metrics.grid_on(
            str(self.cfg.get("monitor.grid_rule", "auto")).lower(),
            float(self.cfg.get("monitor.ac_vol_threshold", 100)),
            float(self.cfg.get("monitor.ac_power_threshold", 5)),
        )
        if observed is GridState.UNKNOWN:
            self._reset_pending()
            if self.grid_on is GridState.UNKNOWN:
                self._no_field_warned = True  # 刚启动时数据还没到齐，属正常
            elif not getattr(self, "_no_field_warned", False):
                self.log("当前采样不足以确认市电状态，保留已确认状态", "WARN")
                self._no_field_warned = True
            return []
        self._no_field_warned = False
        if not fresh:
            return []

        notices: list[Notice] = []
        if self.grid_on is GridState.UNKNOWN:  # 首次明确采样：只记录状态，不推送
            self.grid_on = observed
            self.log(
                f"初始状态：市电{'正常' if observed else '中断'}（电量 {self._soc_text(metrics)}）"
            )
        elif observed != self.grid_on:
            if observed == self.pending_value:
                self.pending += 1
            else:
                self.pending_value = observed
                self.pending = 1
            if self.pending >= self.confirm_samples:
                self.grid_on = observed
                self.pending = 0
                self.pending_value = GridState.UNKNOWN
                notices.extend(self._on_transition(observed, metrics, ts))
        else:
            self.pending = 0
            self.pending_value = GridState.UNKNOWN

        notices.extend(self._check_low_battery(metrics, ts))
        notices.extend(self._check_outage_reminder(metrics, ts))
        self._check_floor_advice(metrics)
        if self.grid_on is False:  # 记录停电期间的负载，用于恢复时的耗电小结
            self.outage_samples.append((ts, metrics.out_w or metrics.ac_in_w))
            if len(self.outage_samples) > 2000:
                del self.outage_samples[:1000]
        return notices

    def _check_floor_advice(self, metrics: Metrics) -> None:
        """设备放电下限不低于最低告警档时，说明一次（否则可能还没提醒就断电了）。

        这是「配置建议」，不是故障：每次启动最多说一条 INFO，避免被误读成告警。
        """
        if metrics.min_dsg_soc is not None:
            self.device_floor = float(metrics.min_dsg_soc)
        if self._floor_warned or self.device_floor is None:
            return
        thresholds = self.thresholds
        if not thresholds:
            return
        floor = self.device_floor
        lowest = min(thresholds)
        if lowest <= floor:
            suggest = int(floor) + 5
            self.log(
                f"配置说明：设备放电下限是 {floor:g}%，而最低告警档设成了 {lowest:g}% —— "
                f"设备触及下限会直接切断输出，该档位来不及提醒。"
                f"已自动按 {suggest}% 作为最低档（想关掉自动修正：config.toml 里设 "
                f"auto_safe_threshold = false）；也可以直接把最低档改成 {suggest}%。",
                "INFO",
            )
            self.log(f"当前实际生效的告警档位：{self.effective_thresholds()}")
        self._floor_warned = True

    # -- 状态切换 ----------------------------------------------------------
    def _on_transition(self, grid_on: bool, metrics: Metrics, ts: float) -> list[Notice]:
        if not grid_on:
            self.outage_started_at = ts
            self.outage_start_soc = metrics.soc
            self.outage_samples = []
            self.last_outage_reminder = ts
            self.log(f"检测到停电：市电中断，已切换电池供电（电量 {self._soc_text(metrics)}）", "WARN")
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"剩余电量：{self._soc_text(metrics)}\n"
                f"预计可支撑：{self._runtime_text(metrics)}\n"
                f"{self._load_text(metrics)}"
                f"台式机仍在供电，请尽快保存工作、必要时关机。"
            )
            return [Notice("outage", "⚠️ 停电：睿3 已切换到电池供电", body, urgent=True)]

        duration = ""
        summary_lines = []
        if self.outage_started_at:
            seconds = max(0, int(ts - self.outage_started_at))
            duration = f"停电时长：{fmt_duration(seconds)}　"
            used_wh = self._outage_energy_wh()
            if used_wh is not None:
                summary_lines.append(f"本次耗电：约 {used_wh:.0f} Wh")
            if self.outage_start_soc is not None and metrics.soc is not None:
                drop = self.outage_start_soc - metrics.soc
                if drop > 0:
                    summary_lines.append(f"电量变化：{self.outage_start_soc:.0f}% → {metrics.soc:.0f}%（-{drop:.0f}%）")
            self.outage_started_at = None
            self.outage_start_soc = None
        self.log("市电已恢复", "WARN")
        self.notified_thresholds.clear()
        if not self.cfg.get("monitor.notify_recovery", True):
            return []
        extra = ("\n" + "\n".join(summary_lines)) if summary_lines else ""
        body = (
            f"{script_name()}\n时间：{now_str(ts)}\n{duration}\n"
            f"当前电量：{self._soc_text(metrics)}{extra}"
        )
        return [Notice("recovery", "✅ 市电已恢复（睿3 回到充电状态）", body)]

    def _outage_energy_wh(self) -> float | None:
        """按停电期间的采样估算耗电量（Wh）。"""
        samples = getattr(self, "outage_samples", None)
        if not samples or len(samples) < 2:
            return None
        total = 0.0
        for (t0, w0), (t1, _w1) in zip(samples, samples[1:]):
            if w0 is None:
                continue
            total += float(w0) * max(0.0, t1 - t0) / 3600.0
        return total if total > 0 else None

    @staticmethod
    def _load_text(metrics: Metrics) -> str:
        """停电通知里补充当前负载/温度/健康度（有就填）。"""
        out_w = metrics.out_w or metrics.ac_in_w
        parts = []
        if out_w:
            parts.append(f"当前负载：{out_w:.0f} W")
        raw = metrics.raw or {}
        temp = next((raw[k] for k in ("bms_max_cell_temp", "temperature", "inv_temperature", "cell_temp")
                     if isinstance(raw.get(k), (int, float))), None)
        if temp:
            parts.append(f"电芯温度：{float(temp):.0f}℃")
        soh = next((raw[k] for k in ("cms_batt_soh", "bms_batt_soh", "soh", "real_soh")
                    if isinstance(raw.get(k), (int, float))), None)
        if soh:
            parts.append(f"健康度：{float(soh):.0f}%")
        return ("　".join(parts) + "\n") if parts else ""

    # -- 低电量 ------------------------------------------------------------
    def _check_low_battery(self, metrics: Metrics, ts: float) -> list[Notice]:
        if metrics.soc is None:
            return []
        soc = float(metrics.soc)
        hysteresis = float(self.cfg.get("monitor.low_battery_hysteresis", 3))
        # 电量回升后重置已提醒门槛
        self.notified_thresholds = {t for t in self.notified_thresholds if soc < t + hysteresis}

        if self.cfg.get("monitor.low_battery_only_on_outage", True) and self.grid_on is not False:
            return []

        for threshold in self.effective_thresholds():
            if soc > threshold or threshold in self.notified_thresholds:
                continue
            self.notified_thresholds.add(threshold)
            self.low_reminder_level = threshold
            self.last_low_reminder = ts
            label = "🔴 电量严重不足" if threshold <= 10 else "🔋 电量不足"
            title = f"{label}：睿3 剩余 {soc:.0f}%（阈值 {threshold:g}%）"
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"{'仍处于停电状态' if self.grid_on is False else '市电正常'}\n"
                f"剩余电量：{soc:.0f}%\n"
                f"预计可支撑：{self._runtime_text(metrics)}\n"
                f"建议立即保存工作并让台式机正常关机，避免电池耗尽突然断电。"
            )
            return [Notice("low_battery", title, body, urgent=threshold <= 20)]
        return []

    def _check_outage_reminder(self, metrics: Metrics, ts: float) -> list[Notice]:
        if self.grid_on is not False:
            return []
        notices: list[Notice] = []

        repeat = float(self.cfg.get("monitor.repeat_outage_minutes", 30) or 0)
        if repeat > 0 and self.last_outage_reminder and ts - self.last_outage_reminder >= repeat * 60:
            self.last_outage_reminder = ts
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"停电已持续：{fmt_duration(ts - (self.outage_started_at or ts))}\n"
                f"剩余电量：{self._soc_text(metrics)}\n"
                f"预计可支撑：{self._runtime_text(metrics)}"
            )
            notices.append(Notice("outage", "⏳ 停电仍在持续", body))

        repeat_low = float(self.cfg.get("monitor.repeat_low_battery_minutes", 10) or 0)
        if (
            repeat_low > 0
            and self.low_reminder_level is not None
            and metrics.soc is not None
            and float(metrics.soc) <= self.low_reminder_level
            and ts - self.last_low_reminder >= repeat_low * 60
        ):
            self.last_low_reminder = ts
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"剩余电量：{self._soc_text(metrics)}\n"
                f"预计可支撑：{self._runtime_text(metrics)}"
            )
            notices.append(Notice("low_battery", "🔋 睿3 电量仍然偏低", body, urgent=True))
        return notices

    # -- 取数失败 ----------------------------------------------------------
    def _reset_pending(self) -> None:
        self.pending = 0
        self.pending_value = GridState.UNKNOWN

    def _feed_failure(self, ts: float) -> list[Notice]:
        self._reset_pending()
        self.offline_streak += 1
        limit = int(self.cfg.get("monitor.notify_device_offline_after", 5) or 0)
        if limit <= 0 or self.offline_streak < limit or self.offline_alerted:
            return []
        self.offline_alerted = True
        body = (
            f"{script_name()}\n"
            f"时间：{now_str(ts)}\n"
            f"已连续 {self.offline_streak} 次读取不到睿3 数据，可能原因：\n"
            f"· 睿3 关机或 Wi-Fi 掉线\n"
            f"· EcoFlow 云端接口异常 / 限频\n"
            f"· 本机网络中断\n"
            f"（此提醒不会重复发送，恢复取数后自动复位）"
        )
        return [Notice("device_offline", "❗ 睿3 数据读取失败", body)]

    # -- 安静时段过滤 ------------------------------------------------------
    def filter_quiet(self, notices: list[Notice], metrics: Metrics | None, ts: float) -> list[Notice]:
        if not self.in_quiet_hours(ts):
            return notices
        min_soc = float(self.cfg.get("monitor.quiet_hours_min_soc", 10))
        kept: list[Notice] = []
        for n in notices:
            if n.kind == "outage" and "停电" in n.title:
                kept.append(n)
            elif n.kind in ("low_battery", "device_offline") and metrics is not None and metrics.soc is not None and metrics.soc <= min_soc:
                kept.append(n)
        return kept

    @staticmethod
    def _soc_text(metrics: Metrics) -> str:
        return "未知" if metrics.soc is None else f"{metrics.soc:.0f}%"

    def _runtime_text(self, metrics: Metrics) -> str:
        estimate = estimate_runtime_minutes(
            metrics,
            float(self.cfg.get("monitor.capacity_wh", 245)),
        )
        if estimate is not None:
            return f"{fmt_minutes(estimate)}（按当前负载 {metrics.out_w or metrics.ac_in_w:.0f} W 估算）"
        if metrics.remain_min:
            return f"{fmt_minutes(metrics.remain_min)}（设备上报）"
        return "未知（负载太低，设备没有给出估算）"


def script_name() -> str:
    return f"睿3 供电监控 · {datetime.now().strftime('%m-%d %H:%M:%S')}"


# --------------------------------------------------------------------------------------
# 推送渠道
# --------------------------------------------------------------------------------------


def http_post_json(url: str, payload: dict, timeout: int = 15, headers: dict | None = None) -> tuple[bool, str]:
    data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    hdr = {"Content-Type": "application/json; charset=utf-8", "User-Agent": f"ecoflow-monitor/{VERSION}"}
    hdr.update(headers or {})
    req = urllib.request.Request(url, data=data, headers=hdr, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8", "replace")
        if not 200 <= resp.status < 300:
            return False, f"REJECTED: HTTP {resp.status}"
        return True, body
    except urllib.error.HTTPError as exc:
        exc.close()
        return False, f"REJECTED: HTTP {exc.code}"
    except Exception as exc:
        return False, f"UNKNOWN: 网络请求结果未确认（{type(exc).__name__}）"


def http_post_form(url: str, fields: dict, timeout: int = 15) -> tuple[bool, str]:
    data = urllib.parse.urlencode(fields).encode("utf-8")
    req = urllib.request.Request(
        url, data=data, headers={"Content-Type": "application/x-www-form-urlencoded"}, method="POST"
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8", "replace")
        if not 200 <= resp.status < 300:
            return False, f"REJECTED: HTTP {resp.status}"
        return True, body
    except urllib.error.HTTPError as exc:
        exc.close()
        return False, f"REJECTED: HTTP {exc.code}"
    except Exception as exc:
        return False, f"UNKNOWN: 网络请求结果未确认（{type(exc).__name__}）"


def notification_result(channel: str, body: str) -> tuple[bool, str]:
    """确认接口受理结果；保持现有 (bool, str) 渠道接口，不宣称最终送达。"""
    accepted = (True, "ACCEPTED: 服务端已受理，最终送达未确认")
    generic = (True, "ACCEPTED: HTTP 已受理，业务结果未确认")
    if not body.strip():
        return generic if channel == "webhook" else (False, "UNKNOWN: 响应为空")
    def invalid_constant(value):
        raise ValueError("非法 JSON 常量")

    try:
        response = json.loads(body, parse_constant=invalid_constant)
    except (ValueError, TypeError):
        return False, "UNKNOWN: 响应不是合法 JSON"
    if not isinstance(response, dict):
        return False, "UNKNOWN: 响应不是 JSON 对象"

    # 明确拒绝优先，不能被同一响应里的成功字段覆盖。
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
            value = response[key]
            if type(value) is int:
                if value != 0:
                    return False, f"REJECTED: {key}={value}"
            else:
                malformed = True
    if malformed:
        return False, "UNKNOWN: 业务结果字段格式异常"

    if channel == "webhook":
        if "code" in response:
            value = response["code"]
            if type(value) is not int:
                return False, "UNKNOWN: code 格式异常"
            if value != 0 and not 200 <= value < 300:
                return False, f"REJECTED: code={value}"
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
        if (response.get("event") == "message" and isinstance(response.get("id"), str)
                and response["id"] and isinstance(response.get("topic"), str) and response["topic"]):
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


TOAST_PS = r"""
$ErrorActionPreference = 'Stop'
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime]
$template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$nodes = $template.GetElementsByTagName('text')
[void]$nodes.Item(0).AppendChild($template.CreateTextNode($env:ECOF_MON_TITLE))
[void]$nodes.Item(1).AppendChild($template.CreateTextNode($env:ECOF_MON_BODY))
$toast = [Windows.UI.Notifications.ToastNotification]::new($template)
$aumid = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
try {
    [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($aumid).Show($toast)
} catch {
    [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier().Show($toast)
}
"""


def windows_toast(title: str, body: str) -> tuple[bool, str]:
    import os

    env = dict(os.environ)
    env["ECOF_MON_TITLE"] = title
    env["ECOF_MON_BODY"] = body
    encoded = base64.b64encode(TOAST_PS.encode("utf-16-le")).decode("ascii")
    try:
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", encoded],
            capture_output=True,
            timeout=25,
            env=env,
        )
        if proc.returncode == 0:
            return True, "ok"
        return False, proc.stderr.decode("utf-8", "replace")[:200]
    except Exception as exc:
        return False, str(exc)


class Pusher:
    def __init__(self, cfg: Config, log: Logger):
        self.cfg = cfg
        self.log = log
        self._delivery_stop: threading.Event | None = None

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
        return "ok" if ok else "失败: " + info

    def _send_one(self, channel: str, notice: Notice) -> tuple[bool, str]:
        def post_json(*args, **kwargs):
            ok, info = http_post_json(*args, **kwargs)
            return notification_result(channel, info) if ok else (ok, info)

        def post_form(*args, **kwargs):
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
                return post_form(
                    f"https://sctapi.ftqq.com/{key}.send", {"title": title, "desp": body}
                )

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
                # 用 ntfy 的 JSON 发布接口，中文标题才不会踩 HTTP 头编码的坑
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

            if channel == "windows_toast":
                return windows_toast(title, body)

            return False, f"未知渠道 {channel}"
        except Exception as exc:  # 单渠道异常不影响其它渠道
            return False, str(exc)

    # -- 邮件推送 ----------------------------------------------------------
    def _send_smtp(self, title: str, body: str) -> tuple[bool, str]:
        """用 SMTP 发一封邮件（标准库实现，支持 SSL / STARTTLS）。"""
        import smtplib
        from email.message import EmailMessage

        host = str(self.cfg.get("push.smtp.host", "") or "").strip()
        port = int(self.cfg.get("push.smtp.port", 465) or 465)
        security = str(self.cfg.get("push.smtp.security", "ssl") or "ssl").lower()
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
                server = smtplib.SMTP_SSL(host, port, timeout=25)
            else:
                server = smtplib.SMTP(host, port, timeout=25)
                if security == "starttls":
                    server.starttls()
            with server:
                if username:
                    server.login(username, password)
                refused = server.send_message(msg)
                if refused:
                    return False, "REJECTED: SMTP 未接受全部收件人"
        except smtplib.SMTPAuthenticationError as exc:
            return False, (
                f"认证失败（{exc.smtp_code}）：国内邮箱通常要用「授权码」而不是登录密码；"
                f"QQ/163 需先在网页版邮箱里开启 SMTP 服务并生成授权码"
            )
        except Exception as exc:
            return False, f"{type(exc).__name__}: {exc}"
        return True, "ACCEPTED: SMTP 已受理，最终送达未确认"


class NotificationDispatcher:
    """仅用于常驻监控：有界待发送队列和单一工作线程。"""
    def __init__(self, pusher: Pusher, *, capacity: int = 64, max_attempts: int = 3, retry_delay: float = 5):
        self.pusher = pusher
        self.log = pusher.log
        self.capacity = max(1, capacity)
        self.max_attempts = max(1, max_attempts)
        self.retry_delay = max(0, retry_delay)
        self._condition = threading.Condition()
        self._queue: list[tuple] = []
        self._active: dict[tuple, dict] = {}
        self._serial = 0
        self._closing = False
        self._abort = threading.Event()
        self._thread: threading.Thread | None = None
        self.pusher._delivery_stop = self._abort

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, traceback):
        self.close()

    def _enqueue(self, job: dict, delay: float = 0) -> None:
        self._serial += 1
        heapq.heappush(self._queue, (time.monotonic() + delay, self._serial, job))
        self._condition.notify_all()

    def _cancel_obsolete(self, notice: Notice, scope: str) -> None:
        obsolete = {"outage", "low_battery"} if notice.kind == "recovery" else (
            {"recovery"} if notice.kind == "outage" else set())
        for job in self._active.values():
            if job["scope"] == scope and job["notice"].kind in obsolete:
                job["cancel_retry"] = True
        kept = []
        for item in self._queue:
            job = item[2]
            if job["attempt"] > 1 and job["cancel_retry"]:
                self._active.pop(job["key"], None)
                self.log(f"取消已过时的通知重试：{job['notice'].title}")
            else:
                kept.append(item)
        self._queue = kept
        heapq.heapify(self._queue)

    def submit(self, notice: Notice, *, scope: str = "") -> bool:
        snapshot = dataclasses.replace(notice)
        key = (scope, snapshot.kind, snapshot.title, snapshot.body, snapshot.urgent)
        with self._condition:
            if self._closing:
                self.log(f"通知未入队（正在停止）：{snapshot.title}", "WARN")
                return False
            if key in self._active:
                return True  # 仅合并尚未完成的同一通知，不抑制下一次新事件。
            self._cancel_obsolete(snapshot, scope)
            if len(self._queue) >= self.capacity:
                self.log(f"通知未入队（队列已满）：{snapshot.title}", "WARN")
                return False
            job = dict(key=key, scope=scope, notice=snapshot, attempt=1, channels=None, cancel_retry=False)
            self._active[key] = job
            self._enqueue(job)
            if self._thread is None:
                self._thread = threading.Thread(target=self._run, name="river3-notify", daemon=True)
                try:
                    self._thread.start()
                except Exception as exc:
                    self._thread = None
                    self._queue.clear()
                    self._active.pop(key, None)
                    self.log(f"通知未入队（线程启动失败 {type(exc).__name__}）：{snapshot.title}", "WARN")
                    return False
        return True

    @staticmethod
    def _retryable(result: str) -> bool:
        # 业务拒绝和响应格式未知不盲目重发；网络异常/限流/5xx 允许有限重试。
        match = re.search(r"REJECTED: HTTP (\d+)", result)
        if match:
            status = int(match[1])
            return status == 429 or 500 <= status < 600
        if "UNKNOWN:" in result:
            return "网络请求结果未确认" in result
        return "REJECTED:" not in result and "未配置" not in result and "未知渠道" not in result

    def _deliver(self, job: dict) -> list[str]:
        if job["channels"] is None:
            results = self.pusher.send(job["notice"])
        else:
            results = {}
            for channel in job["channels"]:
                if self._abort.is_set():
                    break
                ok, info = self.pusher._send_one(channel, job["notice"])
                results[channel] = self.pusher._report_result(channel, job["notice"], ok, info)
        if not isinstance(results, dict):
            self.log(f"通知发送结果未知：{job['notice'].title}", "WARN")
            return []
        return [channel for channel, result in results.items()
                if isinstance(result, str) and result != "ok" and self._retryable(result)]

    def _run(self) -> None:
        while True:
            with self._condition:
                while not self._queue:
                    if self._closing:
                        return
                    self._condition.wait()
                delay = self._queue[0][0] - time.monotonic()
                if delay > 0 and not self._closing:
                    self._condition.wait(delay)
                    continue
                _, _, job = heapq.heappop(self._queue)
            try:
                pending = self._deliver(job)
            except Exception as exc:
                self.log(f"通知工作线程发送异常（{type(exc).__name__}）：{job['notice'].title}", "WARN")
                pending = list(job["channels"] or self.pusher.cfg.channels)
            with self._condition:
                if pending and not self._closing and not job["cancel_retry"]:
                    if job["attempt"] < self.max_attempts and len(self._queue) < self.capacity:
                        delay = self.retry_delay * (2 ** (job["attempt"] - 1))
                        job["attempt"] += 1
                        job["channels"] = pending
                        self._enqueue(job, delay)
                        self.log(f"通知将重试（第 {job['attempt']} 次，仅失败渠道 {pending}）：{job['notice'].title}", "WARN")
                        continue
                    reason = "重试次数已用尽" if job["attempt"] >= self.max_attempts else "重试队列已满"
                    self.log(f"通知停止重试（{reason}）：{job['notice'].title}", "WARN")
                self._active.pop(job["key"], None)
                self._condition.notify_all()

    def close(self, timeout: float = 5) -> None:
        with self._condition:
            self._closing = True
            # 退出时完成首次发送，不再等待或安排重试。
            for _, _, job in self._queue:
                if job["attempt"] > 1:
                    self._active.pop(job["key"], None)
                    self.log(f"停止期间取消通知重试：{job['notice'].title}", "WARN")
            self._queue = [item for item in self._queue if item[2]["attempt"] == 1]
            heapq.heapify(self._queue)
            self._condition.notify_all()
        if self._thread is not None:
            self._thread.join(max(0, timeout))
            if self._thread.is_alive():
                with self._condition:
                    self._abort.set()
                    dropped = len(self._queue)
                    for _, _, job in self._queue:
                        self._active.pop(job["key"], None)
                    self._queue.clear()
                    self._condition.notify_all()
                self.log(f"通知停止等待超时：丢弃 {dropped} 条排队通知；在途请求结束后线程退出", "WARN")


# --------------------------------------------------------------------------------------
# 状态持久化
# --------------------------------------------------------------------------------------


def load_state(cfg: Config) -> dict:
    rel = cfg.get("monitor.state_file", "state/monitor_state.json")
    if not rel:
        return {}
    p = cfg.path(str(rel))
    try:
        if p.exists():
            return json.loads(p.read_text(encoding="utf-8"))
    except Exception:
        pass
    return {}


def save_state(cfg: Config, data: dict) -> None:
    rel = cfg.get("monitor.state_file", "state/monitor_state.json")
    if not rel:
        return
    p = cfg.path(str(rel))
    try:
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    except Exception:
        pass


# --------------------------------------------------------------------------------------
# 本地 UPS 检查（如果睿3 以 USB-HID UPS 方式接在电脑上，则完全不需要云端）
# --------------------------------------------------------------------------------------


def local_power_status() -> dict:
    info: dict = {"available": False, "platform": sys.platform}
    if sys.platform != "win32":
        return info
    import ctypes

    class SYSTEM_POWER_STATUS(ctypes.Structure):
        _fields_ = [
            ("ACLineStatus", ctypes.c_byte),
            ("BatteryFlag", ctypes.c_byte),
            ("BatteryLifePercent", ctypes.c_byte),
            ("SystemStatusFlag", ctypes.c_byte),
            ("BatteryLifeTime", ctypes.c_ulong),
            ("BatteryFullLifeTime", ctypes.c_ulong),
        ]

    try:
        status = SYSTEM_POWER_STATUS()
        if ctypes.windll.kernel32.GetSystemPowerStatus(ctypes.byref(status)):
            ac_line = {0: "断开（电池供电）", 1: "接通"}.get(status.ACLineStatus, "未知")
            percent = status.BatteryLifePercent
            if percent in (255, -1) or percent < 0 or percent > 100:
                percent = None
            info.update(
                {
                    "available": True,
                    "ac_line": ac_line,
                    "battery_percent": percent,
                    "battery_minutes": None if status.BatteryLifeTime == 0xFFFFFFFF else status.BatteryLifeTime // 60,
                }
            )
    except Exception as exc:
        info["error"] = str(exc)
    return info


def local_battery_devices() -> list[str]:
    if sys.platform != "win32":
        return []
    try:
        proc = subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance -Namespace root/wmi -ClassName BatteryStatus -ErrorAction SilentlyContinue | "
                "ForEach-Object { \"$($_.InstanceName)|$($_.Charging)|$($_.PowerOnline)|$($_.EstimatedChargeRemaining)\" }; "
                "Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | ForEach-Object { \"$($_.Name)|$($_.BatteryStatus)|$($_.EstimatedChargeRemaining)\" }",
            ],
            capture_output=True,
            timeout=30,
        )
        out = proc.stdout.decode("utf-8", "replace").strip()
        return [line for line in out.splitlines() if line.strip()]
    except Exception:
        return []


# --------------------------------------------------------------------------------------
# 命令实现
# --------------------------------------------------------------------------------------


def require_credentials(cfg: Config) -> None:
    if not cfg.access_key or not cfg.secret_key:
        raise SystemExit(
            "还没有配置取数方式，请在 config.toml 的 [ecoflow] 段二选一：\n"
            "\n"
            "【推荐，中国大陆可用】用 EcoFlow App 账号：\n"
            "    source = \"app\"\n"
            "    app_email = \"你的 EcoFlow App 登录邮箱\"\n"
            "    app_password = \"密码\"\n"
            "    device_sn = \"睿3 的序列号\"（App 里：设备 → ⚙ → 设备信息 → SN）\n"
            "\n"
            "【仅限非中国大陆区域账号】开发者平台密钥：\n"
            "    在 https://developer.ecoflow.com 创建应用后填 access_key / secret_key\n"
            "\n"
            "详见 README.md。"
        )


def require_app_credentials(cfg: Config) -> None:
    if not cfg.app_email or not cfg.app_password:
        raise SystemExit(
            "使用 App 账号通道需要在 config.toml 里填写：\n"
            "    [ecoflow]\n"
            "    source = \"app\"\n"
            "    app_email = \"EcoFlow App 登录邮箱（手机号注册的就填手机号）\"\n"
            "    app_password = \"密码\"\n"
            "    device_sn = \"睿3 序列号\"\n"
            "序列号获取：EcoFlow App → 选中睿3 → 右上角 ⚙ → 设备信息 → SN（也可看机身底部标签）。"
        )


def require_device_sn(cfg: Config) -> str:
    sn = cfg.device_sn
    if not sn:
        raise SystemExit(
            "App 账号通道无法自动列出设备，请把睿3 的序列号填进 config.toml 的 ecoflow.device_sn。\n"
            "获取方式：EcoFlow App → 选中睿3 → ⚙ → 设备信息 → SN。"
        )
    return sn


def resolve_source(cfg: Config) -> str:
    """决定用哪条取数通道。"""
    explicit = cfg.source
    if explicit in ("app", "public", "local", "heartbeat", "ble"):
        return explicit
    if explicit == "auto" and cfg.get("ble.enabled", False) and cfg.get("ble.address"):
        return "ble"  # 配了蓝牙就优先用它（本地、不依赖网络和云端）
    if cfg.app_email and cfg.app_password:
        return "app"
    if cfg.access_key and cfg.secret_key:
        return "public"
    return "unset"


def pick_device(client: EcoFlowClient, cfg: Config, log: Logger) -> dict:
    devices = client.device_list()
    if not devices:
        raise SystemExit("云端没有返回任何设备：请确认睿3 已在 EcoFlow App 中绑定到该账号。")
    wanted_sn = cfg.device_sn
    if wanted_sn:
        for dev in devices:
            if str(dev.get("sn")) == wanted_sn:
                dev.setdefault("deviceName", wanted_sn)
                return dev
        raise SystemExit(f"设备列表里没有 SN = {wanted_sn}，请核对 config.toml 中的 device_sn。")

    match = cfg.device_name_match.lower()
    for dev in devices:
        name = str(dev.get("deviceName", "")) + str(dev.get("productName", ""))
        if match and match in name.lower():
            log(f"自动选中设备：{dev.get('deviceName')} ({dev.get('sn')})")
            return dev

    log("没有匹配到 device_name_match，默认取第一个设备", "WARN")
    return devices[0]


def cmd_probe(cfg: Config, log: Logger, args) -> int:
    source = resolve_source(cfg)
    log(f"取数通道：{source}")

    # ---- 无论用哪条通道，都先看一眼电脑能否直读 UPS ----
    status = local_power_status()
    log(f"本机电源状态：{status}")
    batteries = local_battery_devices()
    if batteries:
        log("Windows 检测到电池/UPS 设备（说明睿3 的 USB-B UPS 口已接上电脑，可用 local 通道）：")
        for line in batteries:
            log("  · " + line)
    else:
        log("Windows 未检测到电池/UPS 设备（睿3 不是 Plus/Max，或没接 USB-B 线）")

    raw: dict = {}
    if source == "ble":
        if not cfg.device_sn:
            log("蓝牙通道需要 ecoflow.device_sn（完整序列号）", "ERROR")
            return 3
        log("启动蓝牙直读（Type 7 加密，只读，不绑定）……")
        ble_source = BleSource(cfg, log)
        ble_source.start()
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and not ble_source.telemetry:
            time.sleep(1)
        raw = ble_source.read() or {}
        log(f"蓝牙状态：{ble_source.state}；已解出 {len(raw)} 个字段；重连次数 {ble_source.reconnects}")
        if not raw:
            log("没读到数据：确认睿3 开机、在蓝牙范围内、没被手机 App 占用连接。", "WARN")
        ble_source.stop()
        _report_metrics(cfg, log, raw)
        if not args.no_notify:
            Pusher(cfg, log).send(
                Notice("startup", "🔔 睿3 监控：推送测试", f"蓝牙直读通道。\n时间：{now_str()}")
            )
        return 0 if raw else 3

    if source == "heartbeat" or cfg.get("heartbeat.enabled", False):
        listener = HeartbeatListener(
            int(cfg.get("heartbeat.port", 9999)),
            float(cfg.get("heartbeat.timeout_seconds", 3)),
            log,
        )
        try:
            listener.start()
            port = cfg.get("heartbeat.port", 9999)
            log(f"听 15 秒心跳（UDP {port}）。现在去把墙上的小设备打开，或者在本机执行：")
            log(f"    py -3 ecoflow_monitor.py heartbeat-send --host 127.0.0.1 --port {port} --seconds 20")
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                time.sleep(1)
            state = listener.status()
            if state is None:
                log("15 秒内没有收到任何心跳包：检查发送端 IP/端口/防火墙。", "WARN")
            else:
                log(f"收到 {listener.packets} 个心跳包，来自 {listener.last_sender}；当前判定："
                    f"{'市电在线' if state else '已静默（停电）'}")
            listener.stop()
            if source == "heartbeat":
                return 0 if state is not None else 3
        except OSError as exc:
            log(f"心跳端口监听失败：{exc}", "WARN")
            if source == "heartbeat":
                return 3

    if source == "local":
        raw = local_source_read() or {}
        if not args.no_notify:
            Pusher(cfg, log).send(
                Notice("startup", "🔔 睿3 监控：推送测试", f"本机 UPS 直读通道。\n时间：{now_str()}")
            )
        _report_metrics(cfg, log, raw)
        return 0 if raw else 3

    if source == "app":
        require_app_credentials(cfg)
        sn = require_device_sn(cfg)
        log(f"启动 App 账号通道（MQTT 实时数据），设备 SN = {sn}")
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        log(f"协议字段表：{'已加载' if decoder.ready else '缺失（river3_fieldmap.json）'}")
        app = AppSource(cfg, log, sn, decoder)
        try:
            app.start()
        except ApiError as exc:
            log(f"App 通道建立失败：{exc}", "ERROR")
            if str(exc.code) == "2025":
                log("这个报错说明账号填成了邮箱字段但不合法：脚本已支持手机号（app_email 填手机号 + "
                    "app_area_code 填区号，默认 86），请核对后重试。", "ERROR")
            elif str(exc.code) == "1003":
                log("排查：① 账号/密码是否正确（先在手机 App 里能登录）；"
                    "② 手机号账号要把 app_area_code 填对（国内 86）；"
                    "③ app_host/host 区域是否为 api.ecoflow.com 或 api-e.ecoflow.com；"
                    "④ 网络能否访问 EcoFlow 云端。", "ERROR")
            else:
                log("排查：确认网络能访问 EcoFlow 云端；再核对账号密码与区域设置。", "ERROR")
            return 2
        log("监听真实数据中，最多等 40 秒（可在此时拔掉市电，观察字段变化）……")
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            snapshot = app.read(wait=1) or {}
            metrics_now = extract_metrics(snapshot) if snapshot else None
            # 等到「电量 + 交流输入功率」都拿到，或者超时
            if metrics_now and metrics_now.soc is not None and metrics_now.ac_in_w is not None:
                break
            if time.monotonic() - app._last_get > 10:
                app.request_refresh()
            time.sleep(1)
        raw = app.read(wait=3) or {}
        log(f"MQTT 收到 {app.raw_count} 条消息，成功解出 {app.decoded_count} 条")
        if not raw and app.raw_last:
            head = base64.b64encode(app.raw_last[:48]).decode()
            log(f"未能解码，原始报文前 48 字节(base64)：{head}", "WARN")
        app.close()
    else:
        require_credentials(cfg)
        client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key, int(cfg.get("monitor.http_timeout", 20)))
        try:
            devices = client.device_list()
        except ApiError as exc:
            hint = ""
            if str(exc.code) == "8513":
                hint = ("AccessKey / SecretKey 不正确，或该密钥不属于当前区域（中国大陆账号无法注册开放平台）。"
                        "可改用 App 账号通道：source = \"app\"。")
            log(f"设备列表获取失败：{exc}（错误码 {exc.code}）{hint}", "ERROR")
            return 2
        log(f"账号下共 {len(devices)} 台设备：")
        for dev in devices:
            log(
                f"  · SN={dev.get('sn')} | 名称={dev.get('deviceName')} | 型号={dev.get('productName')} | "
                f"在线={dev.get('online')}"
            )
        dev = pick_device(client, cfg, log)
        sn = str(dev.get("sn"))
        log(f"读取 {sn} 的实时数据……")
        try:
            raw = client.quota_all(sn)
        except ApiError as exc:
            log(f"读取失败：{exc}", "ERROR")
            return 3
        if not raw:
            log("接口返回了空数据：该型号可能未被开放平台支持，建议改用 App 账号通道", "WARN")
            return 3

    _report_metrics(cfg, log, raw)

    if raw:
        dump_path = cfg.path(f"logs/quota_dump_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json")
        dump_path.parent.mkdir(parents=True, exist_ok=True)
        dump_path.write_text(json.dumps(raw, ensure_ascii=False, indent=2, sort_keys=True), encoding="utf-8")
        log(f"原始数据已保存：{dump_path}")

    if not args.no_notify:
        notice = Notice(
            "startup",
            "🔔 睿3 监控：推送测试",
            f"这是一条测试消息，收到即表示推送链路正常。\n时间：{now_str()}\n设备：{cfg.device_sn or '睿3'}",
        )
        Pusher(cfg, log).send(notice)
    return 0


def _report_metrics(cfg: Config, log: Logger, raw: dict) -> None:
    if not raw:
        log("没有拿到任何数据", "WARN")
        return
    metrics = extract_metrics(raw)
    grid = metrics.grid_on(
        str(cfg.get("monitor.grid_rule", "auto")).lower(),
        float(cfg.get("monitor.ac_vol_threshold", 100)),
        float(cfg.get("monitor.ac_power_threshold", 5)),
    )
    log(f"共 {len(raw)} 个字段。关键指标识别结果：")
    log(f"  · 电量 soc            = {metrics.soc} <- {metrics.used_keys.get('soc', '未识别')}")
    log(f"  · 交流输入电压 ac_in_vol = {metrics.ac_in_vol} <- {metrics.used_keys.get('ac_in_vol', '未识别')}")
    log(f"  · 交流输入功率 ac_in_w   = {metrics.ac_in_w} <- {metrics.used_keys.get('ac_in_w', '未识别')}")
    log(f"  · 输入总功率 in_sum_w    = {metrics.in_sum_w} <- {metrics.used_keys.get('in_sum_w', '未识别')}")
    log(f"  · 电池状态 chg_state     = {metrics.chg_state}（0 空闲 / 1 放电 / 2 充电）")
    log(f"  · 剩余可用时间 remain_min= {metrics.remain_min}")
    log(f"  · 交流输入在线 ac_line   = {metrics.ac_line}")
    log(f"  · 当前输出功率 out_w     = {metrics.out_w} <- {metrics.used_keys.get('out_w', '未识别')}")
    log(f"  · 充电上限 max_chg_soc   = {metrics.max_chg_soc} <- {metrics.used_keys.get('max_chg_soc', '未识别')}")
    estimate = estimate_runtime_minutes(metrics, float(cfg.get("monitor.capacity_wh", 245)))
    log(f"  · 自算续航（{cfg.get('monitor.capacity_wh', 245)} Wh 容量） = {fmt_minutes(estimate)}")
    if metrics.used_keys.get("soc"):
        log(f"    （电量取自字段：{metrics.used_keys['soc']}）")
    log(
        "  · 市电判断结果："
        + ("市电正常（AC 供电中）" if grid is True else "市电中断（电池供电中）" if grid is False else "无法判断")
    )


def cmd_dump(cfg: Config, log: Logger, args) -> int:
    source = resolve_source(cfg)
    if source == "app":
        require_app_credentials(cfg)
        sn = require_device_sn(cfg)
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        app = AppSource(cfg, log, sn, decoder)
        app.start()
        app.request_refresh()
        log("等待设备上报（最多 30 秒）……")
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and app.decoded_count == 0:
            time.sleep(1)
        raw = app.read(wait=3) or {}
        log(f"MQTT 消息 {app.raw_count} 条，解出 {app.decoded_count} 条")
        app.close()
    elif source == "local":
        raw = local_source_read() or {}
        sn = "local"
    else:
        require_credentials(cfg)
        client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key, int(cfg.get("monitor.http_timeout", 20)))
        dev = pick_device(client, cfg, log)
        sn = str(dev.get("sn"))
        raw = client.quota_all(sn)
    out = cfg.path(str(args.out or f"logs/quota_{sn}_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json"))
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(raw, ensure_ascii=False, indent=2, sort_keys=True), encoding="utf-8")
    log(f"已导出 {len(raw)} 个字段到 {out}")
    metrics = extract_metrics(raw)
    log(f"当前识别：soc={metrics.soc} ac_in_vol={metrics.ac_in_vol} ac_in_w={metrics.ac_in_w} "
        f"chg_state={metrics.chg_state} remain={metrics.remain_min}")
    log("提示：市电正常时跑一次、拔掉市电（断电）后再跑一次，对比 ac_in_vol / chg_state 的变化即可确认判断规则。")
    return 0


def cmd_test_notify(cfg: Config, log: Logger, args) -> int:
    notice = Notice(
        "startup",
        "🔔 睿3 监控：推送渠道测试",
        f"如果你在手机上看到这条消息，说明推送渠道可用。\n时间：{now_str()}",
    )
    results = Pusher(cfg, log).send(notice)
    failed = [k for k, v in results.items() if v != "ok"]
    log(f"完成：已受理/完成 {len(results) - len(failed)} 个，未确认或失败 {len(failed)} 个" + (f"（{failed}）" if failed else ""))
    return 1 if failed and len(failed) == len(results) else 0


def cmd_run(cfg: Config, log: Logger, args) -> int:
    interval = max(3, float(cfg.get("monitor.poll_seconds", 10)))
    timeout = int(cfg.get("monitor.http_timeout", 20))
    source = resolve_source(cfg)
    app_source: AppSource | None = None
    public_client: EcoFlowClient | None = None
    heartbeat: HeartbeatListener | None = None
    ble_source: BleSource | None = None
    sample_token: tuple | None = None  # 只在进程内部传递快照序号，不加入设备数据
    sn = cfg.device_sn

    hb_enabled = bool(cfg.get("heartbeat.enabled", False)) or source == "heartbeat"
    if hb_enabled:
        heartbeat = HeartbeatListener(
            int(cfg.get("heartbeat.port", 9999)),
            float(cfg.get("heartbeat.timeout_seconds", 3)),
            log,
        )
        try:
            heartbeat.start()
        except OSError as exc:
            log(f"市电心跳端口 {cfg.get('heartbeat.port', 9999)} 监听失败：{exc}", "WARN")
            heartbeat = None

    if source == "ble":
        if not cfg.device_sn:
            raise SystemExit("蓝牙通道需要完整序列号：请在 config.toml 里填 ecoflow.device_sn（机身标签上的 SN）")
        ble_source = BleSource(cfg, log)
        ble_source.start()
        for _ in range(40):  # 等它连上并认证
            if ble_source.telemetry:
                break
            time.sleep(1)
        if not ble_source.telemetry:
            log(f"蓝牙还没拿到数据（当前状态：{ble_source.state}），继续等待；期间按读取失败处理", "WARN")
        name = f"睿3 蓝牙直读 ({cfg.device_sn})"
        # auto 模式下允许回退云端：蓝牙 60 秒还拿不到数据，就切到 App 云端通道
        allow_fallback = cfg.source == "auto" and bool(cfg.app_email and cfg.app_password)
        fallback: dict = {"app": None, "retry_at": 0.0, "backoff": 5.0,
                          "deadline": time.monotonic() + 60}

        def cloud_reader() -> dict | None:
            nonlocal sample_token
            if fallback["app"] is None:
                if time.monotonic() < fallback["retry_at"]:
                    return None
                log("尝试启动 App 云端回退通道（蓝牙仍在后台重连）", "WARN")
                app = None
                try:
                    app = AppSource(cfg, log, cfg.device_sn, ProtoDecoder(load_fieldmap(cfg.base_dir)))
                    app.start()
                    fallback["app"] = app
                    fallback["backoff"] = 5.0
                except Exception as exc:
                    if app is not None:
                        try:
                            app.close()
                        except Exception as cleanup_exc:
                            log(f"云端失败实例清理失败：{cleanup_exc}", "WARN")
                    delay = fallback["backoff"]
                    fallback["retry_at"] = time.monotonic() + delay
                    fallback["backoff"] = min(delay * 2, 120.0)
                    log(f"云端通道启动失败：{exc}；{delay:g} 秒后可重试", "WARN")
                    return None
            if fallback["app"] is None:
                return None
            data = fallback["app"].read(wait=5)
            sample_token = ("app", id(fallback["app"]), fallback["app"]._read_sequence)
            return data

        def read_fn() -> dict | None:
            nonlocal sample_token
            sample_token = None
            data = ble_source.read()
            if data:
                sample_token = ("ble", id(ble_source), ble_source._read_sequence)
                return data
            if allow_fallback and time.monotonic() > fallback["deadline"]:
                return cloud_reader()
            return None

    elif source == "heartbeat":
        if heartbeat is None:
            raise SystemExit("心跳通道启动失败：端口被占用？改一下 config.toml 里的 heartbeat.port。")
        name = "市电心跳（墙上小设备）"

        def read_fn() -> dict | None:
            return heartbeat.read()

    elif source == "local":
        status = local_power_status()
        if not status.get("available") or local_source_read() is None:
            raise SystemExit(
                f"本机没有检测到可用的 UPS/电池信息（当前状态：{status}）。\n"
                "· 睿3 Plus/Max：请用 USB-B 数据线把睿3 的 UPS 口接到电脑，再重试；\n"
                "· 普通版睿3：没有 UPS 数据口，请改用 App 账号通道（source = \"app\"）。"
            )
        name = "本机 UPS（睿3 直读）"

        def read_fn() -> dict | None:
            return local_source_read()

    elif source == "app":
        require_app_credentials(cfg)
        sn = require_device_sn(cfg)
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        if not decoder.ready:
            log("警告：缺少 river3_fieldmap.json，无法解码睿3 私有协议报文", "WARN")
        app_source = AppSource(cfg, log, sn, decoder)
        # 云端通道启动失败（网络抖动、MQTT 订阅偶发异常）不该让监控直接退出：
        # 重试几次再放弃，避免「计划任务启动即结束」这种没人发现的情况。
        last_error: Exception | None = None
        for attempt in range(1, 4):
            try:
                app_source.start()
                last_error = None
                break
            except Exception as exc:
                last_error = exc
                log(f"云端通道启动失败（第 {attempt}/3 次）：{exc}", "WARN")
                if attempt < 3:
                    time.sleep(5 * attempt)
        if last_error is not None:
            raise SystemExit(f"云端通道连续 3 次启动失败：{last_error}")
        name = f"睿3 ({sn})"

        def read_fn() -> dict | None:
            nonlocal sample_token
            data = app_source.read(wait=min(interval, 10))  # type: ignore[union-attr]
            sample_token = ("app", id(app_source), app_source._read_sequence)
            return data

    elif source == "public":
        require_credentials(cfg)
        public_client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key, timeout)
        dev = pick_device(public_client, cfg, log)
        sn = str(dev.get("sn"))
        name = str(dev.get("deviceName") or sn)

        def read_fn() -> dict | None:
            return public_client.quota_all(sn)  # type: ignore[union-attr]

    else:
        require_credentials(cfg)
        return 1

    log(f"开始监控：{name}，取数通道 {source}，轮询间隔 {interval:g} 秒，推送渠道 {cfg.channels}")

    machine = Machine(cfg, log)
    machine.device_name = name
    state = load_state(cfg)
    restored = False
    if state.get("grid_on") is not None:
        saved_ts = state.get("updated_ts")
        if saved_ts is None and state.get("updated_at"):
            try:
                saved_ts = datetime.strptime(str(state["updated_at"]), "%Y-%m-%d %H:%M:%S").timestamp()
            except Exception:
                saved_ts = None
        fresh_enough = bool(saved_ts) and (time.time() - float(saved_ts)) < 600
        if fresh_enough:
            restored = True
    if restored:
        machine.grid_on = bool(state["grid_on"])
        log(f"从上次运行恢复状态：市电{'正常' if machine.grid_on else '中断'}")
    elif state.get("grid_on") is not None:
        log(
            f"上次运行状态已过期（{state.get('updated_at')}，超过 10 分钟），按全新启动处理"
            "（不会补发一条误导性的「市电已恢复」）"
        )
    pusher = Pusher(cfg, log)

    with NotificationDispatcher(pusher) as delivery:
        if cfg.get("monitor.notify_on_start", False):
            delivery.submit(
                Notice(
                    "startup",
                    "🟢 睿3 监控已启动",
                    f"设备：{name}\n轮询间隔：{interval:g} 秒\n时间：{now_str()}",
                )
            )

        failures = 0
        cached: dict | None = None
        last_read: float | None = None
        last_sample_sequences: dict[tuple, int] = {}
        is_hb_only = source == "heartbeat"
        # 有心跳时每秒判一次（秒级停电告警）；云端数据该多久读一次还是多久读一次
        tick = 1.0 if (heartbeat is not None or is_hb_only) else interval
        ticks_since_save = 0
        hb_verdict: bool | None = None
        hb_override_count = 0
        extras: list[dict] = []
        for entry in (cfg.get("device") or []):
            try:
                ctx = setup_extra_device(cfg, entry, log)
                if ctx:
                    extras.append(ctx)
            except Exception as exc:
                log(f"额外设备初始化失败（{entry.get('name') or entry.get('sn')}）：{exc}", "WARN")

        guard = SafetyGuard(cfg, log)
        if guard.enabled:
            log(f"已启用低电量自动安全关机：电量 ≤ {guard.threshold:g}% 且停电时，"
                f"执行关机（倒计时 {guard.grace} 秒，可用 cancel-shutdown 取消）", "WARN")
        import ecoflow_history as history

        last_digest_day = ""
        bus = None
        if cfg.get("web.enabled", False):
            try:
                import ecoflow_web

                bus = ecoflow_web.StatusBus(cfg)
                ecoflow_web.start_server(bus, cfg, log, base_dir=cfg.base_dir)
            except Exception as exc:
                log(f"局域网状态页启动失败：{exc}", "WARN")
        _ = hb_override_count
        while True:
            loop_started = time.time()  # 调度使用单调时钟；日历时间保留给现有状态和输出
            loop_started_mono = time.monotonic()
            did_read = is_hb_only or last_read is None or (loop_started_mono - last_read >= interval)
            fresh_sample = False
            if did_read:
                last_read = loop_started_mono
                try:
                    raw = read_fn()
                    if raw:
                        cached = raw
                        if sample_token is None:
                            fresh_sample = True  # 同步读取的成功结果是一份新的采样
                        else:
                            source_key, sequence = sample_token[:2], sample_token[2]
                            fresh_sample = sequence != last_sample_sequences.get(source_key)
                            last_sample_sequences[source_key] = sequence
                        failures = 0
                    else:
                        failures += 1
                        if not is_hb_only:
                            cached = None
                        log("接口返回空数据，按读取失败处理", "WARN")
                except ApiError as exc:
                    failures += 1
                    cached = None
                    log(f"读取数据失败（第 {failures} 次）：{exc}", "WARN")
                except Exception as exc:  # 兜底，避免守护进程退出
                    failures += 1
                    cached = None
                    log(f"意外错误（第 {failures} 次）：{exc!r}", "ERROR")

            try:
                metrics: Metrics | None = extract_metrics(cached) if cached else None
                if metrics is not None and not metrics.used_keys:
                    raise ValueError("采样没有可用的数值指标")
            except (TypeError, ValueError, OverflowError) as exc:
                metrics = None
                cached = None
                if did_read:
                    failures += 1
                log(f"采样指标无效，按读取失败处理：{exc}", "WARN")
            remain_minutes: float | None = None      # 本轮采样对应的「预计可用」，见下方 history/遥测
            # 心跳有结论时优先采用它（局域网秒级，比云端更快也更可靠）
            if metrics is not None and heartbeat is not None and not is_hb_only:
                hb_state = heartbeat.status()
                if hb_state is not None:
                    if hb_verdict is not hb_state:  # 只在结论变化时提示，避免每秒刷屏
                        hb_verdict = hb_state
                        log(
                            f"市电心跳：{'有信号（市电在线）' if hb_state else '已静默 → 判定停电'}"
                            f"（云端功率 {metrics.ac_in_w} W，心跳包累计 {heartbeat.packets} 个）",
                            "WARN" if not hb_state else "INFO",
                        )
                    metrics.ac_line = hb_state
                    fresh_sample = True  # 每秒重新检查到的心跳结论，不是复用云端采样
                    hb_override_count += 1

            try:
                if metrics is not None:
                    notices = machine.feed(metrics, loop_started, fresh=fresh_sample)
                elif did_read and cached is None:
                    notices = machine.feed(None, loop_started)
                else:
                    notices = []
                # 历史落盘 + 局域网状态页数据（只在实际拿到采样时更新）
                if metrics is not None and did_read and fresh_sample:
                    # 剩余时间统一用「按当前负载自算」的值：设备自报字段在充电/空闲时是残值，
                    # 会让界面显示成 80 小时这种离谱数字（遥测行与 history.csv 都按这个口径）。
                    remain_minutes = estimate_runtime_minutes(
                        metrics, float(cfg.get("monitor.capacity_wh", 245))
                    ) or metrics.remain_min
                    history.append_sample(
                        cfg.base_dir, cfg, name, source, grid_wire_value(machine.grid_on),
                        metrics.soc, metrics.out_w or metrics.ac_in_w, metrics.in_sum_w or metrics.ac_in_w,
                        remain_minutes, (metrics.raw or {}).get("bms_max_cell_temp"),
                    )
                    if bus is not None:
                        bus.update(machine, metrics, source, name)
                # 低电量自动安全关机
                if metrics is not None and fresh_sample:
                    guard_notice = guard.check(metrics, machine.grid_on, fresh=fresh_sample)
                    if guard_notice is not None:
                        notices.append(guard_notice)
                # 每天一份小结
                digest_hour = int(cfg.get("monitor.digest_hour", 9) or -1)
                if digest_hour >= 0 and metrics is not None:
                    today = datetime.fromtimestamp(loop_started).strftime("%Y-%m-%d")
                    if (
                        datetime.fromtimestamp(loop_started).hour == digest_hour
                        and last_digest_day != today
                    ):
                        last_digest_day = today
                        try:
                            notices.append(
                                Notice("digest", "📊 睿3 昨日小结",
                                       f"{history.digest_text(cfg.base_dir, cfg, 24)}\n时间：{now_str(loop_started)}")
                            )
                        except Exception as exc:
                            log(f"生成日报失败：{exc!r}", "WARN")
                for ctx in extras:
                    if not did_read:
                        continue
                    try:
                        extra_raw = ctx["read"]()
                    except Exception as exc:
                        log(f"[{ctx['name']}] 读取失败：{exc}", "WARN")
                        extra_raw = None
                    if not extra_raw:
                        ctx["machine"]._reset_pending()
                        continue
                    ex_metrics = extract_metrics(extra_raw)
                    if not ex_metrics.used_keys:
                        ctx["machine"]._reset_pending()
                        continue
                    sequence = ctx["sequence"]() if ctx.get("sequence") else None
                    extra_fresh = sequence is None or sequence != ctx.get("last_sequence")
                    ctx["last_sequence"] = sequence
                    if extra_fresh:
                        history.append_sample(
                            cfg.base_dir, cfg, ctx["name"], ctx["source"], grid_wire_value(ctx["machine"].grid_on),
                            ex_metrics.soc, ex_metrics.out_w or ex_metrics.ac_in_w,
                            ex_metrics.in_sum_w or ex_metrics.ac_in_w, ex_metrics.remain_min,
                            (ex_metrics.raw or {}).get("bms_max_cell_temp"),
                        )
                    for n in ctx["machine"].feed(ex_metrics, loop_started, fresh=extra_fresh):
                        n.title = f"[{ctx['name']}] {n.title}"
                        try:
                            delivery.submit(n, scope=str(ctx["sn"]))
                        except Exception as exc:
                            log(f"推送异常：{exc!r}", "ERROR")

                notices = machine.filter_quiet(notices, metrics, loop_started)
                for notice in notices:
                    try:
                        delivery.submit(notice, scope=sn)
                    except Exception as exc:  # 单条推送失败绝不能中断监控
                        log(f"推送异常：{exc!r}", "ERROR")
                ticks_since_save += 1
                if notices or ticks_since_save >= 10:
                    ticks_since_save = 0
                    save_state(
                        cfg,
                        {
                            "grid_on": grid_wire_value(machine.grid_on),
                            "updated_at": now_str(loop_started),
                            "updated_ts": loop_started,
                            "device": name,
                            "sn": sn,
                        },
                    )
            except Exception as exc:
                log(f"状态机异常：{exc!r}", "ERROR")

            if metrics is not None and args.verbose and did_read:
                grid_text = "正常" if machine.grid_on is True else ("中断" if machine.grid_on is False else "未知")
                # 界面按这一行填「电量 / 输出功率 / 市电输入 / 预计可用」四个格子，
                # 所有通道都必须打（蓝牙通道由 ecoflow_ble 自己打）。
                # 优先用「按当前负载自算」的续航：设备自报的剩余时间字段在充电/空闲时是残值
                # （实测会显示成 80 小时这种离谱数字），只在负载太小算不出时才回退到设备值。
                log(telemetry_line(metrics, remain_minutes=remain_minutes))
                log(
                    f"采样：市电={grid_text} 电量={metrics.soc} "
                    f"AC压={metrics.ac_in_vol} AC功率={metrics.ac_in_w} 状态={metrics.chg_state}"
                )

            # 仅序列化现有判定：未知采样显示 unknown，明确采样沿用已确认状态。
            try:
                reported_grid = GridState.UNKNOWN
                if metrics is not None:
                    observed = metrics.grid_on(
                        str(cfg.get("monitor.grid_rule", "auto")).lower(),
                        float(cfg.get("monitor.ac_vol_threshold", 100)),
                        float(cfg.get("monitor.ac_power_threshold", 5)),
                    )
                    if observed is not GridState.UNKNOWN:
                        reported_grid = machine.grid_on
                emit_status_line(status_line(
                    metrics, reported_grid, ts=loop_started,
                    source=sample_token[0] if sample_token is not None else source,
                    fresh=metrics is not None and fresh_sample,
                ))
            except (TypeError, ValueError, OverflowError) as exc:
                log(f"状态协议输出失败：{exc}", "WARN")

            try:
                time.sleep(max(0.0, tick - max(0.0, time.monotonic() - loop_started_mono)))
            except KeyboardInterrupt:
                log("收到中断信号，退出监控")
                if app_source is not None:
                    app_source.close()
                if heartbeat is not None:
                    heartbeat.stop()
                if ble_source is not None:
                    ble_source.stop()
                if source == "ble" and fallback.get("app") is not None:  # type: ignore[possibly-undefined]
                    fallback["app"].close()
                return 0


# --------------------------------------------------------------------------------------
# 离线自检
# --------------------------------------------------------------------------------------


def _mk(**kwargs) -> Metrics:
    return Metrics(**kwargs)


def cmd_selftest(cfg: Config, log: Logger, args) -> int:
    """不联网，用构造的采样序列验证判断逻辑。"""
    failures: list[str] = []

    def check(name: str, cond: bool, extra: str = "") -> None:
        log(f"  {'PASS' if cond else 'FAIL'} - {name}" + (f" {extra}" if extra and not cond else ""))
        if not cond:
            failures.append(name)

    log("1) 字段识别")
    raw_new = {
        "bms_batt_soc": 88,
        "bms_chg_dsg_state": 2,
        "plug_in_info_ac_in_vol": 224,
        "pow_get_ac_in": 305,
        "pow_in_sum_w": 305,
        "bms_dsg_rem_time": 87,
    }
    m = extract_metrics(raw_new)
    check("新一代字段 soc", m.soc == 88)
    check("新一代字段 ac_in_vol", m.ac_in_vol == 224)
    check("新一代字段 ac_in_w", m.ac_in_w == 305)
    check("新一代字段 chg_state", m.chg_state == 2)
    check("新一代字段 remain", m.remain_min == 87)

    raw_old = {
        "pd.soc": 42,
        "inv.acInVol": 230,
        "inv.inputWatts": 0,
        "pd.chgDsgState": 1,
        "pd.remainTime": 25,
    }
    m2 = extract_metrics(raw_old)
    check("旧一代字段 soc", m2.soc == 42)
    check("旧一代字段 ac_in_vol", m2.ac_in_vol == 230)
    check("旧一代字段 chg_state", m2.chg_state == 1)

    log("2) 市电判断")
    check("有电压且有电 → 市电正常", m.grid_on("auto", 100, 1) is True)
    check("电压 0V → 停电", _mk(ac_in_vol=0, chg_state=1).grid_on("auto", 100, 1) is False)
    check("满电停充（0W/空闲）不误报停电", _mk(ac_in_w=0, chg_state=0, soc=100).grid_on("auto", 100, 1) is True)
    check("无电压字段时按功率+放电判断", _mk(ac_in_w=0, chg_state=1).grid_on("auto", 100, 1) is False)
    check(
        "电压是旧值时以功率+状态为准（修复误判）",
        _mk(ac_in_vol=224, ac_in_w=0, chg_state=1, soc=60, max_chg_soc=100).grid_on("auto", 100, 5) is False,
    )
    check(
        "高于充电上限放电时 auto 不猜测市电",
        _mk(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("auto", 100, 5) is GridState.UNKNOWN,
    )
    check(
        "显式功率规则保留高于充电上限时的市电正常判定",
        _mk(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("ac_power", 100, 5) is True,
    )
    check(
        "高于充电上限时可靠在线信号仍判定市电正常",
        _mk(ac_line=True, ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("auto", 100, 5) is True,
    )
    check("只有电压时用电压判断", _mk(ac_in_vol=0).grid_on("auto", 100, 5) is False)
    check("完全无字段 → UNKNOWN", _mk().grid_on("auto", 100, 1) is GridState.UNKNOWN)

    log("3) 停电推送 / 防抖 / 恢复")
    local_cfg = Config(
        _deep_merge(
            DEFAULT_CONFIG,
            {
                "monitor": {
                    "confirm_samples": 2,
                    "poll_seconds": 5,
                    "repeat_outage_minutes": 30,
                    "repeat_low_battery_minutes": 10,
                    "low_battery_thresholds": [50, 30, 20, 10, 5],
                    "quiet_hours": "",
                },
                "push": {"channels": ["console"]},
            },
        ),
        Path("."),
    )
    quiet_log = Logger(Config(_deep_merge(DEFAULT_CONFIG, {"monitor": {"log_file": ""}}), Path(".")))
    mach = Machine(local_cfg, quiet_log)
    t = 1_800_000_000.0

    on = _mk(soc=92, ac_in_vol=224, chg_state=2, remain_min=None)
    offline = _mk(soc=92, ac_in_vol=0, chg_state=1, remain_min=180)
    first = mach.feed(on, t)
    check("首次采样不推送", first == [], str(first))
    got = mach.feed(offline, t + 5)
    check("单次异常不推送（防抖）", got == [], str(got))
    got = mach.feed(offline, t + 10)
    check("连续 2 次后推送停电", len(got) == 1 and got[0].kind == "outage", str(got))
    got = mach.feed(offline, t + 15)
    check("停电持续期间不重复刷屏", all(n.kind != "outage" or "持续" in n.title for n in got), str(got))

    log("4) 低电量提醒（阈值 50/30/20/10/5，带滞回）")
    mach2 = Machine(local_cfg, quiet_log)
    mach2.feed(on, t)
    mach2.feed(offline, t + 5)
    mach2.feed(offline, t + 10)  # 触发停电
    got = mach2.feed(_mk(soc=48, ac_in_vol=0, chg_state=1, remain_min=40), t + 15)
    check("跌到 48% 触发 50% 档提醒", any(n.kind == "low_battery" and "50" in n.title for n in got), str(got))
    got = mach2.feed(_mk(soc=29, ac_in_vol=0, chg_state=1, remain_min=20), t + 20)
    check("跌到 29% 触发 30% 档提醒", any(n.kind == "low_battery" and "30" in n.title for n in got), str(got))
    got = mach2.feed(_mk(soc=31, ac_in_vol=0, chg_state=1, remain_min=25), t + 25)
    check("电量回升不重复提醒", not any(n.kind == "low_battery" for n in got), str(got))
    mach2.feed(_mk(soc=45, ac_in_vol=230, chg_state=2, remain_min=60), t + 30)
    got = mach2.feed(_mk(soc=50, ac_in_vol=230, chg_state=2, remain_min=60), t + 35)
    check("市电恢复推送恢复消息", any(n.kind == "recovery" for n in got), str(got))
    got = mach2.feed(_mk(soc=20, ac_in_vol=230, chg_state=2, remain_min=60), t + 40)
    check("市电正常时低电量不提醒（默认只在停电时提醒）", not any(n.kind == "low_battery" for n in got), str(got))

    log("5) 取数失败告警")
    mach3 = Machine(local_cfg, quiet_log)
    mach3.feed(on, t)
    outs = [mach3.feed(None, t + 5 * i) for i in range(1, 6)]
    check("连续失败达到阈值才告警一次", sum(1 for o in outs if o) == 1, str(outs))
    check("告警后不重复", mach3.feed(None, t + 40) == [])
    mach3.feed(on, t + 45)
    outs = [mach3.feed(None, t + 50 + 5 * i) for i in range(1, 6)]
    check("恢复后再次失败会重新告警", sum(1 for o in outs if o) == 1, str(outs))

    log("6) 安静时段过滤")
    qcfg = Config(
        _deep_merge(DEFAULT_CONFIG, {"monitor": {"quiet_hours": "00:00-23:59", "log_file": ""}}), Path(".")
    )
    mq = Machine(qcfg, quiet_log)
    n_out = Notice("outage", "⚠️ 停电：睿3 已切换到电池供电", "x")
    n_low = Notice("low_battery", "🔋 电量不足：睿3 剩余 40%（阈值 50%）", "x")
    n_crit = Notice("low_battery", "🔴 电量严重不足：睿3 剩余 8%（阈值 10%）", "x")
    kept = mq.filter_quiet([n_out, n_low], _mk(soc=40), t)
    check("安静时段保留停电通知", n_out in kept and n_low not in kept, str(kept))
    kept = mq.filter_quiet([n_crit], _mk(soc=8), t)
    check("安静时段保留紧急低电量", n_crit in kept, str(kept))

    log("7) 配置与工具函数")
    check("安静时段跨零点判断", Machine(
        Config(_deep_merge(DEFAULT_CONFIG, {"monitor": {"quiet_hours": "23:00-07:00", "log_file": ""}}), Path(".")),
        quiet_log,
    ).in_quiet_hours(datetime(2026, 9, 13, 2, 0).timestamp()))
    check("时间格式化", fmt_minutes(87) == "1 小时 27 分钟" and fmt_minutes(None) == "未知")
    check("嵌套 quota 压平", flatten_quota({"a": {"b": {"pd.soc": 5}}}, "SN")["pd.soc"] == 5)

    log("8) 睿3 私有协议（protobuf）解码")
    decoder = ProtoDecoder(load_fieldmap(script_dir()))
    check("字段表加载", decoder.ready, "river3_fieldmap.json 缺失")
    if decoder.ready:
        payload = base64.b64decode(RIVER3_SAMPLE_B64)
        out = decode_river3_payload(decoder, payload)
        check("解出字段数 >= 14", len(out) >= 14, f"实际 {len(out)}")
        for key, want in RIVER3_SAMPLE_EXPECTED.items():
            if want is None:
                continue
            got = out.get(key)
            check(
                f"字段 {key} = {want}",
                got is not None and abs(float(got) - float(want)) < 1e-3,
                f"实际 {got}",
            )
        out_b64 = decode_river3_payload(decoder, RIVER3_SAMPLE_B64.encode())
        check("base64 文本形态也能解", abs(float(out_b64.get("bms_batt_soc", 0)) - 88.0) < 1e-3)
        heads = decoder.decode("River3HeaderMessage", payload).get("header", [])
        check("header 数量为 2", len(heads) == 2, str(len(heads)))
        check(
            "XOR 报文标识正确",
            heads[1].get("enc_type") == 1 and heads[1].get("cmd_func") == 254 and heads[1].get("cmd_id") == 22,
            str(heads[1])[:120],
        )
        m3 = extract_metrics(out)
        check("样本指标识别 soc/AC功率/状态", m3.soc == 88.0 and m3.ac_in_w == 305.5 and m3.chg_state == 2)
        check("样本判定为市电正常", m3.grid_on("auto", 100, 1) is True)
        unplugged = dict(out, plug_in_info_ac_in_vol=0.0, pow_get_ac_in=0.0, bms_chg_dsg_state=1)
        check("样本改成断电后判定为停电", extract_metrics(unplugged).grid_on("auto", 100, 1) is False)

    log("9) 本机 UPS 通道")
    local_raw = {"local_ac_line": 1, "local_battery_percent": 73, "local_battery_minutes": 95}
    lm = extract_metrics(local_raw)
    check("本机电量识别", lm.soc == 73)
    check("本机剩余时间识别", lm.remain_min == 95)
    check("本机 ac_line 在线 → 市电正常", lm.grid_on("auto", 100, 1) is True)
    check(
        "本机 ac_line 断电 → 停电",
        extract_metrics({"local_ac_line": 0, "local_battery_percent": 40}).grid_on("auto", 100, 1) is False,
    )

    log("10) App 登录请求体组装")
    body_email = build_login_body("a@b.com", "pw")
    check("邮箱账号用 email 字段", "email" in body_email and "phone" not in body_email)
    body_phone = build_login_body("138 0013 8000", "pw", "+86")
    check(
        "手机号账号用 phone+areaCode",
        body_phone.get("phone") == "13800138000" and body_phone.get("areaCode") == "86",
        str(body_phone),
    )
    check("密码做了 base64", body_phone["password"] == base64.b64encode(b"pw").decode())
    check("登录场景固定为 IOT_APP", body_phone.get("scene") == "IOT_APP" and body_phone.get("userType") == "ECOFLOW")
    body_cc = build_login_body("8613800138000", "pw", "86")
    check(
        "手机号带国家码会自动拆分",
        body_cc.get("phone") == "13800138000" and body_cc.get("areaCode") == "86",
        str(body_cc),
    )
    body_bad_area = build_login_body("13800138000", "pw", "8613800138000")
    check(
        "区号栏误填整串号码也能纠正",
        body_bad_area.get("phone") == "13800138000" and body_bad_area.get("areaCode") == "86",
        str(body_bad_area),
    )
    check("区号栏填了号码而账号栏为空时也能拆", build_login_body("", "pw", "8613800138000").get("phone") == "13800138000")
    check("账号脱敏显示", mask_account("a@b.com") == "a*@b.com" or mask_account("a@b.com").endswith("@b.com"))
    check("手机号脱敏显示", mask_account("13800138000") == "138****8000")

    log("11) 睿3 基础版实际字段（连真机抓到的样本）")
    real = {
        "f32_show_soc": 93.39,
        "soc": 93,
        "act_soc": 93.0,
        "chg_dsg_state": 0,
        "pow_get_ac_in": 119.27,
        "pow_in_sum_w": 119.0,
        "pow_out_sum_w": 119.0,
        "pow_get_ac_out": -119.27,
        "msg32_2_1_cms_max_chg_soc": 95,
        "msg32_2_1_cms_min_dsg_soc": 1,
        "remain_time": 4772,
    }
    rm = extract_metrics(real)
    check("优先取 f32_show_soc 作为电量", rm.used_keys.get("soc") == "f32_show_soc" and round(rm.soc) == 93)
    check("识别 chg_dsg_state", rm.chg_state == 0 and rm.used_keys.get("chg_state") == "chg_dsg_state")
    check("识别交流输入功率", round(rm.ac_in_w) == 119)
    check("识别输出功率", round(rm.out_w) == 119)
    check("识别充电上限（嵌套前缀键）", rm.max_chg_soc == 95)
    check("识别放电下限", rm.min_dsg_soc == 1)
    check("市电正常（功率>5 且空闲）", rm.grid_on("auto", 100, 5) is True)
    outage = dict(real, pow_get_ac_in=0.0, pow_in_sum_w=0.0, pow_out_sum_w=126.0, chg_dsg_state=1)
    om = extract_metrics(outage)
    check("停电（0W + 放电）判定正确", om.grid_on("auto", 100, 5) is False)
    check("自算续航落在合理区间", 90 <= (estimate_runtime_minutes(rm, 245) or 0) <= 130,
          str(estimate_runtime_minutes(rm, 245)))
    check("负载过低时不硬算续航", estimate_runtime_minutes(extract_metrics(dict(real, pow_out_sum_w=1.0)), 245) is None)

    log("13) 邮件（SMTP）推送")
    smtp_cfg = Config(
        _deep_merge(
            DEFAULT_CONFIG,
            {
                "push": {"channels": ["smtp"]},
                "monitor": {"log_file": ""},
            },
        ),
        Path("."),
    )
    smtp_log = Logger(Config(_deep_merge(DEFAULT_CONFIG, {"monitor": {"log_file": ""}}), Path(".")))
    pusher = Pusher(smtp_cfg, smtp_log)
    ok, info = pusher._send_smtp("测试", "正文")
    check("没配 smtp.host 时给出明确错误", (not ok) and "smtp.host" in info, info)
    bad = Config(
        _deep_merge(
            DEFAULT_CONFIG,
            {
                "push": {"channels": ["smtp"], "smtp": {"host": "127.0.0.1", "port": 1, "security": "none"}},
                "monitor": {"log_file": ""},
            },
        ),
        Path("."),
    )
    ok, info = Pusher(bad, smtp_log)._send_smtp("测试", "正文")
    check("连接失败时报告异常而不是崩溃", (not ok) and bool(info), info)
    check("SMTP 默认端口为 465(ssl)", int(DEFAULT_CONFIG["push"]["smtp"]["port"]) == 465)

    log("14) 告警档位自动安全修正（低于放电下限的档位没意义）")
    base = _deep_merge(
        DEFAULT_CONFIG,
        {"monitor": {"low_battery_thresholds": [50, 30, 20, 10, 5], "log_file": ""}},
    )
    auto_m = Machine(Config(base, Path(".")), quiet_log)
    auto_m.device_floor = 5.0
    check("下限 5% + 最低档 5% → 自动补出 10% 档", 10.0 in auto_m.effective_thresholds(),
          str(auto_m.effective_thresholds()))
    auto_m.device_floor = 20.0
    check("下限 20% → 自动补出 25% 档", 25.0 in auto_m.effective_thresholds(),
          str(auto_m.effective_thresholds()))
    off_cfg = Config(_deep_merge(base, {"monitor": {"auto_safe_threshold": False, "log_file": ""}}), Path("."))
    off_m = Machine(off_cfg, quiet_log)
    off_m.device_floor = 5.0
    check("关掉自动修正则保持原档位", off_m.effective_thresholds() == [50.0, 30.0, 20.0, 10.0, 5.0],
          str(off_m.effective_thresholds()))

    log("12) 市电心跳通道（局域网 UDP）")
    probe_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    probe_sock.bind(("127.0.0.1", 0))
    hb_port = probe_sock.getsockname()[1]
    probe_sock.close()
    hb = HeartbeatListener(hb_port, timeout=1.0)
    hb.start()
    check("还没收到心跳时不判断（避免误报停电）", hb.status() is None)
    sender = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sender.sendto(b"hb test", ("127.0.0.1", hb_port))
    time.sleep(0.4)
    check("收到心跳 → 市电在线", hb.status() is True, str(hb.packets))
    check("read() 映射为 local_ac_line=1", (hb.read() or {}).get("local_ac_line") == 1)
    time.sleep(1.2)
    check("心跳静默超过超时 → 判定停电", hb.status() is False)
    check("停电时 read() 映射为 0", (hb.read() or {}).get("local_ac_line") == 0)
    sender.close()
    hb.stop()
    hb_metrics = extract_metrics({"pow_get_ac_in": 120.0, "chg_dsg_state": 0})
    hb_metrics.ac_line = False
    check("心跳判定停电时，优先于“云端功率正常”", hb_metrics.grid_on("auto", 100, 5) is False)
    hb_metrics.ac_line = True
    check("心跳在线时按在线判定", hb_metrics.grid_on("auto", 100, 5) is True)

    print()
    if failures:
        log(f"自检未通过：{len(failures)} 项失败 -> {failures}", "ERROR")
        return 1
    log("自检全部通过 ✅")
    return 0


def cmd_simulate(cfg: Config, log: Logger, args) -> int:
    """按给定脚本模拟一串采样，打印会发出的通知（不需要真实设备）。"""
    script = args.script or "soc:95,ac:224;q:10;soc:95,ac:0,s:1,r:200;q:10;soc:15,ac:0,s:1,r:30;q:10;soc:95,ac:224,s:2"
    mach = Machine(cfg, log)
    ts = 1_800_000_000.0
    step = float(cfg.get("monitor.poll_seconds", 10))
    log(f"模拟脚本：{script}")
    for block in script.split(";"):
        repeat = 1
        if block.startswith("q:"):
            repeat = int(block.split(":", 1)[1])
            continue
        data = {}
        for part in block.split(","):
            if ":" not in part:
                continue
            k, v = part.split(":", 1)
            data[k.strip()] = float(v)
        metrics = _mk(
            soc=data.get("soc"),
            ac_in_vol=data.get("ac"),
            chg_state=int(data["s"]) if "s" in data else None,
            remain_min=data.get("r"),
        )
        for _ in range(repeat):
            ts += step
            for notice in mach.filter_quiet(mach.feed(metrics, ts), metrics, ts):
                log(f"[{hhmm(ts)}] {notice.title}\n{notice.body}\n")
    return 0


# --------------------------------------------------------------------------------------
# 入口
# --------------------------------------------------------------------------------------


def setup_extra_device(cfg: Config, entry: dict, log: Logger) -> dict | None:
    """按 [[device]] 配置创建一台额外设备的数据源（目前支持云端 app / public 通道）。"""
    source = str(entry.get("source", "app") or "app").lower()
    sn = str(entry.get("sn", "") or "").strip()
    name = str(entry.get("name", "") or sn or "设备")
    if not sn or source not in ("app", "public"):
        return None
    timeout = int(cfg.get("monitor.http_timeout", 20))
    closer = None
    sequence = None
    if source == "app":
        app = AppSource(cfg, log, sn, ProtoDecoder(load_fieldmap(cfg.base_dir)))
        app.start()
        reader = lambda: app.read(wait=5)
        sequence = lambda: app._read_sequence
        closer = app.close
    else:
        client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key, timeout)
        reader = lambda: client.quota_all(sn)
    machine = Machine(cfg, log)
    machine.device_name = name
    log(f"已加入额外设备：{name}（{source}，SN {sn}）")
    return {"name": name, "sn": sn, "source": source, "read": reader,
            "machine": machine, "close": closer, "sequence": sequence, "last_sequence": None}


def cmd_history(cfg: Config, log: Logger, args) -> int:
    """查看最近 N 小时的历史统计，可选导出 CSV。"""
    import ecoflow_history as history

    hours = float(getattr(args, "hours", 24) or 24)
    stats = history.summarize(cfg.base_dir, cfg, hours)
    if not stats.get("rows"):
        log(f"最近 {hours:g} 小时没有历史记录（监控可能没在运行，或 history_file 未生成）。", "WARN")
        return 3
    log(f"最近 {hours:g} 小时统计（{stats['rows']} 条采样，{stats['first_time']} ~ {stats['last_time']}）：")
    log(f"  · 市电中断：{stats['outages']} 次，合计 {stats['outage_minutes']} 分钟")
    log(f"  · 电量：最低 {stats['soc_min']}%，当前 {stats['soc_last']}%")
    log(f"  · 输出功率：平均 {stats['out_w_avg']} W，峰值 {stats['out_w_max']} W")
    if stats.get("est_wh"):
        log(f"  · 估算用电：约 {stats['est_wh']} Wh")
    out = getattr(args, "out", None)
    if out:
        rows = history.load_rows(cfg.base_dir, cfg, hours)
        path = Path(out) if Path(str(out)).is_absolute() else cfg.base_dir / str(out)
        path.parent.mkdir(parents=True, exist_ok=True)
        import csv as _csv

        with path.open("w", newline="", encoding="utf-8") as fh:
            writer = _csv.DictWriter(fh, fieldnames=history.CSV_HEADER)
            writer.writeheader()
            for row in rows:
                writer.writerow({k: row.get(k, "") for k in history.CSV_HEADER})
        log(f"已导出 {len(rows)} 条记录到 {path}")
    return 0


def cmd_encrypt_config(cfg: Config, log: Logger, args) -> int:
    """把 config.toml 里的密码/密钥就地加密（或用 --decrypt 解密回明文）。"""
    import ecoflow_secrets as secrets

    path = Path(args.config)
    if not secrets.available():
        log("当前系统不支持 DPAPI（仅 Windows），未做改动。", "WARN")
        return 1
    text = path.read_text(encoding="utf-8")
    backup = path.with_suffix(".toml.bak")
    backup.write_text(text, encoding="utf-8")
    converted = secrets.protect(text) if False else None  # 占位，见下方按字段处理
    del converted

    import tomllib

    data = tomllib.loads(text)
    fn = secrets.unprotect if getattr(args, "decrypt", False) else secrets.protect
    for dotted in secrets.SECRET_PATHS:
        parts = dotted.split(".")
        node = data
        for part in parts[:-1]:
            node = node.get(part) if isinstance(node, dict) else None
            if node is None:
                break
        if isinstance(node, dict) and isinstance(node.get(parts[-1]), str) and node[parts[-1]]:
            node[parts[-1]] = fn(node[parts[-1]])
    path.write_text(_dump_toml(data), encoding="utf-8")
    log(f"已{'解密' if getattr(args, 'decrypt', False) else '加密'}配置中的敏感字段；原文件备份为 {backup.name}")
    return 0


def _dump_toml(data: dict) -> str:
    """极简 TOML 写出（只处理标量 + 一层子表，够配置文件用）。"""
    lines: list[str] = []
    scalars = {k: v for k, v in data.items() if not isinstance(v, dict)}
    for key, value in scalars.items():
        lines.append(f"{key} = {_toml_value(value)}")
    for table, body in data.items():
        if not isinstance(body, dict):
            continue
        lines.append("")
        lines.append(f"[{table}]")
        for key, value in body.items():
            if not isinstance(value, dict):
                lines.append(f"{key} = {_toml_value(value)}")
        for sub, sub_body in body.items():
            if isinstance(sub_body, dict):
                lines.append("")
                lines.append(f"[{table}.{sub}]")
                for key, value in sub_body.items():
                    lines.append(f"{key} = {_toml_value(value)}")
    return "\n".join(lines) + "\n"


def _toml_value(value) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, list):
        return "[" + ", ".join(_toml_value(v) for v in value) + "]"
    return json.dumps(str(value), ensure_ascii=False)


def main(argv: list[str] | None = None) -> int:
    setup_console()
    parser = argparse.ArgumentParser(
        prog="ecoflow_monitor.py",
        description="EcoFlow 睿3（RIVER 3）停电 / 低电量 推送监控",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "示例：\n"
            "  python ecoflow_monitor.py selftest\n"
            "  python ecoflow_monitor.py probe\n"
            "  python ecoflow_monitor.py run -v\n"
        ),
    )
    parser.add_argument("-c", "--config", default=str(script_dir() / "config.toml"), help="配置文件路径")
    sub = parser.add_subparsers(dest="command", required=True)

    p_probe = sub.add_parser("probe", help="联通性测试：列设备、看字段、发一条测试推送")
    p_probe.add_argument("--no-notify", action="store_true", help="不发测试推送")
    sub.add_parser("selftest", help="离线自检（不联网）")
    p_dump = sub.add_parser("dump", help="导出一次全部原始字段")
    p_dump.add_argument("--out", help="输出文件路径")
    sub.add_parser("test-notify", help="只测试推送渠道")
    p_run = sub.add_parser("run", help="正式监控（常驻）")
    p_run.add_argument("-v", "--verbose", action="store_true", help="每次采样打印一行状态")
    p_sim = sub.add_parser("simulate", help="用模拟数据演练推送逻辑")
    p_sim.add_argument("--script", help="形如 soc:95,ac:224;q:10;soc:95,ac:0,s:1")
    p_hb = sub.add_parser("heartbeat-send", help="本机当心跳发送方（测试告警链路用）")
    p_hb.add_argument("--host", default="127.0.0.1", help="接收方（跑监控的那台电脑）的 IP")
    p_hb.add_argument("--port", type=int, default=9999)
    p_hb.add_argument("--seconds", type=float, default=60)
    p_hb.add_argument("--interval", type=float, default=1.0)
    p_doc = sub.add_parser("doctor", help="一键体检：环境/配置/设备/推送/自启")
    p_doc.add_argument("--no-notify", action="store_true", help="不真发测试推送")
    p_doc.add_argument("--fix", action="store_true", help="顺便自动修复能修的问题")
    sub.add_parser("cancel-shutdown", help="取消自动安全关机的倒计时")
    p_hist = sub.add_parser("history", help="查看历史统计（最近 N 小时）")
    p_hist.add_argument("--hours", type=float, default=24)
    p_hist.add_argument("--out", type=Path, help="把原始记录导出到 CSV")
    p_enc = sub.add_parser("encrypt-config", help="把 config.toml 里的密码/密钥就地加密（先备份）")
    p_enc.add_argument("--decrypt", action="store_true", help="反向：解密回明文")
    # 蓝牙相关（供桌面界面调用，命令行同样可用）
    p_bs = sub.add_parser("ble-scan", help="扫描附近的蓝牙设备")
    p_bs.add_argument("--seconds", type=float, default=8.0)
    p_bs.add_argument("--json", type=Path, help="把结果写成 JSON")
    p_bs.add_argument("--only-ecoflow", action="store_true")
    p_bi = sub.add_parser("ble-info", help="连接设备并枚举服务（诊断）")
    p_bi.add_argument("--address")
    p_bi.add_argument("--name", dest="name_hint", default="EF-R3")
    p_bi.add_argument("--observe", type=float, default=6.0)
    p_br = sub.add_parser("ble-read", help="蓝牙直读一次（Type 7 只读）")
    p_br.add_argument("--sn", help="完整序列号")
    p_br.add_argument("--address")
    p_br.add_argument("--name", dest="name_hint", default="EF-R3")
    p_br.add_argument("--seconds", type=float, default=12.0)

    args = parser.parse_args(argv)
    if args.command == "heartbeat-send":
        setup_console()
        heartbeat_send(args.host, args.port, args.seconds, args.interval)
        return 0
    cfg = Config.load(Path(args.config))
    if args.command == "cancel-shutdown":
        setup_console()
        return cancel_shutdown(Logger(cfg))
    if args.command == "selftest":
        # 自检不写日志文件（离线、干净）
        cfg = Config(_deep_merge(cfg.data, {"monitor": {"log_file": ""}}), cfg.base_dir)
    # 日志器要在 ble-* 分支之前建好：这几个分支也要打日志，
    # 之前放在后面会导致 `ble-read` 抛 UnboundLocalError（界面「用蓝牙读一次」同样中招）。
    log = Logger(cfg)
    log(f"==== {APP_NAME} v{VERSION} | 命令 {args.command} ====")
    if args.command == "ble-scan":
        import asyncio as _aio

        import ble_tool

        return int(_aio.run(ble_tool.do_scan(args.seconds, args.json, args.only_ecoflow)) or 0)
    if args.command == "ble-info":
        import asyncio as _aio

        import ble_tool

        return int(_aio.run(ble_tool.do_info(args.address, args.name_hint, args.observe)) or 0)
    if args.command == "ble-read":
        import asyncio as _aio

        import ecoflow_ble

        if not args.sn:
            log("蓝牙直读需要 --sn（完整序列号）", "ERROR")
            return 2
        address = args.address or _aio.run(ecoflow_ble.find_address(args.name_hint))
        if not address:
            return 3
        try:
            user_id = ecoflow_ble.resolve_user_id(
                "auto",
                cfg_data=cfg.data,
                cache_path=cfg.path("state/ble_user_id.txt"),
                log_fn=log,
            )
        except Exception:
            user_id = ""
        device = ecoflow_ble.River3Ble(address, args.sn, user_id, allow_auth=True)
        result = _aio.run(device.run(args.seconds))
        log(f"蓝牙结果：认证={result['auth_result']} 需要绑定={result['bind_needed']} "
            f"遥测帧={result['telemetry_frames']}")
        for key, value in sorted((result.get("telemetry") or {}).items()):
            log(f"    {key} = {value}")
        return 0 if result.get("telemetry") else 1

    handlers = {
        "probe": cmd_probe,
        "selftest": cmd_selftest,
        "dump": cmd_dump,
        "test-notify": cmd_test_notify,
        "run": cmd_run,
        "simulate": cmd_simulate,
        "history": cmd_history,
        "encrypt-config": cmd_encrypt_config,
    }
    if args.command == "doctor":
        import ecoflow_doctor

        handlers["doctor"] = ecoflow_doctor.run_doctor
    try:
        return handlers[args.command](cfg, log, args)
    except SystemExit:
        raise
    except KeyboardInterrupt:
        log("已中断")
        return 130
    except ApiError as exc:
        log(f"EcoFlow 接口调用失败：{exc}（错误码 {exc.code}）", "ERROR")
        if str(exc.code) == "8513":
            log(
                "提示：AccessKey/SecretKey 无效，或密钥所属区域与 ecoflow.host 不一致。"
                "可依次尝试 api.ecoflow.com / api-e.ecoflow.com / api-a.ecoflow.com。",
                "ERROR",
            )
        return 4


if __name__ == "__main__":
    sys.exit(main())
