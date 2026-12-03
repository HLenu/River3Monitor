from __future__ import annotations

import json
import logging
import os
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Callable

from ecoflow.models import GridState, Metrics, Notice, grid_wire_value
from ecoflow.rules import valid_soc

logger = logging.getLogger("ecoflow.service.safety")

_shutdown_lock = threading.RLock()
CREATE_NO_WINDOW = 0x08000000 if sys.platform == "win32" else 0


def _cfg_get(cfg: Any, key: str, default: Any = None) -> Any:
    if hasattr(cfg, "get"):
        val = cfg.get(key)
        if val is not None:
            return val
        parts = key.split(".")
        node = cfg
        for p in parts:
            if isinstance(node, dict) and p in node:
                node = node[p]
            else:
                return default
        return node
    return default


@contextmanager
def _command_lock(cfg: Any):
    """同一配置的监控进程与 cancel-shutdown CLI 共用 Windows 文件锁。"""
    with _shutdown_lock:
        if sys.platform != "win32" or not hasattr(cfg, "path"):
            yield
            return
        import msvcrt

        path = cfg.path(str(cfg.get("monitor.state_file", "state/monitor_state.json")))
        path = path.with_suffix(path.suffix + ".shutdown.lock")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+b") as handle:
            handle.seek(0)
            deadline = time.monotonic() + 25
            while True:
                try:
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(0.05)
            try:
                yield
            finally:
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)


def _lease_path(cfg: Any) -> Path | None:
    if not hasattr(cfg, "path"):
        return None
    path = cfg.path(str(cfg.get("monitor.state_file", "state/monitor_state.json")))
    return path.with_suffix(path.suffix + ".shutdown.lease.json")


