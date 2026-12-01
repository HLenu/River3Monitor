"""监控后台线程与 CLI 任务工作线程。

彻底摒弃旧版 QProcess + 正则匹配标准输出的脆弱机制，
通过 MonitorService.add_observer 直接订阅强类型的 LiveSnapshot。
"""

from __future__ import annotations

import io
from pathlib import Path
from typing import Callable

from PySide6.QtCore import QThread, Signal

from ecoflow.cli import run_cli
from ecoflow.models import LiveSnapshot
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
        self._is_running = False

    def is_running(self) -> bool:
        return self._is_running

    def run(self) -> None:
        self._is_running = True
        self.startedMonitoring.emit()
        try:
            cfg = Config.load(self.config_path)
            self._service = MonitorService(
                cfg,
                log_fn=lambda msg, *a: self.logLine.emit(msg),
            )
            self._service.add_observer(lambda snap: self.snapshotReady.emit(snap))
            if not self.isInterruptionRequested():
                self._service.run_forever()
        except Exception as exc:
            self.logLine.emit(f"[MonitorThread] 异常退出: {exc}")
        finally:
            self._service = None
            self._is_running = False
            self.stoppedMonitoring.emit()

    def stop(self) -> None:
        self.requestInterruption()
        service = self._service
        if service is not None:
            service.stop()
        self.wait(3000)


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
            self.line.emit(f"[CliWorker] 执行异常: {exc}")
            self.done.emit(1)
