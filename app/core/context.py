"""全局上下文：配置、状态、日志总线、监控线程与后台任务。"""

from __future__ import annotations

from PySide6.QtCore import QObject, QTimer, Signal

from app.core.config_store import ConfigStore
from app.core.runner import CliWorker, MonitorThread
from app.core.status import LiveStatus, history_snapshot
from ecoflow.models import LiveSnapshot


class AppContext(QObject):
    logLine = Signal(str)
    statusChanged = Signal()
    snapshotUpdated = Signal(object)  # LiveSnapshot
    toast = Signal(str, str)          # level: info/success/warning/error
    notificationHistoryUpdated = Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self.store = ConfigStore()
        self.cfg: dict = self.store.load()
        self.status = LiveStatus()
        self.notification_history: list[dict] = []
        self.monitor_thread = MonitorThread(self.store.path, self)
        self.monitor_thread.snapshotReady.connect(self._on_snapshot)
        self.monitor_thread.logLine.connect(self.logLine.emit)
        self.monitor_thread.startedMonitoring.connect(lambda: self.statusChanged.emit())
        self.monitor_thread.stoppedMonitoring.connect(lambda: self.statusChanged.emit())
        self._workers: list[CliWorker] = []

        # 启动后台状态轮询定时器（当本界面未单开监控线程时，从后台采样流回读最新数据）
        self._poll_timer = QTimer(self)
        self._poll_timer.setInterval(2000)
        self._poll_timer.timeout.connect(self._poll_status)
        self._poll_timer.start()
        QTimer.singleShot(100, self._poll_status)

    def _poll_status(self) -> None:
        if not self.monitor_running():
            snap = history_snapshot()
            if snap is not None:
                self._on_snapshot(snap)

    # -- 配置 --------------------------------------------------------------
    def reload(self) -> None:
        self.cfg = self.store.load()

    def save(self) -> None:
        self.store.save(self.cfg)
        self.toast.emit("success", "配置已保存")

    # -- 监控 --------------------------------------------------------------
    def monitor_running(self) -> bool:
        return self.monitor_thread.is_running()

    def start_monitor(self) -> None:
        if self.monitor_running():
            return
        self.save()
        self.monitor_thread.start()
        self.toast.emit("info", "监控已启动（后台运行）")

    def stop_monitor(self) -> None:
        if not self.monitor_running():
            return
        self.monitor_thread.stop()
        self.toast.emit("warning", "监控已停止")

    # -- 状态与快照处理 ----------------------------------------------------
    def _on_snapshot(self, snap: LiveSnapshot) -> None:
        self.status.apply_snapshot(snap)
        self.snapshotUpdated.emit(snap)
        self.statusChanged.emit()

    # -- 一次性任务 --------------------------------------------------------
    def run_task(self, argv: list[str], *, announce: str = "") -> CliWorker:
        """在后台线程执行 CLI 命令，输出重定向到日志流。"""
        if announce:
            self.logLine.emit(f"—— {announce} ——")
        worker = CliWorker(argv, str(self.store.path), self)
        worker.line.connect(self.logLine.emit)
        worker.done.connect(lambda code: self.logLine.emit(f"—— 任务结束（退出码 {code}）——"))
        self._workers.append(worker)
        worker.finished.connect(
            lambda: self._workers.remove(worker) if worker in self._workers else None
        )
        worker.start()
        return worker

    def tasks_running(self) -> bool:
        return any(w.isRunning() for w in self._workers)
