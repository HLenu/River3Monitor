from __future__ import annotations

import base64
import ctypes
import ctypes.wintypes as wt
import sys
from typing import Any

PREFIX = "dpapi:"

# 需要就地加密保护的配置键路径（点分隔）
SECRET_PATHS = (
    "ecoflow.app_password",
    "ecoflow.access_key",
    "ecoflow.secret_key",
    "push.smtp.password",
    "push.wecom.webhook",
    "push.dingtalk.webhook",
    "push.feishu.webhook",
    "push.serverchan.sendkey",
    "push.pushplus.token",
    "push.bark.key",
    "push.ntfy.token",
    "push.telegram.bot_token",
    "push.webhook.url",
)


class _DataBlob(ctypes.Structure):
    _fields_ = [("cbData", wt.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]


def _blob(data: bytes) -> _DataBlob:
    buffer = ctypes.create_string_buffer(data, len(data))
    return _DataBlob(len(data), ctypes.cast(buffer, ctypes.POINTER(ctypes.c_char)))


def available() -> bool:
    return sys.platform == "win32"


def protect(text: str) -> str:
    """明文 → dpapi:xxx（非 Windows 或失败时原样返回）。"""
    if not text or not available() or text.startswith(PREFIX):
        return text
    try:
        blob_in = _blob(text.encode("utf-8"))
        blob_out = _DataBlob()
        if not ctypes.windll.crypt32.CryptProtectData(
            ctypes.byref(blob_in), None, None, None, None, 0, ctypes.byref(blob_out)
        ):
            return text
        try:
            raw = ctypes.string_at(blob_out.pbData, blob_out.cbData)
        finally:
            ctypes.windll.kernel32.LocalFree(blob_out.pbData)
        return PREFIX + base64.b64encode(raw).decode("ascii")
    except Exception:
        return text


def unprotect(text: str) -> str:
    """dpapi:xxx → 明文（非加密串原样返回）。"""
    if not text or not isinstance(text, str) or not text.startswith(PREFIX):
        return text
    if not available():
        return ""
    try:
        raw = base64.b64decode(text[len(PREFIX):])
        blob_in = _blob(raw)
        blob_out = _DataBlob()
        if not ctypes.windll.crypt32.CryptUnprotectData(
            ctypes.byref(blob_in), None, None, None, None, 0, ctypes.byref(blob_out)
        ):
            return ""
        try:
            data = ctypes.string_at(blob_out.pbData, blob_out.cbData)
        finally:
            ctypes.windll.kernel32.LocalFree(blob_out.pbData)
        return data.decode("utf-8", "replace")
    except Exception:
        return ""


def _walk(container: dict[str, Any], path: str, fn) -> None:
    parts = path.split(".")
    node = container
    for part in parts[:-1]:
        if not isinstance(node.get(part), dict):
            return
        node = node[part]
    key = parts[-1]
    if isinstance(node, dict) and isinstance(node.get(key), str):
        node[key] = fn(node[key])


def encrypt_config_dict(data: dict[str, Any]) -> dict[str, Any]:
    """就地加密所有敏感字段。"""
    for path in SECRET_PATHS:
        _walk(data, path, protect)
    return data


def decrypt_config_dict(data: dict[str, Any]) -> dict[str, Any]:
    """就地解密所有敏感字段。"""
    for path in SECRET_PATHS:
        _walk(data, path, unprotect)
    return data


encrypt_string = protect
decrypt_string = unprotect


def self_test() -> int:
    if not available():
        print("非 Windows 平台：加密功能不可用（会按明文处理），跳过测试")
        return 0
    sample = "p@ssw0rd-测试-123"
    enc = protect(sample)
    if not enc.startswith(PREFIX) or unprotect(enc) != sample:
        print("FAIL - DPAPI 加解密往返失败")
        return 1
    cfg = {"ecoflow": {"app_password": sample}, "push": {"smtp": {"password": sample}}}
    encrypt_config_dict(cfg)
    if not cfg["ecoflow"]["app_password"].startswith(PREFIX):
        print("FAIL - encrypt_config_dict 未生效")
        return 1
    decrypt_config_dict(cfg)
    if cfg["ecoflow"]["app_password"] != sample:
        print("FAIL - decrypt_config_dict 还原失败")
        return 1
    print("配置加密自检通过（DPAPI 加解密往返 + 配置字典往返）")
    return 0

