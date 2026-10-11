#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# 配置里的敏感字段加密（Windows DPAPI：只有本机当前用户能解开，无需管理密钥）。
# 非 Windows 或调用失败时自动退回明文，保证不影响使用。
#
# 用法：ecoflow_monitor.py encrypt-config   → 把 config.toml 里的密码/密钥就地加密（先备份）

from __future__ import annotations

import base64
import ctypes
import ctypes.wintypes as wt
import sys

PREFIX = "dpapi:"

# 需要加密的配置路径（点号表示层级）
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
    """明文 → dpapi:xxx（失败或非 Windows 时原样返回）。"""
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
    """dpapi:xxx → 明文（不是加密串则原样返回）。"""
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


def _walk(container: dict, path: str, fn) -> None:
    parts = path.split(".")
    node = container
    for part in parts[:-1]:
        if not isinstance(node.get(part), dict):
            return
        node = node[part]
    key = parts[-1]
    if isinstance(node, dict) and isinstance(node.get(key), str):
        node[key] = fn(node[key])


def encrypt_config_dict(data: dict) -> dict:
    """就地加密所有敏感字段（返回同一个 dict）。"""
    for path in SECRET_PATHS:
        _walk(data, path, protect)
    return data


def decrypt_config_dict(data: dict) -> dict:
    """就地解密所有敏感字段；解不开（换了机器/用户）时置空并提示。"""
    broken = []

    def safe(value: str) -> str:
        if not value.startswith(PREFIX):
            return value
        plain = unprotect(value)
        if not plain:
            broken.append(value[:12] + "…")
        return plain

    for path in SECRET_PATHS:
        _walk(data, path, safe)
    if broken:
        print(
            f"[WARN] 有 {len(broken)} 个加密字段无法解密（可能换了电脑或换了 Windows 用户）："
            "请在界面里重新填一次密码/密钥。",
            file=sys.stderr,
        )
    return data


def self_test() -> int:
    problems = []
    if not available():
        print("非 Windows 平台：加密功能不可用（会按明文处理），跳过测试")
        return 0
    sample = "p@ssw0rd-测试-123"
    enc = protect(sample)
    if not enc.startswith(PREFIX):
        problems.append("protect 未返回加密串")
    elif unprotect(enc) != sample:
        problems.append("加解密往返不一致")
    if protect("") != "" or unprotect("plain") != "plain":
        problems.append("空值/明文透传异常")
    if protect(enc) != enc:
        problems.append("重复加密未幂等")
    cfg = {"ecoflow": {"app_password": sample}, "push": {"smtp": {"password": sample}}}
    encrypt_config_dict(cfg)
    if not cfg["ecoflow"]["app_password"].startswith(PREFIX):
        problems.append("encrypt_config_dict 未生效")
    decrypt_config_dict(cfg)
    if cfg["ecoflow"]["app_password"] != sample or cfg["push"]["smtp"]["password"] != sample:
        problems.append("decrypt_config_dict 还原失败")
    if problems:
        for item in problems:
            print("FAIL -", item)
        return 1
    print("配置加密自检通过（DPAPI 加解密往返 + 配置字典往返）")
    return 0


if __name__ == "__main__":
    raise SystemExit(self_test())