def _save_lease(cfg: Any, deadline_epoch: float, command: str, cancel_command: str, grace: int, cancel_shell: bool = False) -> None:
    path = _lease_path(cfg)
    if path is None:
        return
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(path.suffix + f".{os.getpid()}.tmp")
        tmp.write_text(
            json.dumps(
                {
                    "deadline_epoch": deadline_epoch,
                    "command": command,
                    "cancel_command": cancel_command,
                    "grace": grace,
                    "cancel_shell": cancel_shell,
                },
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )
        os.replace(tmp, path)
    except OSError as exc:
        logger.warning("写入关机倒计时状态失败：%s", exc)


def _load_lease(cfg: Any) -> dict[str, Any] | None:
    path = _lease_path(cfg)
    if path is None or not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except Exception:
        return None


def _active_deadline(lease: dict[str, Any], grace: int) -> float | None:
    deadline = lease.get("deadline_epoch")
    if type(deadline) not in (int, float):
        return None
    try:
        remaining = deadline - time.time()
        max_window = max(grace, int(lease.get("grace") or grace), 3600) + 60
    except (ValueError, TypeError, OverflowError):
        return None
    return deadline if 0 < remaining <= max_window else None


def recorded_shutdown_deadline(cfg: Any) -> float | None:
    """Read the deadline accepted by lease recovery, without acquiring or clearing it."""
    lease = _load_lease(cfg)
    if not lease:
        return None
    try:
        grace = max(10, int(_cfg_get(cfg, "safety.grace_seconds", 60)))
    except (ValueError, TypeError, OverflowError):
        return None
    return _active_deadline(lease, grace)


def _clear_lease(cfg: Any) -> None:
    path = _lease_path(cfg)
    if path is None:
        return
    try:
        path.unlink(missing_ok=True)
    except OSError:
        pass


def _cancel_command(cfg: Any) -> tuple[str, bool]:
    custom = str(_cfg_get(cfg, "safety.cancel_command", "") or "").strip()
    if custom:
        return custom, True
    return "shutdown /a", False


class SafetyGuard:
    """低电量自动安全关机守卫。

    在停电且电量低于设定阈值时执行系统安全关机命令（带倒计时），
    并生成紧急通知。支持 dry_run 模式，以便在测试或演练时不实际关机。
    """

    def __init__(
        self,
        cfg: Any,
        log_fn: Callable[[str, str], None] | None = None,
        dry_run: bool = False,
    ):
        self.cfg = cfg
        self._log = log_fn
        self.dry_run = dry_run or bool(_cfg_get(cfg, "safety.dry_run", False))
        self.enabled = _cfg_get(cfg, "safety.auto_shutdown", False) is True
        self.threshold = float(_cfg_get(cfg, "safety.shutdown_at_soc", 10))
        self.only_on_outage = _cfg_get(cfg, "safety.only_on_outage", True) is not False
        self.grace = max(10, int(_cfg_get(cfg, "safety.grace_seconds", 60)))
        self.confirm_samples = max(1, int(_cfg_get(cfg, "monitor.confirm_samples", 2)))
        self.command = str(_cfg_get(cfg, "safety.command", "") or "").strip()
        self.cancel_on_recovery = _cfg_get(cfg, "safety.cancel_on_power_restored", True) is not False
        custom_cancel = str(_cfg_get(cfg, "safety.cancel_command", "") or "").strip()
        self.cancel_command = custom_cancel or ("shutdown /a" if not self.command else "")
        self.triggered = False
        self._low_streak = 0
        self._shutdown_deadline: float | None = None
        self._configured_cancel = self.cancel_command
        self._configured_cancel_shell = bool(custom_cancel)
        self._cancel_shell = self._configured_cancel_shell
        self._owned_lease: dict[str, Any] | None = None
        self.apply_error = ""
        self._restore_lease()
        self.reconcile_config()

    def _restore_lease(self) -> None:
        lease = _load_lease(self.cfg)
        if not lease:
            return
        deadline_epoch = _active_deadline(lease, self.grace)
        if deadline_epoch is not None:
            remaining = deadline_epoch - time.time()
            self.triggered = True
            self._owned_lease = lease
            self.cancel_command = str(lease.get("cancel_command") or "")
            self._cancel_shell = bool(lease.get("cancel_shell", self.cancel_command != "shutdown /a"))
            self._shutdown_deadline = time.monotonic() + remaining
            self.log(f"已接管重启前仍在进行的关机倒计时（剩余约 {int(remaining)} 秒）", "WARN")
        else:
            _clear_lease(self.cfg)

    def reconcile_config(self) -> str:
        """Disarming real shutdown must also disarm an existing owned countdown."""
        if self.apply_error and (self._shutdown_deadline is None or time.monotonic() >= self._shutdown_deadline):
            return self.apply_error
        self.apply_error = ""
        if (not self.enabled or self.dry_run) and self._shutdown_deadline is not None:
            notice = self._cancel_pending("安全关机配置已停用或切换为演练")
            if notice is not None and "失败" in notice.title:
                self.apply_error = notice.body or notice.title
        return self.apply_error

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def check(
        self, metrics: Metrics | None, grid_on: bool | GridState, *, fresh: bool = True,
        grid_fresh: bool | None = None, soc_fresh: bool | None = None,
        outage_confirmed: bool | None = None,
        may_schedule: Callable[[], bool] | None = None,
    ) -> Notice | None:
        if not self.enabled or (self.dry_run and self._shutdown_deadline is not None):
            return None

        grid_fresh = fresh if grid_fresh is None else grid_fresh
        soc_fresh = fresh if soc_fresh is None else soc_fresh
        grid_on = grid_wire_value(grid_on)
        with _shutdown_lock:
            observed = metrics.grid_on(
                str(_cfg_get(self.cfg, "monitor.grid_rule", "auto")).lower(),
                float(_cfg_get(self.cfg, "monitor.ac_vol_threshold", 100)),
                float(_cfg_get(self.cfg, "monitor.ac_power_threshold", 5)),
            ) if metrics is not None else GridState.UNKNOWN

            if observed is not False:
                self._low_streak = 0
                if observed is True and grid_fresh and grid_on is True:
                    return self._on_recovery()
                return None
            if not valid_soc(metrics.soc) or not metrics.soc <= self.threshold <= 100:
                self._low_streak = 0
                return None
            if soc_fresh:
                self._low_streak = min(self._low_streak + 1, self.confirm_samples)
            if not fresh or self.triggered or self._low_streak < self.confirm_samples:
                return None
            if self.only_on_outage and (grid_on is not False or outage_confirmed is False):
                return None

            return self._schedule(metrics, may_schedule)

    def _on_recovery(self) -> Notice | None:
        if not self.triggered:
            return None
        if self._shutdown_deadline is not None and time.monotonic() < self._shutdown_deadline:
            if not self.cancel_on_recovery:
                return None
            return self._cancel_pending("市电已恢复")
        self.triggered = False
        self._shutdown_deadline = None
        self._owned_lease = None
        _clear_lease(self.cfg)
        return None

    def _cancel_pending(self, reason: str) -> Notice | None:
        deadline = self._shutdown_deadline
        if deadline is None:
            return None
        try:
            with _command_lock(self.cfg):
                # Manual cancel may already have removed this lease. Never cancel
                # an unrelated countdown on the basis of an obsolete in-memory latch.
                if _lease_path(self.cfg) is not None and (
                    self._owned_lease is None or _load_lease(self.cfg) != self._owned_lease
                ):
                    self.triggered = False
                    self._shutdown_deadline = None
                    self._owned_lease = None
                    return None
                if time.monotonic() < deadline:
                    if not self.cancel_command:
                        info = "原关机记录没有取消命令"
                        ok = False
                    else:
                        ok, info = self._run(self.cancel_command, cancel=True, owned=True)
                    if not ok:
                        self.log(f"{reason}，取消关机失败：{info}", "ERROR")
                        return Notice("shutdown", f"⏻ {reason}，取消关机失败", info, urgent=True)
                    self.log(f"{reason}，已清除关机倒计时", "WARN")
                    notice = Notice("shutdown", f"⏻ {reason}，已清除关机倒计时")
                else:
                    notice = None
                self.triggered = False
                self._shutdown_deadline = None
                self._owned_lease = None
                _clear_lease(self.cfg)
                return notice
        except OSError as exc:
            return Notice("shutdown", f"⏻ {reason}，取消关机失败", str(exc), urgent=True)

    def _schedule(self, metrics: Metrics, may_schedule: Callable[[], bool] | None) -> Notice | None:
        command = ""
        self.cancel_command = self._configured_cancel
        self._cancel_shell = self._configured_cancel_shell
        try:
            command = self.command.replace("{seconds}", str(self.grace)) if self.command else (
                f'shutdown /s /t {self.grace} /c "RIVER 3 battery low ({metrics.soc:.0f}%)"'
            )
            with _command_lock(self.cfg):
                if may_schedule is not None and not may_schedule():
                    self._low_streak = 0
                    return None
                started = time.monotonic()
                started_epoch = time.time()
                ok, info = self._run(command)
                if ok and not self.dry_run:
                    self._shutdown_deadline = started + self.grace
                    _save_lease(self.cfg, started_epoch + self.grace, command, self.cancel_command, self.grace, self._cancel_shell)
                    self._owned_lease = _load_lease(self.cfg)
        except Exception as exc:
            ok, info = False, f"{type(exc).__name__}: {exc}"

        self.triggered = bool(ok)
        state = ("已模拟" if self.dry_run else "已执行") if ok else f"执行失败（{info}）"
        self.log(f"低电量安全关机：{state} → {command}", "WARN" if ok else "ERROR")

        if not ok:
            return Notice(
                "shutdown",
                "⏻ 低电量安全关机执行失败",
                f"剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
                f"关机命令执行失败：{info}\n未确认关机倒计时已启动。下一份新鲜停电采样会重新检查。",
                urgent=True,
            )

        if self.dry_run:
            return Notice("shutdown", "⏻ 低电量关机演练", f"模拟命令：{command}", urgent=True)

        body = (
            f"剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
            f"已发出关机命令：{command}\n"
            f"倒计时：{self.grace} 秒\n"
            f"想取消：在电脑上执行 py -3 ecoflow_monitor.py cancel-shutdown（或 shutdown /a）\n"
            f"提示：电脑将在电池耗尽前平稳关机，避免硬断电丢失工作数据。"
        )
        return Notice("shutdown", f"⏻ 电量低，{self.grace} 秒后自动关机", body, urgent=True)

    def _run(self, command: str, *, cancel: bool = False, owned: bool = False) -> tuple[bool, str]:
        if self.dry_run and not (cancel and owned):
            self.log(f"[DRY-RUN] 模拟执行关机命令: {command}", "INFO")
            return True, "dry-run ok"
        use_shell = self._cancel_shell if cancel else bool(self.command)
        try:
            proc = subprocess.run(
                command,
                shell=use_shell,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=20,
                creationflags=CREATE_NO_WINDOW,
            )
            if proc.returncode == 0 or (cancel and command == "shutdown /a" and not use_shell and proc.returncode == 1116):
                return True, "ok"
            return False, (proc.stderr or proc.stdout or "").strip()[:120] or f"退出码 {proc.returncode}"
        except Exception as exc:
            return False, str(exc)


def cancel_shutdown(log_fn: Callable[[str, str], None] | None = None, *, cfg: Any = None) -> int:
    """取消 Windows 系统的关机倒计时（执行 shutdown /a）。"""
    def log(msg: str, lvl: str = "INFO"):
        if log_fn:
            log_fn(msg, lvl)
        else:
            print(msg)

    cmd, use_shell = _cancel_command(cfg)
    try:
        with _command_lock(cfg):
            proc = subprocess.run(
                cmd,
                shell=use_shell,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=15,
                creationflags=CREATE_NO_WINDOW,
            )
            if proc.returncode in (0, 1116):
                _clear_lease(cfg)
        out = (proc.stdout or proc.stderr or "").strip()
        if proc.returncode == 0:
            log(f"已取消系统关机倒计时（{out or 'OK'}）")
            return 0
        log(f"取消关机失败：{out or proc.returncode}", "WARN")
        return 1
    except Exception as exc:
        log(f"取消关机异常：{exc}", "ERROR")
        return 1
