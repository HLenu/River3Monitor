"""全局上下文：配置、状态、日志总线、监控进程（各页面共享）。"""

from __future__ import annotations

from PySide6.QtCore import QObject, Signal

from app.core.config_store import ConfigStore
from app.core.runner import CliWorker, MonitorProcess
from app.core.status import LiveStatus, parse_line


class AppContext(QObject):
    logLine = Signal(str)
    statusChanged = Signal()
    toast = Signal(str, str)      # level: info/success/warning/error

    def __init__(self, parent=None):
        super().__init__(parent)
        self.store = ConfigStore()
        self.cfg: dict = self.store.load()
        self.status = LiveStatus()
        self.monitor = MonitorProcess(self)
        self.monitor.line.connect(self._on_monitor_line)
        self.monitor.stateChanged.connect(lambda _running: self.statusChanged.emit())
        self._workers: list[CliWorker] = []

    # -- 配置 --------------------------------------------------------------
    def reload(self) -> None:
        self.cfg = self.store.load()

    def save(self) -> None:
        self.store.save(self.cfg)
        self.toast.emit("success", "配置已保存")

    # -- 监控 --------------------------------------------------------------
    def monitor_running(self) -> bool:
        return self.monitor.is_running()

    def start_monitor(self) -> None:
        self.save()
        self.monitor.start()
        self.toast.emit("info", "监控已启动（后台运行）")

    def stop_monitor(self) -> None:
        self.monitor.stop()
        self.toast.emit("warning", "监控已停止")

    # -- 日志/状态 ---------------------------------------------------------
    def _on_monitor_line(self, line: str) -> None:
        self.logLine.emit(line)
        if line.strip():
            if parse_line(self.status, line):
                self.statusChanged.emit()

    # -- 一次性任务 --------------------------------------------------------
    def run_task(self, argv: list[str], *, announce: str = "") -> CliWorker:
        """在后台线程执行一次性命令，输出进日志页。"""
        if announce:
            self.logLine.emit(f"—— {announce} ——")
        worker = CliWorker(argv, str(self.store.path), self)
        worker.line.connect(self.logLine.emit)
        worker.line.connect(lambda line: parse_line(self.status, line) and self.statusChanged.emit())
        worker.done.connect(lambda code: self.logLine.emit(f"—— 任务结束（退出码 {code}）——"))
        self._workers.append(worker)
        worker.finished.connect(lambda: self._workers.remove(worker) if worker in self._workers else None)
        worker.start()
        return worker

    def tasks_running(self) -> bool:
        return any(w.isRunning() for w in self._workers)
