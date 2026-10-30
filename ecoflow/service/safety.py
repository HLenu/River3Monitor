from __future__ import annotations

import logging
import subprocess
import sys
from typing import Any, Callable

from ecoflow.models import GridState, Metrics, Notice

logger = logging.getLogger("ecoflow.service.safety")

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
        self.dry_run = dry_run
        self.enabled = bool(_cfg_get(cfg, "safety.auto_shutdown", False))
        self.threshold = float(_cfg_get(cfg, "safety.shutdown_at_soc", 10))
        self.only_on_outage = bool(_cfg_get(cfg, "safety.only_on_outage", True))
        self.grace = max(10, int(_cfg_get(cfg, "safety.grace_seconds", 60)))
        self.triggered = False

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def check(self, metrics: Metrics, grid_on: bool | GridState, *, fresh: bool = True) -> Notice | None:
        if not fresh or not self.enabled or self.triggered or metrics.soc is None:
            return None
        if grid_on is GridState.UNKNOWN:
            return None

        # 检查当次新鲜采样的直接判定（不能仅依靠历史平滑的已确认状态）
        observed = metrics.grid_on(
            str(_cfg_get(self.cfg, "monitor.grid_rule", "auto")).lower(),
            float(_cfg_get(self.cfg, "monitor.ac_vol_threshold", 100)),
            float(_cfg_get(self.cfg, "monitor.ac_power_threshold", 5)),
        )
        if observed is not False:
            return None
        if self.only_on_outage and grid_on is not False:
            return None
        if float(metrics.soc) > self.threshold:
            return None

        command = ""
        try:
            template = str(self.cfg.get("safety.command", "") or "")
            command = template.format(seconds=self.grace) if template else (
                f'shutdown /s /t {self.grace} /c "RIVER 3 battery low ({metrics.soc:.0f}%)"'
            )
            self.triggered = True
            ok, info = self._run(command)
        except Exception as exc:
            ok, info = False, f"{type(exc).__name__}: {exc}"

        self.triggered = bool(ok)
        state = "已执行" if ok else f"执行失败（{info}）"
        self.log(f"低电量安全关机：{state} → {command}", "WARN" if ok else "ERROR")

        if not ok:
            return Notice(
                "shutdown",
                "⏻ 低电量安全关机执行失败",
                f"剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
                f"关机命令执行失败：{info}\n未确认关机倒计时已启动。下一份新鲜停电采样会重新检查。",
                urgent=True,
            )

        body = (
            f"剩余电量：{metrics.soc:.0f}%（阈值 {self.threshold:g}%）\n"
            f"已发出关机命令：{command}\n"
            f"倒计时：{self.grace} 秒\n"
            f"想取消：在电脑上执行 py -3 ecoflow_monitor.py cancel-shutdown（或 shutdown /a）\n"
            f"提示：电脑将在电池耗尽前平稳关机，避免硬断电丢失工作数据。"
        )
        return Notice("shutdown", f"⏻ 电量低，{self.grace} 秒后自动关机", body, urgent=True)

    def _run(self, command: str) -> tuple[bool, str]:
        if self.dry_run:
            self.log(f"[DRY-RUN] 模拟执行关机命令: {command}", "INFO")
            return True, "dry-run ok"
        try:
            proc = subprocess.run(
                command,
                shell=True,
                capture_output=True,
                text=True,
                timeout=20,
                creationflags=CREATE_NO_WINDOW,
            )
            if proc.returncode == 0:
                return True, "ok"
            return False, (proc.stderr or proc.stdout or "").strip()[:120]
        except Exception as exc:
            return False, str(exc)


def cancel_shutdown(log_fn: Callable[[str, str], None] | None = None) -> int:
    """取消 Windows 系统的关机倒计时（执行 shutdown /a）。"""
    def log(msg: str, lvl: str = "INFO"):
        if log_fn:
            log_fn(msg, lvl)
        else:
            print(msg)

    try:
        proc = subprocess.run(
            "shutdown /a",
            shell=True,
            capture_output=True,
            text=True,
            timeout=15,
            creationflags=CREATE_NO_WINDOW,
        )
        out = (proc.stdout or proc.stderr or "").strip()
        if proc.returncode == 0:
            log(f"已取消系统关机倒计时（{out or 'OK'}）")
            return 0
        log(f"取消关机失败：{out or proc.returncode}", "WARN")
        return 1
    except Exception as exc:
        log(f"取消关机异常：{exc}", "ERROR")
        return 1
