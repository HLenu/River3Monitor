"""路径解析：源码运行与 PyInstaller 打包后都能正确定位资源与数据目录。

约定（按用户要求：数据目录在安装目录下）：
  · 资源（river3_fieldmap.json、river3_ble_keydata.b64、app.ico）：只读，随程序分发
  · 数据（config.toml、logs/、state/）：可写，位于程序目录（源码运行=项目目录）
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

_APP_DIR_CACHE: Path | None = None


def is_frozen() -> bool:
    return bool(getattr(sys, "frozen", False))


def _writable(path: Path) -> bool:
    """目录能不能写（装到 Program Files 时可能不行）。"""
    try:
        path.mkdir(parents=True, exist_ok=True)
        probe = path / ".r3_write_probe"
        probe.write_text("ok", encoding="utf-8")
        probe.unlink()
        return True
    except Exception:
        return False


def app_dir() -> Path:
    """可写数据目录：打包后 = exe 所在目录（安装目录）；源码运行 = 项目目录。

    若安装目录不可写（例如「为所有用户」装进了 Program Files），
    回退到 %LOCALAPPDATA%\\River3Monitor，保证程序始终能保存配置与日志。
    """
    global _APP_DIR_CACHE
    if _APP_DIR_CACHE is not None:
        return _APP_DIR_CACHE
    if is_frozen():
        base = Path(sys.executable).resolve().parent
        if _writable(base):
            _APP_DIR_CACHE = base
            return base
        fallback = Path(os.environ.get("LOCALAPPDATA") or Path.home()) / "River3Monitor"
        fallback.mkdir(parents=True, exist_ok=True)
        _APP_DIR_CACHE = fallback
        return fallback
    _APP_DIR_CACHE = Path(__file__).resolve().parent.parent
    return _APP_DIR_CACHE


def resource_dir() -> Path:
    """只读资源目录：打包后 = _MEIPASS；源码运行 = 项目目录。"""
    if is_frozen():
        return Path(getattr(sys, "_MEIPASS", app_dir()))
    return Path(__file__).resolve().parent.parent


def _search_dirs() -> list[Path]:
    """只读资源的候选目录（不同打包方式/安装位置都能找到）。"""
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
    """要启动的"程序自身"：打包后是 exe，源码运行时是解释器。"""
    return sys.executable


def cli_args_for(extra: list[str]) -> list[str]:
    """构造自调用命令行：打包后 <exe> run；源码运行 python ecoflow_monitor.py run。"""
    if is_frozen():
        return [sys.executable] + extra
    return [sys.executable, str(app_dir() / "ecoflow_monitor.py")] + extra
