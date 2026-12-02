from __future__ import annotations

import hashlib
import hmac
import json
import random
import time
import urllib.error
import urllib.request
from typing import Any

from ecoflow.sources.base import BaseSource


class ApiError(Exception):
    def __init__(self, message: str, code: str | None = None, http_status: int | None = None):
        super().__init__(message)
        self.code = code
        self.http_status = http_status


def flatten_quota(data: Any, sn: str) -> dict[str, Any]:
    if not isinstance(data, dict):
        return {}
    flat: dict[str, Any] = {}

    def walk(node: Any, prefix: str = "") -> None:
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
    short: dict[str, Any] = {}
    for k, v in flat.items():
        parts = k.split(".")
        if len(parts) > 2:
            short[".".join(parts[-2:])] = v
    for k, v in short.items():
        flat.setdefault(k, v)
    return flat


class EcoFlowClient:
    """EcoFlow 开放平台客户端（签名：HMAC-SHA256）。"""

    def __init__(self, host: str, access_key: str, secret_key: str, timeout: int = 20):
        self.host = host.strip()
        self.access_key = access_key.strip()
        self.secret_key = secret_key.strip()
        self.timeout = timeout
        self.base_url = f"https://{self.host}/iot-open/sign"

    def _sign(self, params: dict[str, str], nonce: str, timestamp: str) -> tuple[str, str]:
        params_str = "&".join(f"{k}={v}" for k, v in sorted(params.items(), key=lambda kv: kv[0]))
        target = f"accessKey={self.access_key}&nonce={nonce}&timestamp={timestamp}"
        if params_str:
            target = params_str + "&" + target
        sign = hmac.new(self.secret_key.encode("utf-8"), target.encode("utf-8"), hashlib.sha256).hexdigest()
        return sign, params_str

    def call(self, endpoint: str, params: dict[str, str] | None = None) -> dict[str, Any]:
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
                "User-Agent": "ecoflow-ups-monitor/2.0",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                body = resp.read().decode("utf-8", "replace")
                status = resp.status
        except urllib.error.HTTPError as exc:
            try:
                body = exc.read(4096).decode("utf-8", "replace") if exc.fp else ""
            finally:
                exc.close()
            raise ApiError(f"HTTP {exc.code}: {body[:200]}", http_status=exc.code) from exc
        except Exception as exc:
            raise ApiError(f"网络请求失败：{exc}") from exc

        try:
            payload = json.loads(body)
        except json.JSONDecodeError as exc:
            raise ApiError(f"响应非合法 JSON：{body[:200]}") from exc

        code = payload.get("code")
        message = str(payload.get("message", ""))
        ok = (code is None or str(code) in ("0", "None")) and message.lower() in ("success", "")
        if not ok:
            raise ApiError(message or "开放平台接口返回失败", code=None if code is None else str(code), http_status=status)
        return payload

    def device_list(self) -> list[dict[str, Any]]:
        data = self.call("/device/list").get("data")
        return list(data or [])

    def quota_all(self, sn: str) -> dict[str, Any]:
        data = self.call("/device/quota/all", {"sn": sn}).get("data")
        return flatten_quota(data, sn)


def pick_device(client: EcoFlowClient, cfg: Any, log: Any = None) -> dict[str, Any]:
    devices = client.device_list()
    if not devices:
        raise ApiError("账号下未发现任何设备")
    wanted_sn = getattr(cfg, "device_sn", None) or (cfg.get("ecoflow.device_sn") if hasattr(cfg, "get") else None)
    if wanted_sn:
        for d in devices:
            if d.get("sn") == wanted_sn:
                return d
        raise ApiError(f"指定 SN={wanted_sn} 的设备不存在")
    return devices[0]


class PublicOpenApiSource(BaseSource):
    """EcoFlow 开发者开放平台数据源。"""

    def __init__(self, host: str, access_key: str, secret_key: str, sn: str, timeout: int = 20):
        self.client = EcoFlowClient(host, access_key, secret_key, timeout)
        self.sn = sn

    @property
    def name(self) -> str:
        return "public"

    def start(self) -> None:
        pass

    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        return self.client.quota_all(self.sn)

    def stop(self) -> None:
        pass
