"""配置持久化管理：读取、自动解密、保存前 DPAPI 加密与备份。"""

from __future__ import annotations

import os
import tempfile
import time
import tomllib
from copy import deepcopy
from pathlib import Path

from app import resources
from ecoflow.storage.config import DEFAULT_CONFIG, Config, deep_merge, dump_toml
from ecoflow.storage.secrets import PREFIX, SECRET_PATHS, decrypt_config_dict, encrypt_config_dict


class ConfigStore:
    def __init__(self, path: Path | None = None):
        self.path = Path(path) if path else resources.config_path()
        self.base_dir = self.path.parent

    def ensure_exists(self) -> None:
        if self.path.exists():
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._atomic_write(self.path, dump_toml(DEFAULT_CONFIG).encode("utf-8"))

    def load(self) -> dict:
        """返回已合并默认值且解密的配置字典。"""
        self.ensure_exists()
        cfg = Config.load(self.path)
        return deepcopy(cfg.data)

    def load_object(self) -> Config:
        self.ensure_exists()
        return Config.load(self.path)

    def save(self, data: dict, *, backup: bool = True) -> Path:
        try:
            original = self.path.read_bytes()
        except FileNotFoundError:
            original = None
        raw = tomllib.loads(original.decode("utf-8")) if original is not None else {}
        merged = deep_merge(raw, deepcopy(data))
        def _is_plaintext_secret(value) -> bool:
            if isinstance(value, str):
                return bool(value) and not value.startswith(PREFIX)
            if isinstance(value, list):
                return any(isinstance(item, str) and item and not item.startswith(PREFIX) for item in value)
            return False

        has_plaintext = any(
            _is_plaintext_secret(self.get(raw, key)) for key in SECRET_PATHS
        )
        if original is not None and (os.name != "nt" or not has_plaintext):
            if merged == decrypt_config_dict(deepcopy(raw)):
                return self.path

        encrypt_config_dict(merged, strict=True)
        content = dump_toml(merged).encode("utf-8")
        if content == original:
            return self.path

        self.path.parent.mkdir(parents=True, exist_ok=True)
        if backup and original is not None and not has_plaintext:
            stamp = time.strftime("%Y%m%d_%H%M%S")
            backup_path = self.path.with_suffix(f".toml.{stamp}_{time.time_ns()}.bak")
            self._atomic_write(backup_path, original)
        self._atomic_write(self.path, content)
        backups = sorted(self.path.parent.glob(f"{self.path.stem}.toml.*.bak"), reverse=True)
        for old in backups[3:]:
            old.unlink(missing_ok=True)
        return self.path

    @staticmethod
    def _atomic_write(path: Path, content: bytes) -> None:
        tmp = tempfile.NamedTemporaryFile(dir=path.parent, delete=False)
        temp_path = Path(tmp.name)
        try:
            with tmp:
                tmp.write(content)
                tmp.flush()
                os.fsync(tmp.fileno())
            os.replace(temp_path, path)
        finally:
            temp_path.unlink(missing_ok=True)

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
