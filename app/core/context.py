"""全局上下文：配置、状态、日志总线、监控线程与后台任务。"""

from __future__ import annotations

import math
import time
from collections.abc import Callable
from pathlib import Path

from PySide6.QtCore import QObject, QTimer, Qt, Signal, Slot

from app.core.config_store import ConfigStore
from app.core.runner import CliWorker, MonitorThread
from app.core.status import LiveStatus, history_snapshot
from ecoflow.models import LiveSnapshot
from ecoflow.service.instance import applied_safety, config_revision, instance_active, monitor_instance
from ecoflow.service.safety import SafetyGuard, recorded_shutdown_deadline
from ecoflow.storage.config import Config


class AppContext(QObject):
    configChanged = Signal()
    logLine = Signal(str)
    statusChanged = Signal()
    shutdownDeadlineChanged = Signal()
    snapshotUpdated = Signal(object)  # LiveSnapshot
    toast = Signal(str, str)          # level: info/success/warning/error
    notificationHistoryUpdated = Signal()

    def __init__(self, parent=None, *, config_path: Path | None = None):
        super().__init__(parent)
        self.store = ConfigStore(config_path)
        self.cfg: dict = self.store.load()
        self.status = LiveStatus()
        self.notification_history: list[dict] = []
        self.monitor_thread = MonitorThread(self.store.path, self)
        self.monitor_thread.snapshotReady.connect(self._on_snapshot)
        self.monitor_thread.logLine.connect(self._on_monitor_log)
        self.monitor_thread.startedMonitoring.connect(self._on_monitor_started)
        self.monitor_thread.stoppedMonitoring.connect(self._on_monitor_stopped)
        self._workers: list[CliWorker] = []
        self._last_grid: bool | None = None
        self.shutdown_deadline: float | None = None
        self._shutdown_expiry_timer = QTimer(self)
        self._shutdown_expiry_timer.setSingleShot(True)
        self._shutdown_expiry_timer.setTimerType(Qt.TimerType.PreciseTimer)
        self._shutdown_expiry_timer.timeout.connect(self.refresh_shutdown_deadline)

        # 启动后台状态轮询定时器（当本界面未单开监控线程时，从后台采样流回读最新数据）
        self._poll_timer = QTimer(self)
        self._poll_timer.setInterval(2000)
        self._poll_timer.timeout.connect(self._poll_status)
        self._poll_timer.start()
        self._poll_status()

    def _poll_status(self) -> None:
        self.refresh_shutdown_deadline()
        if self.monitor_running():
            return
        active = instance_active(self.store.path)
        changed = self.status.background_active != active
        self.status.background_active = active
        snap = history_snapshot(cfg=self.cfg, base_dir=self.store.base_dir)
        if active and snap is not None:
            self._on_snapshot(snap, from_history=True)
        elif changed:
            self.statusChanged.emit()

    def refresh_shutdown_deadline(self) -> None:
        previous = self.shutdown_deadline
        self.shutdown_deadline = recorded_shutdown_deadline(Config(self.cfg, self.store.base_dir))
        if self.shutdown_deadline is None:
            self._shutdown_expiry_timer.stop()
        elif self.shutdown_deadline != previous or not self._shutdown_expiry_timer.isActive():
            remaining_ms = math.ceil((self.shutdown_deadline - time.time()) * 1000)
            self._shutdown_expiry_timer.start(max(1, min(remaining_ms, 2_147_483_647)))
        if self.shutdown_deadline != previous:
            self.shutdownDeadlineChanged.emit()

    # -- 配置 --------------------------------------------------------------
    def reload(self) -> None:
        data = self.store.load()
        self.cfg.clear()
        self.cfg.update(data)
        self.configChanged.emit()

    def save(self, data: dict | None = None, *, backup: bool = True) -> bool:
        try:
            self.store.save(self.cfg if data is None else data, backup=backup)
        except Exception as exc:
            self.toast.emit("error", f"配置保存失败: {exc}")
            return False
        if data is not None and data is not self.cfg:
            self.cfg.clear()
            self.cfg.update(data)
        self.configChanged.emit()
        self.toast.emit("success", "配置已保存")
        return True

    # -- 监控 --------------------------------------------------------------
    def monitor_running(self) -> bool:
        return self.monitor_thread.isRunning()

    def start_monitor(self) -> None:
        if self.monitor_running():
            return
        if instance_active(self.store.path):
            self._poll_status()
            self.toast.emit("info", "已有后台监控，已显示后台状态")
            return
        if self.save():
            self.monitor_thread.start()

    def stop_monitor(self) -> bool:
        if not self.monitor_running():
            return True
        if not self.monitor_thread.stop():
            self.toast.emit("error", "监控停止超时，请等待原监控退出")
            return False
        self.toast.emit("warning", "监控已停止")
        return True

    def restart_monitor(self) -> bool:
        if not self.stop_monitor():
            return False
        if instance_active(self.store.path):
            self._poll_status()
            self.toast.emit("warning", "已有后台监控，未启动独立实例")
            return False
        self.monitor_thread.start()
        return True

    def apply_safety_config(self) -> None:
        """Only acknowledge the revision actually read by the monitor owner."""
        try:
            revision = config_revision(self.store.path)
            with monitor_instance(self.store.path) as acquired:
                if acquired and not self.monitor_running():
                    guard = SafetyGuard(self.store.load_object())
                    if guard.apply_error:
                        self.toast.emit("error", f"配置已保存，但取消倒计时失败：{guard.apply_error}")
                    else:
                        self.toast.emit("info", "配置已保存，下次监控启动时生效")
                    return
        except Exception as exc:
            self.toast.emit("error", f"配置已保存，但应用失败：{exc}")
            return

        deadline = time.monotonic() + 30

        def verify() -> None:
            try:
                if config_revision(self.store.path) != revision:
                    return  # A newer save is responsible for its own acknowledgement.
                result = applied_safety(self.store.path, revision)
                if result is not None and instance_active(self.store.path):
                    self.toast.emit("error" if result else "success",
                                    f"安全关机配置应用失败：{result}" if result else "安全关机配置已生效")
                    return
                if time.monotonic() < deadline:
                    QTimer.singleShot(250, verify)
                else:
                    self.toast.emit("error", "配置已保存，但未收到运行实例的生效确认")
            except Exception as exc:
                self.toast.emit("error", f"配置已保存，但应用失败：{exc}")

        verify()

    # -- 状态与快照处理 ----------------------------------------------------
    def _record_event(self, message: str) -> None:
        self.status.events.insert(0, f"[{time.strftime('%H:%M:%S')}] {message}")
        del self.status.events[50:]
        self.statusChanged.emit()

    @Slot()
    def _on_monitor_started(self) -> None:
        self.status.background_active = False
        self._record_event("独立监控已启动")
        self.toast.emit("info", "独立监控已启动")

    @Slot()
    def _on_monitor_stopped(self) -> None:
        self._record_event("独立监控已停止")
        QTimer.singleShot(0, self._poll_status)

    @Slot(str)
    def _on_monitor_log(self, line: str) -> None:
        self.logLine.emit(line)
        if line.startswith(("[WARN]", "[WARNING]", "[ERROR]", "[CRITICAL]")):
            self._record_event(line)

    @Slot(object)
    def _on_snapshot(self, snap: LiveSnapshot, *, from_history: bool = False) -> None:
        self.status.apply_snapshot(snap, from_history=from_history)
        grid = self.status.grid_ok
        if snap.fresh and grid is not None:
            if self._last_grid is not None and grid != self._last_grid:
                self._record_event("市电已恢复" if grid else "市电已中断")
            self._last_grid = grid
        self.snapshotUpdated.emit(snap)
        self.statusChanged.emit()
        self.notificationHistoryUpdated.emit()

    def get_notification_history(self) -> list[dict]:
        records = self.monitor_thread.get_notification_history() + self.notification_history
        return sorted(records, key=lambda record: record["time"], reverse=True)[:50]

    def record_notification(self, record: dict) -> None:
        self.notification_history.insert(0, record)
        del self.notification_history[50:]
        self.notificationHistoryUpdated.emit()

    # -- 一次性任务 --------------------------------------------------------
    def run_task(
        self, argv: list[str], *, announce: str = "", on_done: Callable[[int], None] | None = None,
    ) -> CliWorker:
        """在后台线程执行 CLI 命令，输出重定向到日志流。"""
        if announce:
            self.logLine.emit(f"—— {announce} ——")
        worker = CliWorker(argv, str(self.store.path), self)
        worker.line.connect(self.logLine.emit)
        worker.done.connect(lambda code: self.logLine.emit(f"—— 任务结束（退出码 {code}）——"))
        if on_done is not None:
            worker.done.connect(on_done, Qt.ConnectionType.QueuedConnection)
        self._workers.append(worker)
        worker.finished.connect(self._on_worker_finished)
        worker.start()
        return worker

    def tasks_running(self) -> bool:
        return any(w.isRunning() for w in self._workers)

    @Slot()
    def _on_worker_finished(self) -> None:
        worker = self.sender()
        if worker in self._workers:
            self._workers.remove(worker)
            worker.deleteLater()

    def shutdown(self) -> None:
        self._poll_timer.stop()
        self._shutdown_expiry_timer.stop()
        if self.monitor_running() and not self.monitor_thread.stop():
            self.monitor_thread.wait()
        for worker in self._workers:
            worker.wait()
            worker.deleteLater()
        self._workers.clear()
