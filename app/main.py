"""程序入口：CLI 透传（run/doctor/...）与 GUI 启动、单实例、高 DPI。"""

from __future__ import annotations

import os
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent.parent
if str(BASE_DIR) not in sys.path:
    sys.path.insert(0, str(BASE_DIR))


def _cli_requested(argv: list[str]) -> list[str] | None:
    """把 CLI 命令透传给业务层（例：River3Monitor.exe run / doctor ...）。"""
    commands = {
        "run", "probe", "dump", "test-notify", "selftest", "simulate", "doctor",
        "history", "encrypt-config", "cancel-shutdown", "heartbeat-send",
        "ble-scan", "ble-info", "ble-read",
    }
    if len(argv) > 1 and argv[1] in commands:
        return argv[1:]
    if len(argv) > 1 and argv[1] == "--install-autostart":
        from app.core import autostart

        ok, info = autostart.install()
        _emit_diagnostics([("已安装开机自启：" if ok else "安装失败：") + info], "autostart.txt")
        return []
    if len(argv) > 1 and argv[1] == "--remove-autostart":
        from app.core import autostart

        ok, info = autostart.remove()
        _emit_diagnostics([("已移除开机自启：" if ok else "未移除：") + info], "autostart.txt")
        return []
    if len(argv) > 1 and argv[1] == "--autostart-status":
        from app.core import autostart

        _emit_diagnostics(
            [f"状态：{autostart.status()}", f"任务指向：{autostart.target() or '（不存在）'}"],
            "autostart.txt",
        )
        return []
    if len(argv) > 1 and argv[1] == "--paths":
        # 诊断用：打印"到底在读哪个目录"，装到 Program Files 之类时很好用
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
        _emit_diagnostics(lines)
        return []
    return None


def _emit_diagnostics(lines: list[str], filename: str = "paths.txt") -> None:
    """无控制台的 GUI 程序里 sys.stdout 可能是 None，这里直写句柄并同时落盘。"""
    text = "\n".join(lines) + "\n"
    try:
        os.write(1, text.encode("utf-8", "replace"))
    except Exception:
        pass
    try:
        from app import resources

        resources.logs_dir().mkdir(parents=True, exist_ok=True)
        (resources.logs_dir() / filename).write_text(text, encoding="utf-8")
    except Exception:
        pass


def run_cli(argv: list[str]) -> int:
    import ecoflow_monitor

    from app import resources

    # 必须用 resources.config_path()（= 可写数据目录），
    # 打包后 BASE_DIR 在 _internal 里，会读到不存在的配置。
    return int(ecoflow_monitor.main(["-c", str(resources.config_path())] + argv) or 0)


def run_gui() -> int:
    from PySide6.QtCore import Qt
    from PySide6.QtGui import QIcon
    from PySide6.QtWidgets import QApplication

    from app import APP_NAME, resources
    from app.design import tune_qt_for_responsiveness
    from app.window import MainWindow

    QApplication.setHighDpiScaleFactorRoundingPolicy(
        Qt.HighDpiScaleFactorRoundingPolicy.PassThrough
    )
    QApplication.setAttribute(Qt.ApplicationAttribute.AA_DontCreateNativeWidgetSiblings, True)

    app = QApplication(sys.argv)
    app.setApplicationName(APP_NAME)
    app.setQuitOnLastWindowClosed(True)
    tune_qt_for_responsiveness(app)
    icon_path = resources.asset("app.ico")
    if icon_path.exists():
        app.setWindowIcon(QIcon(str(icon_path)))
    resources.ensure_dirs()

    window = MainWindow()
    window.show()
    return app.exec()


def main() -> int:
    argv = list(sys.argv)
    cli = _cli_requested(argv)
    if cli is not None:
        return run_cli(cli) if cli else 0
    return run_gui()


def _install_crash_logger() -> None:
    """打包为 GUI（无控制台）时，异常必须落到文件，否则用户只看到"双击没反应"。"""
    import traceback

    def hook(exc_type, exc_value, exc_tb) -> None:
        if issubclass(exc_type, KeyboardInterrupt):
            return
        detail = "".join(traceback.format_exception(exc_type, exc_value, exc_tb))
        try:
            from app import resources

            resources.ensure_dirs()
            path = resources.logs_dir() / "gui_error.log"
            with path.open("a", encoding="utf-8") as fh:
                fh.write(f"\n===== {__import__('datetime').datetime.now()} =====\n")
                fh.write(detail)
            print(f"[错误] 界面异常，详情见 {path}", file=sys.stderr)
        except Exception:
            pass
        if not getattr(sys, "frozen", False):
            sys.__excepthook__(exc_type, exc_value, exc_tb)

    sys.excepthook = hook


if __name__ == "__main__":
    os.environ.setdefault("QT_ENABLE_HIGHDPI_SCALING", "1")
    _install_crash_logger()
    try:
        raise SystemExit(main())
    except SystemExit:
        raise
    except BaseException:
        import traceback

        _install_crash_logger()
        sys.excepthook(*sys.exc_info())
        raise SystemExit(1)
