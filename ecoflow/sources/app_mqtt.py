from __future__ import annotations

import base64
import json
import logging
import random
import socket
import ssl
import struct
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from typing import Any, Callable

from ecoflow.rules import normalize_login_identity
from ecoflow.sources.base import BaseSource, TelemetrySample
from ecoflow.sources.proto import ProtoDecoder, decode_river3_payload

logger = logging.getLogger("ecoflow.sources.app_mqtt")

MQTT_CONNACK = 2
MQTT_PUBLISH = 3
MQTT_PUBACK = 4
MQTT_SUBACK = 9
MQTT_PINGRESP = 13


class MqttError(Exception):
    def __init__(self, message: str = "", *, return_code: int | None = None):
        super().__init__(message)
        self.return_code = return_code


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
    """基于标准库 socket + ssl 实现的轻量级 MQTT 3.1.1 客户端。"""

    def __init__(
        self,
        host: str,
        port: int = 1883,
        client_id: str = "ecoflow-monitor",
        username: str | None = None,
        password: str | None = None,
        use_tls: bool = True,
        keepalive: int = 60,
        on_message: Callable[[str, bytes], None] | None = None,
        log: Callable[[str, str], None] | None = None,
        tls_insecure: bool = False,
        on_auth_failure: Callable[[], None] | None = None,
    ):
        self.host = host
        self.port = int(port)
        self.client_id = client_id
        self.username = username
        self.password = password
        self.use_tls = use_tls
        self.keepalive = max(10, int(keepalive))
        self.on_message = on_message
        self._log = log
        self.tls_insecure = tls_insecure
        self.on_auth_failure = on_auth_failure

        self._sock: socket.socket | None = None
        self._lock = threading.RLock()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._reader_running = False
        self._need_resub = False
        self._packet_id = 0
        self._last_tx = 0.0
        self._ping_sent_at: float | None = None
        self._subscriptions: list[tuple[str, int]] = []
        self.connected = False
        self.connection_id = 0
        self.messages_received = 0

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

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

    def connect(self, timeout: float = 15.0) -> None:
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
            self.connection_id += 1
            try:
                for topic, qos in self._subscriptions:
                    self._subscribe_locked(topic, qos, timeout)
            except Exception:
                self._close_socket()
                raise
            self.connected = True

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
        with self._lock:
            if self._sock is None:
                raise MqttError("尚未连接")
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

    def _subscribe_locked(self, topic: str, qos: int, timeout: float) -> None:
        packet_id = self._next_packet_id()
        body = struct.pack(">H", packet_id) + _mqtt_str(topic) + bytes([qos])
        packet = bytes([0x82]) + _mqtt_remaining_length(len(body)) + body
        self._send(packet)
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

    def subscribe(self, topic: str, qos: int = 0, timeout: float = 10.0) -> None:
        if (topic, qos) not in self._subscriptions:
            self._subscriptions.append((topic, qos))
        if not self.connected:
            return
        if self._reader_running:
            self._need_resub = True
            return
        with self._lock:
            try:
                self._subscribe_locked(topic, qos, timeout)
            except Exception:
                self._close_socket()
                raise

    def publish(self, topic: str, payload: Any, qos: int = 0) -> None:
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

    def _dispatch(self, ptype: int, flags: int, body: bytes) -> None:
        if ptype == MQTT_PINGRESP:
            with self._lock:
                self._ping_sent_at = None
            return
        if ptype == MQTT_PUBLISH:
            topic_len = struct.unpack(">H", body[:2])[0]
            topic = body[2 : 2 + topic_len].decode("utf-8", "replace")
            rest = body[2 + topic_len :]
            qos = (flags & 0x06) >> 1
            if qos > 0:
                packet_id = struct.unpack(">H", rest[:2])[0]
                rest = rest[2:]
                try:
                    self._send(bytes([0x40, 0x02]) + struct.pack(">H", packet_id))
                except Exception:
                    pass
            self.messages_received += 1
            if self.on_message and not flags & 1:  # Retained messages have no live receipt evidence.
                try:
                    self.on_message(topic, rest)
                except Exception as exc:
                    self.log(f"处理 MQTT 消息出错：{exc!r}", "WARN")

    def start(self) -> None:
        self._thread = threading.Thread(target=self._run, name="mqtt-loop", daemon=True)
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
                        with self._lock:
                            self._subscribe_locked(topic, qos, 10.0)
                self._check_keepalive()
                ptype, flags, body = self._read_packet(2.0)
                self._dispatch(ptype, flags, body)
            except socket.timeout:
                pass
            except Exception as exc:
                if self.connected:
                    self.log(f"MQTT 连接中断：{exc}，{backoff} 秒后重连", "WARN")
                self._close_socket()
                if (
                    isinstance(exc, MqttError)
                    and exc.return_code in (4, 5)
                    and self.on_auth_failure is not None
                    and not self._stop.is_set()
                ):
                    try:
                        self.on_auth_failure()
                    except Exception as refresh_exc:
                        self.log(f"刷新 MQTT 凭据失败：{refresh_exc}", "WARN")
                self._stop.wait(backoff)
                backoff = min(backoff * 2, 60)
        self._reader_running = False

    def stop(self) -> None:
        self._stop.set()
        with self._lock:
            try:
                if self._sock is not None:
                    self._sock.sendall(b"\xe0\x00")
            except Exception:
                pass
            self._close_socket()
        if self._thread and self._thread.is_alive():
            self._thread.join(timeout=3.0)


