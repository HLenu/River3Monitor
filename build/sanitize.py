"""打包后净化与隐私校验：

1) 删除 dist 里任何个人数据/测试残留（config.toml、logs、state、备份、缓存）
2) 读取「本地真实 config.toml」的关键信息（序列号/账号/手机号），在打包产物里全文搜索，
   文本匹配命中或校验失败就退出；二进制不在扫描范围内。

用法：python build/sanitize.py [dist目录] [真实config路径]
"""

from __future__ import annotations

import re
import shutil
import sys
import tomllib
from pathlib import Path

PROJECT = Path(__file__).resolve().parent.parent
DIST = Path(sys.argv[1]) if len(sys.argv) > 1 else PROJECT / "dist" / "River3Monitor"
REAL_CONFIG = Path(sys.argv[2]) if len(sys.argv) > 2 else PROJECT / "config.toml"

# 必须从产物中删除的路径（相对 dist 根）
FORBIDDEN_PATHS = [
    "config.toml", "config.toml.bak", "state", "logs", "work", "work_hist_probe",
    "dist", "build", "__pycache__", "界面预览.png",
]
FORBIDDEN_GLOBS = ["*.bak", "*.bak.*", "*.log", "*.csv", "quota_*.json", "_ble_scan.json",
                   "ble_result.json", "smtp_received.json", "_gui_*.toml", "work_*.toml"]


SENSITIVE_KEYS = {
    "device_sn", "app_email", "app_password", "app_area_code", "username", "password",
    "access_key", "secret_key", "address", "name", "user_id", "sn",
    "webhook", "url", "urls", "keyword", "sendkey", "token", "key", "bot_token", "chat_id", "to", "from",
    "topic",
}


def _walk(node, path: str = "") -> list[str]:
    found: list[str] = []
    if isinstance(node, list):
        for value in node:
            found += _walk(value, path)
    elif isinstance(node, dict):
        for key, value in node.items():
            if isinstance(value, dict):
                found += _walk(value, f"{path}{key}.")
            elif isinstance(value, list):
                if key in SENSITIVE_KEYS:
                    for item in value:
                        if isinstance(item, str) and len(item) >= 5:
                            found.append(item)
                        elif isinstance(item, (dict, list)):
                            found += _walk(item, f"{path}{key}.")
                else:
                    found += _walk(value, f"{path}{key}.")
            elif isinstance(value, str) and key in SENSITIVE_KEYS and len(value) >= 5:
                found.append(value)
    return found


def collect_secrets() -> list[str]:
    """缺少私人配置时只做结构净化；已有配置读取或解密失败必须中止。"""
    if not REAL_CONFIG.exists():
        return []
    try:
        data = tomllib.loads(REAL_CONFIG.read_text(encoding="utf-8"))
    except Exception as exc:
        raise ValueError(f"真实配置读取失败（{type(exc).__name__}）") from None
    values = _walk(data)
    ignore_prefixes = ("api.ecoflow.com", "api-e.", "api-a.", "api-cn.", "RIVER", "睿3")
    out = []
    for value in values:
        if value.startswith("dpapi:"):
            try:
                sys.path.insert(0, str(PROJECT))
                import ecoflow_secrets
                value = ecoflow_secrets.unprotect(value)
            except Exception as exc:
                raise ValueError(f"敏感配置解密失败（{type(exc).__name__}）") from None
            if not value or value.startswith("dpapi:"):
                raise ValueError("敏感配置解密失败，不能完成隐私校验")
        if value.startswith(ignore_prefixes):
            continue
        if value.strip().lower() in {"auto", "true", "false", "ef-r3", "+86", "86", "ssl", "none", "starttls", ""}:
            continue
        out.append(value)
    return out


def clean() -> list[str]:
    removed: list[str] = []
    if not DIST.exists():
        print(f"[净化] 目标不存在：{DIST}")
        return removed
    for rel in FORBIDDEN_PATHS:
        path = DIST / rel
        if path.is_dir():
            shutil.rmtree(path, ignore_errors=True)
            removed.append(rel + "/")
        elif path.exists():
            path.unlink()
            removed.append(rel)
    for pattern in FORBIDDEN_GLOBS:
        for path in DIST.rglob(pattern):
            try:
                if path.is_dir():
                    shutil.rmtree(path, ignore_errors=True)
                else:
                    path.unlink()
                removed.append(str(path.relative_to(DIST)))
            except Exception:
                pass
    for cache in DIST.rglob("__pycache__"):
        shutil.rmtree(cache, ignore_errors=True)
        removed.append(str(cache.relative_to(DIST)))
    return removed


def verify(secrets: list[str]) -> list[str]:
    """校验禁止路径及已知敏感值的文本匹配；二进制不在文本扫描范围内。"""
    if not DIST.is_dir():
        raise ValueError("产物目录不存在，不能完成校验")
    hits: list[str] = []
    forbidden = [DIST / rel for rel in FORBIDDEN_PATHS]
    for pattern in FORBIDDEN_GLOBS:
        forbidden.extend(DIST.rglob(pattern))
    forbidden.extend(DIST.rglob("__pycache__"))
    for path in forbidden:
        if path.exists():
            hits.append(f"{path.relative_to(DIST)} 仍存在禁止分发的数据")
    patterns = [re.compile(re.escape(value), re.IGNORECASE) for value in secrets]
    if not patterns:
        return hits
    for path in DIST.rglob("*"):
        if not path.is_file():
            continue
        if path.suffix.lower() in {".pyc", ".pyd", ".dll", ".exe", ".ico", ".png", ".zip"}:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="ignore")
        except Exception as exc:
            hits.append(f"{path.relative_to(DIST)} 无法读取（{type(exc).__name__}）")
            continue
        if any(pattern.search(text) for pattern in patterns):
            hits.append(f"{path.relative_to(DIST)} 含已知敏感值")
    return hits


def main() -> int:
    print(f"[隐私] 目标目录：{DIST}")
    try:
        removed = clean()
        print(f"[隐私] 已删除 {len(removed)} 项：" + ("、".join(removed[:8]) if removed else "（无）"))
        secrets = collect_secrets()
        print(f"[隐私] 待校验敏感串：{len(secrets)} 条")
        hits = verify(secrets)
    except Exception as exc:
        print(f"[隐私] 校验无法完成（{type(exc).__name__}），已中止打包")
        return 1
    if hits:
        print("[隐私] 校验失败：")
        for hit in hits:
            print("   -", hit)
        return 1
    if secrets:
        print("[隐私] 净化及已知敏感值文本校验通过（二进制不在扫描范围内）")
    else:
        print("[隐私] 净化通过；没有可比对的真实敏感值，未执行敏感值文本匹配")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
