"""配置读写：复用 ecoflow_monitor 的加载逻辑（含 DPAPI 解密），保存时重新加密。"""

from __future__ import annotations

import json
import shutil
import time
from pathlib import Path

from app import resources

import ecoflow_monitor as em


class ConfigStore:
    def __init__(self, path: Path | None = None):
        self.path = Path(path) if path else resources.config_path()
        self.base_dir = self.path.parent

    # -- 读取 --------------------------------------------------------------
    def ensure_exists(self) -> None:
        if self.path.exists():
            return
        merged = json.loads(json.dumps(em.DEFAULT_CONFIG))
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(em._dump_toml(merged), encoding="utf-8")

    def load(self) -> dict:
        """返回含默认值、已解密的配置字典；文件不存在时先创建。"""
        self.ensure_exists()
        cfg = em.Config.load(self.path)
        return cfg.data

    def load_object(self) -> em.Config:
        self.ensure_exists()
        return em.Config.load(self.path)

    def raw_on_disk(self) -> dict:
        import tomllib

        if not self.path.exists():
            return {}
        try:
            return tomllib.loads(self.path.read_text(encoding="utf-8"))
        except Exception:
            return {}

    # -- 保存 --------------------------------------------------------------
    def save(self, data: dict, *, backup: bool = True) -> Path:
        """保存配置：合并磁盘上的其它键 → 加密敏感字段 → 写回（先备份）。"""
        merged = em._deep_merge(self.raw_on_disk(), data)
        try:
            import ecoflow_secrets

            ecoflow_secrets.encrypt_config_dict(merged)
        except Exception:
            pass
        if backup and self.path.exists():
            stamp = time.strftime("%Y%m%d_%H%M%S")
            shutil.copy2(self.path, self.path.with_suffix(f".toml.{stamp}.bak"))
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(em._dump_toml(merged), encoding="utf-8")
        return self.path

    # -- 便捷访问 ----------------------------------------------------------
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