class EcoFlowAppClient:
    """EcoFlow App 账号 HTTP 客户端（用于登录与获取 MQTT 凭据）。"""

    def __init__(self, host: str, account: str, password: str, timeout: int = 20, area_code: str = "86"):
        self.host = host.strip()
        self.account = account.strip()
        self.password = password
        try:
            self.timeout = int(timeout)
        except (TypeError, ValueError):
            self.timeout = 20
        self.area_code = (area_code or "86").strip().lstrip("+")
        self.token: str | None = None
        self.user_id: str | None = None
        self.user_name: str = ""

    def _request(self, method: str, path: str, body: bytes | None, headers: dict[str, str], retries: int = 3) -> dict[str, Any]:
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
                exc.close()
                if exc.code >= 500 and attempt < retries:
                    last_error = RuntimeError(f"HTTP {exc.code} from {path}")
                    time.sleep(2 * attempt)
                    continue
                raise RuntimeError(f"App 接口 HTTP {exc.code}（{path}）") from exc
            except Exception as exc:
                last_error = exc
                if attempt < retries:
                    time.sleep(2 * attempt)
                    continue
        if last_error is not None:
            raise RuntimeError(f"网络请求失败：{last_error}") from last_error

        try:
            payload = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"App 接口响应不是合法 JSON（{path}）") from exc

        message = str(payload.get("message", ""))
        code = payload.get("code")
        ok = (code is None or str(code) in ("0", "200")) and message.lower() in ("success", "")
        if not ok or "data" not in payload:
            is_auth = path.startswith(("/auth/", "/iot-auth/"))
            detail = "" if is_auth or not message else f"：{message}"
            raise RuntimeError(f"App 接口返回失败（{path}，code={code}）{detail}")
        return payload

    def login(self) -> dict[str, Any]:
        email, phone, area = normalize_login_identity(self.account, self.area_code)
        body_dict: dict[str, Any] = {
            "password": base64.b64encode(self.password.encode("utf-8")).decode("ascii"),
            "scene": "IOT_APP",
            "userType": "ECOFLOW",
        }
        if email:
            body_dict["email"] = email
        else:
            body_dict["phone"] = phone
            body_dict["areaCode"] = area

        payload = self._request(
            "POST",
            "/auth/login",
            json.dumps(body_dict).encode("utf-8"),
            {"lang": "en_US", "Content-Type": "application/json", "User-Agent": "ecoflow-ups-monitor/2.0"},
        )
        data = payload.get("data") or {}
        self.token = str(data["token"])
        self.user_id = str(data["user"]["userId"])
        self.user_name = str(data["user"].get("name", ""))
        return data

    def certification(self) -> dict[str, Any]:
        if not self.token:
            raise RuntimeError("尚未登录")
        body = urllib.parse.urlencode({"userId": self.user_id or ""}).encode("utf-8")
        payload = self._request(
            "GET",
            "/iot-auth/app/certification",
            body,
            {
                "lang": "en_US",
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
                "User-Agent": "ecoflow-ups-monitor/2.0",
            },
        )
        return payload.get("data") or {}


