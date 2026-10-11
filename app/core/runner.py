"""任务执行：一次性任务在进程内跑（QThread），常驻监控作为子进程（可停止）。"""

from __future__ import annotations

import os
import subprocess
import sys
from typing import Callable

from PySide6.QtCore import QObject, QThread, Signal

from app import resources

import ecoflow_monitor as em

CREATE_NO_WINDOW = 0x08000000 if os.name == "nt" else 0


class _SignalWriter:
    """把 print 输出转成 Qt 信号（用于进程内任务）。"""

    def __init__(self, emit: Callable[[str], None]):
        self._emit = emit
        self._buffer = ""

    def write(self, text: str) -> int:
        self._buffer += text
        while "\n" in self._buffer:
            line, self._buffer = self._buffer.split("\n", 1)
            self._emit(line)
        return len(text)

    def flush(self) -> None:
        if self._buffer:
            self._emit(self._buffer)
            self._buffer = ""

    def isatty(self) -> bool:
        return False

    def reconfigure(self, **_kwargs) -> None:  # 兼容 setup_console()
        return None


class CliWorker(QThread):
    """进程内执行 ecoflow_monitor 的一次性命令（probe/doctor/history/...）。"""

    line = Signal(str)
    done = Signal(int)

    def __init__(self, argv: list[str], config_path: str, parent=None):
        super().__init__(parent)
        self.argv = argv
        self.config_path = config_path

    def run(self) -> None:  # noqa: D102
        old_out, old_err = sys.stdout, sys.stderr
        writer = _SignalWriter(self.line.emit)
        sys.stdout = sys.stderr = writer  # type: ignore[assignment]
        code = 0
        try:
            full = ["-c", self.config_path] + self.argv
            code = int(em.main(full) or 0)
        except SystemExit as exc:
            # 业务层用 SystemExit("中文提示") 表达「配置没填全」这类情况：
            # 注意先判断是不是字符串，否则 int("中文提示") 会抛 ValueError，
            # 反而把友好提示变成「任务异常」。
            raw = getattr(exc, "code", 0)
            if isinstance(raw, str):
                writer.write(raw + "\n")
                code = 1
            else:
                code = int(raw or 0)
        except Exception as exc:
            writer.write(f"任务异常：{exc!r}\n")
            code = 1
        finally:
            writer.flush()
            sys.stdout, sys.stderr = old_out, old_err
        self.done.emit(code)


class MonitorProcess(QObject):
    """常驻监控：以子进程方式运行 `run`（打包后是自身 exe），输出流式回传。"""

    line = Signal(str)
    stateChanged = Signal(bool)   # True=运行中
    finished = Signal(int)

    def __init__(self, parent=None):
        super().__init__(parent)
        self.proc: subprocess.Popen | None = None
        self._thread: QThread | None = None

    def is_running(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def start(self, extra_args: list[str] | None = None) -> None:
        if self.is_running():
            return
        args = resources.cli_args_for(["run", "-v"] + (extra_args or []))
        kwargs = {}
        if os.name == "nt":
            kwargs["creationflags"] = CREATE_NO_WINDOW
        self.proc = subprocess.Popen(
            args,
            cwd=str(resources.app_dir()),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
            **kwargs,
        )
        self.stateChanged.emit(True)
        self._thread = QThread()
        self._thread.run = self._read_loop  # type: ignore[method-assign]
        self._thread.start()

    def _read_loop(self) -> None:
        proc = self.proc
        if proc is None or proc.stdout is None:
            return
        for raw in proc.stdout:
            self.line.emit(raw.rstrip("\n"))
        code = proc.wait()
        self.stateChanged.emit(False)
        self.finished.emit(int(code))

    def stop(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                self.proc.terminate()
            except Exception:
                pass
        self.proc = None
