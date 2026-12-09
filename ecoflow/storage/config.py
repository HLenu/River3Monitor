from __future__ import annotations

import json
import os
from tempfile import NamedTemporaryFile
from pathlib import Path
from typing import Any

from ecoflow.storage import secrets

try:
    import tomllib
except ModuleNotFoundError:  # pragma: no cover
    import tomli as tomllib  # type: ignore

DEFAULT_CONFIG: dict[str, Any] = {
    "ecoflow": {
        "source": "auto",
        "app_email": "",
        "app_password": "",
        "app_area_code": "86",
        "access_key": "",
        "secret_key": "",
        "host": "api.ecoflow.com",
        "device_sn": "",
        "device_name_match": "RIVER 3",
        "app_host": "",
    },
    "monitor": {
        "poll_seconds": 10,
        "confirm_samples": 2,
        "grid_rule": "auto",
        "ac_vol_threshold": 100,
        "ac_power_threshold": 5,
        "low_battery_thresholds": [50, 30, 20, 10],
        "capacity_wh": 245,
        "low_battery_only_on_outage": True,
        "low_battery_hysteresis": 3,
        "auto_safe_threshold": True,
        "repeat_low_battery_minutes": 10,
        "repeat_outage_minutes": 30,
        "notify_recovery": True,
        "notify_on_start": False,
        "notify_device_offline_after": 5,
        "quiet_hours": "",
        "quiet_hours_min_soc": 10,
        "log_file": "logs/monitor.log",
        "state_file": "state/monitor_state.json",
        "history_file": "logs/history.csv",
        "digest_hour": 9,
        "http_timeout": 20,
    },
    "safety": {
        "auto_shutdown": False,
        "shutdown_at_soc": 10,
        "only_on_outage": True,
        "grace_seconds": 60,
        "dry_run": False,
        "cancel_on_power_restored": True,
        "command": "",
        "cancel_command": "",
    },
    "web": {
        "enabled": False,
        "port": 8765,
        "token": "",
        "bind": "127.0.0.1",
    },
    "heartbeat": {
        "enabled": False,
        "port": 9999,
        "timeout_seconds": 3,
        "allowed_senders": [],
        "token": "",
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
        "smtp": {
            "host": "",
            "port": 465,
            "security": "ssl",
            "username": "",
            "password": "",
            "from": "",
            "to": "",
            "subject_prefix": "[睿3 监控] ",
        },
        "windows_toast": {"enabled": False},
        "apprise": {"urls": []},
    },
    "ble": {
        "address": "",
        "name": "",
        "user_id": "",
        "enabled": False,
    },
    "ui": {
        "theme": "auto",
        "effects": "smooth",
        "mini_bar": False,
        "mini_bar_pos": "",
        "close_to_tray": True,
    },
}


def deep_merge(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    out = dict(base)
    for k, v in (overlay or {}).items():
        if isinstance(v, dict) and isinstance(out.get(k), dict):
            out[k] = deep_merge(out[k], v)
        else:
            out[k] = v
    return out


def toml_value(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(v) for v in value) + "]"
    return json.dumps(str(value), ensure_ascii=False)


def dump_toml(data: dict[str, Any]) -> str:
    """序列化字典为标准清晰的 TOML 格式。"""
    lines: list[str] = []
    scalars = {k: v for k, v in data.items() if not isinstance(v, (dict, list)) or (isinstance(v, list) and not (v and isinstance(v[0], dict)))}
    for key, value in scalars.items():
        lines.append(f"{key} = {toml_value(value)}")

    # 顶层表
    for table, body in data.items():
        if isinstance(body, dict):
            lines.append("")
            lines.append(f"[{table}]")
            for key, value in body.items():
                if not isinstance(value, dict):
                    lines.append(f"{key} = {toml_value(value)}")
            for sub, sub_body in body.items():
                if isinstance(sub_body, dict):
                    lines.append("")
                    lines.append(f"[{table}.{sub}]")
                    for key, value in sub_body.items():
                        lines.append(f"{key} = {toml_value(value)}")
        elif isinstance(body, list) and body and isinstance(body[0], dict):
            for item in body:
                lines.append("")
                lines.append(f"[[{table}]]")
                for key, value in item.items():
                    lines.append(f"{key} = {toml_value(value)}")

    return "\n".join(lines).strip() + "\n"


def atomic_write_text(path: Path, text: str) -> None:
    file = NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False)
    temp_path = Path(file.name)
    try:
        with file:
            file.write(text)
        os.replace(temp_path, path)
    finally:
        temp_path.unlink(missing_ok=True)


class Config:
    def __init__(self, data: dict[str, Any], base_dir: Path):
        self.data = data
        self.base_dir = base_dir
        self.config_path = (base_dir / "config.toml").resolve()
        self.revision: tuple[int, int] | None = None

    @classmethod
    def load(cls, path: Path) -> Config:
        if not path.exists():
            path.parent.mkdir(parents=True, exist_ok=True)
            default_text = dump_toml(json.loads(json.dumps(DEFAULT_CONFIG)))
            atomic_write_text(path, default_text)

        with path.open("rb") as fh:
            user_cfg = tomllib.load(fh)
            stat = os.fstat(fh.fileno())

        # 解密敏感字段
        try:
            secrets.decrypt_config_dict(user_cfg)
        except Exception:
            pass

        # 旧配置先迁移，再合并默认值；显式新字段优先（包括空字符串）。
        monitor = user_cfg.setdefault("monitor", {})
        if isinstance(monitor, dict):
            if "battery_wh" in monitor:
                monitor.setdefault("capacity_wh", monitor["battery_wh"])
            quiet_hours = user_cfg.get("quiet_hours", {})
            if isinstance(quiet_hours, dict):
                if "time_range" in quiet_hours:
                    monitor.setdefault("quiet_hours", quiet_hours["time_range"])
                if "min_soc" in quiet_hours:
                    monitor.setdefault("quiet_hours_min_soc", quiet_hours["min_soc"])

        merged = deep_merge(DEFAULT_CONFIG, user_cfg)
        cfg = cls(merged, path.parent)
        cfg.config_path = path.resolve()
        cfg.revision = (stat.st_mtime_ns, stat.st_size)
        return cfg

    def save(self, path: Path | None = None) -> None:
        target = path or (self.base_dir / "config.toml")
        target.parent.mkdir(parents=True, exist_ok=True)
        # 深拷贝以防修改运行期字典
        to_save = json.loads(json.dumps(self.data))
        secrets.encrypt_config_dict(to_save, strict=True)
        atomic_write_text(target, dump_toml(to_save))

    def get(self, dotted_path: str, default: Any = None) -> Any:
        cur: Any = self.data
        for part in dotted_path.split("."):
            if not isinstance(cur, dict) or part not in cur:
                return default
            cur = cur[part]
        return cur

    def path(self, rel: str) -> Path:
        p = Path(rel)
        return p if p.is_absolute() else (self.base_dir / p)

    # --- 常用属性快捷访问 ---
    @property
    def host(self) -> str:
        return str(self.get("ecoflow.host", "api.ecoflow.com")).strip()

    @property
    def app_host(self) -> str:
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