class AppMqttSource(BaseSource):
    """通过 EcoFlow App 账号登录云端并订阅 MQTT 遥测的数据源。"""

    def __init__(
        self,
        host: str,
        account: str,
        password: str,
        sn: str,
        area_code: str = "86",
        timeout: int = 20,
        decoder: ProtoDecoder | None = None,
        log_fn: Callable[[str, str], None] | None = None,
    ):
        self.host = host
        self.account = account
        self.password = password
        self.sn = sn
        self.area_code = area_code
        self.timeout = timeout
        self.decoder = decoder or ProtoDecoder()
        self._log_fn = log_fn

        self.client: EcoFlowAppClient | None = None
        self.mqtt: MqttClient | None = None
        self.latest: dict[str, Any] = {}
        self._field_received_at: dict[str, float] = {}
        self._live: dict[str, Any] = {}
        self._live_received_at: dict[str, float] = {}
        self._live_frames: list[dict[str, Any]] = []
        self._read_sequence = 0
        self._decoded_count = 0
        self._connection_id = 0
        self._lock = threading.Lock()
        self._new_data = threading.Event()
        self._new_live_data = threading.Event()
        self._last_get = 0.0

    @property
    def name(self) -> str:
        return "app"

    @property
    def sequence_id(self) -> int:
        return self._read_sequence

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log_fn is not None:
            self._log_fn(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    @property
    def topic_property(self) -> str:
        return f"/app/device/property/{self.sn}"

    def topic_get(self) -> str:
        uid = self.client.user_id if self.client else ""
        return f"/app/{uid}/{self.sn}/thing/property/get"

    def topic_get_reply(self) -> str:
        uid = self.client.user_id if self.client else ""
        return f"/app/{uid}/{self.sn}/thing/property/get_reply"

    def start(self) -> None:
        self.client = EcoFlowAppClient(self.host, self.account, self.password, self.timeout, self.area_code)
        self.client.login()
        cert = self.client.certification()

        mqtt_host = str(cert["url"])
        mqtt_port = int(cert["port"])
        mqtt_user = str(cert["certificateAccount"])
        mqtt_pass = str(cert["certificatePassword"])
        client_id = f"ANDROID_{uuid.uuid4().hex.upper()}_{self.client.user_id}"

        self.mqtt = MqttClient(
            host=mqtt_host,
            port=mqtt_port,
            client_id=client_id,
            username=mqtt_user,
            password=mqtt_pass,
            use_tls=mqtt_port != 1883,
            on_message=self._on_message,
            log=self.log,
            on_auth_failure=self._refresh_credentials,
        )
        self.mqtt.connect(timeout=20.0)
        self.mqtt.subscribe(self.topic_property, 0)
        self.mqtt.subscribe(self.topic_get_reply(), 0)
        self.mqtt.start()

    def _refresh_credentials(self) -> None:
        if not self.client or not self.mqtt:
            return
        self.log("MQTT 认证失效，尝试重新登录并续期凭据", "WARN")
        refreshed = EcoFlowAppClient(self.host, self.account, self.password, self.timeout, self.area_code)
        refreshed.login()
        cert = refreshed.certification()
        new_host = str(cert["url"]).strip()
        new_port = int(cert["port"])
        new_user = str(cert["certificateAccount"])
        new_pass = str(cert["certificatePassword"])
        if not new_host or not (1 <= new_port <= 65535) or not new_user or not new_pass:
            raise RuntimeError("刷新后的 MQTT 凭据不完整")
        with self.mqtt._lock:
            self.mqtt.host = new_host
            self.mqtt.port = new_port
            self.mqtt.username = new_user
            self.mqtt.password = new_pass
            self.mqtt.use_tls = new_port != 1883
            self.client = refreshed
        self.log("MQTT 凭证已更新")

    def _on_message(self, topic: str, payload: bytes) -> None:
        decoded = decode_river3_payload(self.decoder, payload)
        if not decoded:
            try:
                obj = json.loads(payload.decode("utf-8", "replace"))
                if isinstance(obj, dict):
                    quota = obj.get("quotaMap") or (obj.get("data") or {}).get("quotaMap")
                    if isinstance(quota, dict):
                        decoded = quota
            except Exception:
                pass
        if not decoded:
            return

        with self._lock:
            if self.mqtt and self.mqtt.connection_id != self._connection_id:
                self.latest.clear()
                self._field_received_at.clear()
                self._live.clear()
                self._live_received_at.clear()
                self._live_frames.clear()
                self._connection_id = self.mqtt.connection_id
            self.latest.update(decoded)
            now = time.monotonic()
            received_at = dict.fromkeys(decoded, now)
            self._field_received_at.update(received_at)
            if topic == self.topic_property:
                self._live.update(decoded)
                self._live_received_at.update(received_at)
                self._live_frames.append(dict(decoded))
                if len(self._live_frames) > 64:
                    del self._live_frames[:-64]
                self._new_live_data.set()
            self._decoded_count += 1
            self._new_data.set()

    def request_refresh(self) -> None:
        if not self.mqtt or not self.mqtt.connected:
            return
        payload = json.dumps({"version": "1.1", "moduleType": 0, "operateType": "latestQuotas", "params": {}})
        try:
            self.mqtt.publish(self.topic_get(), payload)
            self._last_get = time.monotonic()
        except Exception as exc:
            self.log(f"发送刷新请求失败：{exc}", "WARN")

    def read_sample(self, wait: float = 5.0, *, live_only: bool = False) -> TelemetrySample | None:
        event = self._new_live_data if live_only else self._new_data
        if not live_only and not event.is_set() and time.monotonic() - self._last_get > 30:
            self.request_refresh()
        event.wait(wait)
        with self._lock:
            event.clear()
            if not live_only:
                self._new_live_data.clear()
            self._read_sequence = self._decoded_count
            return self._snapshot(live_only, consume_intervening=live_only)

    def peek_sample(self, *, live_only: bool = False) -> TelemetrySample | None:
        with self._lock:
            return self._snapshot(live_only, consume_intervening=False)

    def _snapshot(self, live_only: bool, *, consume_intervening: bool = False) -> TelemetrySample | None:
        if self.mqtt and (not self.mqtt.connected or self.mqtt.connection_id != self._connection_id):
            if consume_intervening:
                self._live_frames.clear()
            return None
        data = self._live if live_only else self.latest
        timestamps = self._live_received_at if live_only else self._field_received_at
        intervening: tuple[dict[str, Any], ...] = ()
        if consume_intervening:
            if len(self._live_frames) > 1:
                intervening = tuple(self._live_frames[:-1])
            self._live_frames.clear()
        return TelemetrySample(dict(data), dict(timestamps), self._connection_id, intervening) if data else None

    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        sample = self.read_sample(wait)
        return (sample.current(time.monotonic()) or None) if sample else None

    def stop(self) -> None:
        self._new_data.set()
        self._new_live_data.set()
        if self.mqtt:
            self.mqtt.stop()

    def is_healthy(self) -> bool:
        return self.mqtt is not None and self.mqtt.connected
