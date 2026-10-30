"""配置持久化管理：读取、自动解密、保存前 DPAPI 加密与备份。"""

from __future__ import annotations

import json
import shutil
import time
from pathlib import Path

from app import resources
from ecoflow.storage.config import DEFAULT_CONFIG, Config, deep_merge, dump_toml
from ecoflow.storage.secrets import encrypt_config_dict


class ConfigStore:
    def __init__(self, path: Path | None = None):
        self.path = Path(path) if path else resources.config_path()
        self.base_dir = self.path.parent

    def ensure_exists(self) -> None:
        if self.path.exists():
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        merged = json.loads(json.dumps(DEFAULT_CONFIG))
        self.path.write_text(dump_toml(merged), encoding="utf-8")

    def load(self) -> dict:
        """返回已合并默认值且解密的配置字典。"""
        self.ensure_exists()
        cfg = Config.load(self.path)
        return cfg.data

    def load_object(self) -> Config:
        self.ensure_exists()
        return Config.load(self.path)

    def raw_on_disk(self) -> dict:
        import tomllib

        if not self.path.exists():
            return {}
        try:
            return tomllib.loads(self.path.read_text(encoding="utf-8"))
        except Exception:
            return {}

    def save(self, data: dict, *, backup: bool = True) -> Path:
        """保存配置：合并磁盘其它键 → DPAPI 加密敏感字段 → 写入（带时间戳备份）。"""
        merged = deep_merge(self.raw_on_disk(), data)
        try:
            encrypt_config_dict(merged)
        except Exception:
            pass
        if backup and self.path.exists():
            stamp = time.strftime("%Y%m%d_%H%M%S")
            backup_path = self.path.with_suffix(f".toml.{stamp}.bak")
            try:
                shutil.copy2(self.path, backup_path)
            except Exception:
                pass
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(dump_toml(merged), encoding="utf-8")
        return self.path

    @staticmethod
    def get(data: dict, dotted: str, default=None):
        node = data
        for part in dotted.split("."):
            if not isinstance(node, dict) or part not in node:
                return default
            node = node[part]
        return node

    @staticmethod
    def set(data: dict, dotted: str, value) -> None:
        parts = dotted.split(".")
        node = data
        for part in parts[:-1]:
            node = node.setdefault(part, {})
        node[parts[-1]] = value
