"""路径解析：源码运行与 PyInstaller 打包后定位资源与数据目录。

资源（river3_fieldmap.json、river3_ble_keydata.b64、app.ico）：只读，随程序分发
数据（config.toml、logs/、state/）：可写，位于程序运行目录
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

_APP_DIR_CACHE: Path | None = None


def is_frozen() -> bool:
    return bool(getattr(sys, "frozen", False))


def _writable(path: Path) -> bool:
    try:
        path.mkdir(parents=True, exist_ok=True)
        probe = path / ".v2_write_probe"
        probe.write_text("ok", encoding="utf-8")
        probe.unlink()
        return True
    except Exception:
        return False


def app_dir() -> Path:
    """可写数据目录：打包后 = exe 所在目录；源码运行 = 项目根目录。"""
    global _APP_DIR_CACHE
    if _APP_DIR_CACHE is not None:
        return _APP_DIR_CACHE
    if is_frozen():
        base = Path(sys.executable).resolve().parent
        if _writable(base):
            _APP_DIR_CACHE = base
            return base
        fallback = Path(os.environ.get("LOCALAPPDATA") or Path.home()) / "EcoFlowUpsMonitorV2"
        fallback.mkdir(parents=True, exist_ok=True)
        _APP_DIR_CACHE = fallback
        return fallback
    _APP_DIR_CACHE = Path(__file__).resolve().parent.parent
    return _APP_DIR_CACHE


def resource_dir() -> Path:
    """只读资源目录：打包后 = _MEIPASS；源码运行 = 项目根目录。"""
    if is_frozen():
        return Path(getattr(sys, "_MEIPASS", app_dir()))
    return Path(__file__).resolve().parent.parent


def _search_dirs() -> list[Path]:
    dirs: list[Path] = [resource_dir(), app_dir()]
    if is_frozen():
        dirs.append(app_dir() / "_internal")
    seen: list[Path] = []
    for path in dirs:
        if path not in seen:
            seen.append(path)
    return seen


def resource(name: str) -> Path:
    for base in _search_dirs():
        path = base / name
        if path.exists():
            return path
    return resource_dir() / name


def asset(name: str) -> Path:
    return resource(Path("app") / "assets" / name)


def config_path() -> Path:
    return app_dir() / "config.toml"


def logs_dir() -> Path:
    return app_dir() / "logs"


def state_dir() -> Path:
    return app_dir() / "state"


def ensure_dirs() -> None:
    for path in (logs_dir(), state_dir()):
        path.mkdir(parents=True, exist_ok=True)


def exe_python() -> str:
    """返回用于执行自启任务的可执行文件路径。"""
    if is_frozen():
        return str(Path(sys.executable).resolve())
    pythonw = Path(sys.executable).with_name("pythonw.exe")
    return str(pythonw if pythonw.exists() else Path(sys.executable))
