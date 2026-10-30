"""GUI 与 CLI 统一入口：CLI 命令透传、安装自启处理、高分屏适配并启动主窗口。"""

from __future__ import annotations

import os
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent.parent
if str(BASE_DIR) not in sys.path:
    sys.path.insert(0, str(BASE_DIR))


def _emit_diagnostics(lines: list[str], filename: str = "autostart.txt") -> None:
    text = "\n".join(lines) + "\n"
    try:
        os.write(1, text.encode("utf-8", "replace"))
    except Exception:
        pass
    try:
        from app import resources

        log_dir = resources.logs_dir()
        log_dir.mkdir(parents=True, exist_ok=True)
        (log_dir / filename).write_text(text, encoding="utf-8")
    except Exception:
        pass


def handle_cli_and_flags(argv: list[str]) -> int | None:
    if len(argv) <= 1:
        return None

    arg1 = argv[1].strip()

    if arg1 == "--install-autostart":
        from app.core import autostart

        ok, info = autostart.install()
        _emit_diagnostics([("已安装开机自启：" if ok else "安装失败：") + info], "autostart.txt")
        return 0 if ok else 1

    if arg1 in ("--remove-autostart", "--uninstall-autostart"):
        from app.core import autostart

        ok, info = autostart.uninstall()
        _emit_diagnostics([("已移除开机自启：" if ok else "未移除：") + info], "autostart.txt")
        return 0 if ok else 1

    if arg1 == "--autostart-status":
        from app.core import autostart

        _emit_diagnostics(
            [f"状态：{autostart.status()}", f"任务指向：{autostart.target() or '（不存在）'}"],
            "autostart.txt",
        )
        return 0

    if arg1 == "--paths":
        from app import resources as res

        lines = [
            f"frozen            : {res.is_frozen()}",
            f"_MEIPASS          : {getattr(sys, '_MEIPASS', '-')}",
            f"程序与数据目录      : {res.app_dir()}",
            f"只读资源目录        : {res.resource_dir()}",
            f"配置文件            : {res.config_path()}",
            f"日志目录            : {res.logs_dir()}",
            f"状态目录            : {res.state_dir()}",
            f"字段表              : {res.resource('river3_fieldmap.json')}",
            f"蓝牙密钥表          : {res.resource('river3_ble_keydata.b64')}",
        ]
        _emit_diagnostics(lines, "paths.txt")
        return 0

    commands = {
        "run",
        "probe",
        "dump",
        "test-notify",
        "selftest",
        "simulate",
        "doctor",
        "history",
        "encrypt-config",
        "cancel-shutdown",
        "heartbeat-send",
        "ble-scan",
        "ble-info",
        "ble-read",
    }
    if arg1 in commands or arg1.startswith("-"):
        from ecoflow.cli import main as cli_main

        return cli_main(argv[1:])

    return None


def main() -> int:
    cli_code = handle_cli_and_flags(sys.argv)
    if cli_code is not None:
        return cli_code

    # 强制在 Windows 上使用软件渲染兜底（防止老旧显卡驱动导致崩溃）
    os.environ.setdefault("QT_ENABLE_HIGHDPI_SCALING", "1")

    from PySide6.QtGui import QIcon
    from PySide6.QtWidgets import QApplication

    from app import resources
    from app.design import tune_qt_for_responsiveness

    app = QApplication(sys.argv)
    tune_qt_for_responsiveness(app)

    icon_path = resources.asset("app.ico")
    if icon_path.exists():
        app.setWindowIcon(QIcon(str(icon_path)))

    from app.window import MainWindow

    win = MainWindow()
    win.show()
    return app.exec()


if __name__ == "__main__":
    sys.exit(main())
