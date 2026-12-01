from __future__ import annotations

import logging
import socket
import threading
import time
from typing import Any, Callable

from ecoflow.sources.base import BaseSource

logger = logging.getLogger("ecoflow.sources.heartbeat")


class HeartbeatListener:
    """监听 UDP 心跳包。当超过 timeout 秒未收到心跳包时判定市电已静默（停电）。"""

    def __init__(self, port: int = 9999, timeout: float = 3.0, log_fn: Callable[[str, str], None] | None = None):
        self.port = int(port)
        self.timeout = max(1.0, float(timeout))
        self._log = log_fn
        self.sock: socket.socket | None = None
        self.last_seen: float | None = None
        self.last_sender: str = ""
        self.packets = 0
        self._thread: threading.Thread | None = None
        self._stop = threading.Event()

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def start(self) -> None:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("0.0.0.0", self.port))
        sock.settimeout(1.0)
        self.sock = sock
        self._thread = threading.Thread(target=self._run, name="udp-heartbeat", daemon=True)
        self._thread.start()
        self.log(f"市电心跳监听中：UDP {self.port}（超时 {self.timeout:g} 秒）")

    def _run(self) -> None:
        assert self.sock is not None
        while not self._stop.is_set():
            try:
                data, addr = self.sock.recvfrom(512)
                self.packets += 1
                self.last_seen = time.monotonic()
                if addr[0] != self.last_sender:
                    self.last_sender = addr[0]
                    self.log(f"收到来自 {addr[0]} 的市电心跳包")
            except socket.timeout:
                continue
            except OSError:
                break

    def observation(self) -> tuple[bool | None, float | None]:
        seen = self.last_seen
        if seen is None:
            return None, None
        return time.monotonic() - seen <= self.timeout, seen

    def status(self) -> bool | None:
        """返回市电状态：True 在线 / False 停电（静默）/ None 未收到过任何包。"""
        return self.observation()[0]

    def read(self) -> dict[str, Any] | None:
        st = self.status()
        if st is None:
            return None
        return {
            "local_ac_line": 1 if st else 0,
            "local_ac_line_text": "接通" if st else "断开（心跳静默）",
        }

    def stop(self) -> None:
        self._stop.set()
        if self.sock is not None:
            try:
                self.sock.close()
            except Exception:
                pass


class HeartbeatSource(BaseSource):
    """市电心跳数据源封装。"""

    def __init__(self, port: int = 9999, timeout: float = 3.0, log_fn: Any = None):
        self.listener = HeartbeatListener(port, timeout, log_fn=log_fn)

    @property
    def name(self) -> str:
        return "heartbeat"

    def start(self) -> None:
        self.listener.start()

    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        return self.listener.read()

    def stop(self) -> None:
        self.listener.stop()

    def is_healthy(self) -> bool:
        return self.listener.status() is not None


def heartbeat_send(host: str, port: int, seconds: float, interval: float = 1.0) -> None:
    """向指定服务器发送 UDP 心跳测试包。"""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    deadline = time.monotonic() + max(1.0, seconds)
    sent = 0
    print(f"开始向 {host}:{port} 发送心跳包，持续 {seconds:g} 秒（间隔 {interval:g} 秒）...")
    while time.monotonic() < deadline:
        try:
            sock.sendto(f"hb {time.time():.3f}".encode(), (host, port))
            sent += 1
        except Exception as exc:
            print(f"发送异常：{exc}")
            break
        time.sleep(interval)
    sock.close()
    print(f"心跳发送完毕，共计发送 {sent} 包。")
