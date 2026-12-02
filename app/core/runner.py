"""监控后台线程与 CLI 任务工作线程。

彻底摒弃旧版 QProcess + 正则匹配标准输出的脆弱机制，
通过 MonitorService.add_observer 直接订阅强类型的 LiveSnapshot。
"""

from __future__ import annotations

from pathlib import Path

from PySide6.QtCore import QThread, Signal

from ecoflow.cli import run_cli
from ecoflow.service.monitor import MonitorService
from ecoflow.storage.config import Config


class MonitorThread(QThread):
    """在后台线程运行 MonitorService，并向 GUI 主线程推送强类型快照与日志。"""

    snapshotReady = Signal(object)  # LiveSnapshot
    logLine = Signal(str)
    startedMonitoring = Signal()
    stoppedMonitoring = Signal()

    def __init__(self, config_path: Path, parent=None):
        super().__init__(parent)
        self.config_path = config_path
        self._service: MonitorService | None = None

    def run(self) -> None:
        self.startedMonitoring.emit()
        try:
            cfg = Config.load(self.config_path)
            self._service = MonitorService(
                cfg,
                log_fn=lambda msg, lvl="INFO": self.logLine.emit(f"[{lvl}] {msg}"),
            )
            self._service.add_observer(lambda snap: self.snapshotReady.emit(snap))
            if not self.isInterruptionRequested():
                self._service.run_forever()
        except Exception as exc:
            self.logLine.emit(f"[ERROR] 监控异常退出: {exc}")
        finally:
            self._service = None
            self.stoppedMonitoring.emit()

    def get_notification_history(self) -> list[dict]:
        service = self._service
        return service.get_notification_history() if service is not None else []

    def stop(self, timeout_ms: int = 5000) -> bool:
        self.requestInterruption()
        service = self._service
        if service is not None:
            service.stop()
        return bool(self.wait(timeout_ms))


class CliWorker(QThread):
    """在后台线程执行 CLI 子命令（如 doctor、probe、test-notify 等）。"""

    line = Signal(str)
    done = Signal(int)

    def __init__(self, argv: list[str], config_path: str, parent=None):
        super().__init__(parent)
        self.argv = argv
        self.config_path = config_path

    def run(self) -> None:
        def _emit(text: str) -> None:
            for l in text.splitlines():
                if l.strip():
                    self.line.emit(l)

        try:
            full_argv = list(self.argv)
            if "--config" not in full_argv and "-c" not in full_argv and self.config_path:
                full_argv = ["--config", self.config_path] + full_argv
            code = run_cli(full_argv, stdout_fn=_emit)
            self.done.emit(code)
        except BaseException as exc:
            self.line.emit(f"[ERROR] 任务执行异常: {exc}")
            self.done.emit(1)
