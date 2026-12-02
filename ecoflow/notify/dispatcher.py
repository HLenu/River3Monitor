from __future__ import annotations

import dataclasses
import heapq
import logging
import re
import threading
import time
from typing import Any

from ecoflow.models import Notice
from ecoflow.notify.channels import Pusher

logger = logging.getLogger("ecoflow.notify.dispatcher")


class NotificationDispatcher:
    """带优先级队列、去重、过时取消和有限重试的异步通知调度器。"""

    def __init__(
        self,
        pusher: Any = None,
        *,
        capacity: int = 64,
        max_attempts: int = 3,
        retry_delay: float = 5.0,
        worker_fn: Any = None,
        max_queue_size: int | None = None,
    ):
        if max_queue_size is not None:
            capacity = max_queue_size
        if worker_fn is not None:
            self.pusher = type("PusherMock", (), {"send": staticmethod(worker_fn), "log": lambda *a, **k: None, "_delivery_stop": None})()
        elif callable(pusher) and not hasattr(pusher, "send"):
            self.pusher = type("PusherMock", (), {"send": staticmethod(pusher), "log": lambda *a, **k: None, "_delivery_stop": None})()
        else:
            self.pusher = pusher
        self.log = getattr(self.pusher, "log", lambda *a, **k: None)
        self.capacity = max(1, capacity)
        self.max_attempts = max(1, max_attempts)
        self.retry_delay = max(0.0, retry_delay)
        self._condition = threading.Condition()
        self._queue: list[tuple[float, int, int, dict[str, Any]]] = []
        self._active: dict[tuple[Any, ...], dict[str, Any]] = {}
        self._serial = 0
        self._closing = False
        self._abort = threading.Event()
        self._thread: threading.Thread | None = None
        self._history: list[dict[str, Any]] = []
        self._history_lock = threading.Lock()
        self._last_event_ts: dict[tuple[str, str], float] = {}
        try:
            if self.pusher is not None:
                self.pusher._delivery_stop = self._abort
        except Exception:
            pass

    def __enter__(self) -> NotificationDispatcher:
        return self

    def __exit__(self, exc_type: Any, exc: Any, traceback: Any) -> None:
        self.close()

    def _enqueue(self, job: dict[str, Any], delay: float = 0.0) -> None:
        self._serial += 1
        priority = 0 if job["notice"].urgent else 1
        heapq.heappush(self._queue, (time.monotonic() + delay, priority, self._serial, job))
        self._condition.notify_all()

    def _pop_queued(self, index: int) -> dict[str, Any]:
        if index == 0:
            return heapq.heappop(self._queue)[3]
        job = self._queue[index][3]
        last = self._queue.pop()
        if index < len(self._queue):
            self._queue[index] = last
            heapq.heapify(self._queue)
        return job

    def _cancel_obsolete(self, notice: Notice, scope: str) -> None:
        obsolete = {"outage", "low_battery"} if notice.kind == "recovery" else (
            {"recovery"} if notice.kind == "outage" else set()
        )
        for job in self._active.values():
            if job["scope"] == scope and job["notice"].kind in obsolete:
                job["cancel_retry"] = True
        kept = []
        for item in self._queue:
            job = item[3]
            if job["attempt"] > 1 and job["cancel_retry"]:
                self._active.pop(job["key"], None)
                self.log(f"取消已过时的通知重试：{job['notice'].title}")
            else:
                kept.append(item)
        self._queue = kept
        heapq.heapify(self._queue)

    def submit(self, notice: Notice, *, scope: str = "") -> bool:
        snapshot = dataclasses.replace(notice)
        dedup_type = (snapshot.event_type, snapshot.title)
        key = (scope, snapshot.kind, snapshot.title, snapshot.body, snapshot.urgent)
        with self._condition:
            if self._closing:
                self.log(f"通知未入队（正在停止）：{snapshot.title}", "WARN")
                return False
            if key in self._active:
                return True
            now = time.monotonic()
            if not snapshot.urgent and now - self._last_event_ts.get(dedup_type, float("-inf")) < 3.0:
                return True
            self._cancel_obsolete(snapshot, scope)
            if len(self._active) >= self.capacity:
                if snapshot.urgent:
                    for index, (_, priority, _, _) in enumerate(self._queue):
                        if priority == 1:
                            evicted = self._pop_queued(index)
                            self._active.pop(evicted["key"])
                            evicted_notice = evicted["notice"]
                            self._last_event_ts.pop((evicted_notice.event_type, evicted_notice.title), None)
                            self.log(f"紧急通知替换排队通知：{evicted_notice.title}", "WARN")
                            break
                if not snapshot.urgent or len(self._active) >= self.capacity + 8:
                    self.log(f"通知未入队（队列已满）：{snapshot.title}", "WARN")
                    return False
            job = dict(key=key, scope=scope, notice=snapshot, attempt=1, channels=None, cancel_retry=False)
            self._active[key] = job
            self._enqueue(job)
            if self._thread is None:
                self._thread = threading.Thread(target=self._run, name="river3-notify", daemon=True)
                try:
                    self._thread.start()
                except Exception as exc:
                    self._thread = None
                    self._queue.clear()
                    self._active.pop(key, None)
                    self.log(f"通知未入队（线程启动失败 {type(exc).__name__}）：{snapshot.title}", "WARN")
                    return False
            if not snapshot.urgent:
                self._last_event_ts[dedup_type] = now
                if len(self._last_event_ts) > 256:
                    self._last_event_ts = {
                        event: ts for event, ts in self._last_event_ts.items() if now - ts <= 60.0
                    }
                    if len(self._last_event_ts) > 256:
                        del self._last_event_ts[next(iter(self._last_event_ts))]
        return True

    @staticmethod
    def _retryable(result: str) -> bool:
        match = re.search(r"REJECTED: HTTP (\d+)", result)
        if match:
            status = int(match[1])
            return status == 429 or 500 <= status < 600
        if "UNKNOWN:" in result:
            return "网络请求结果未确认" in result
        return "REJECTED:" not in result and "未配置" not in result and "未知渠道" not in result

    def _deliver(self, job: dict[str, Any]) -> list[str]:
        if job["channels"] is None:
            results = self.pusher.send(job["notice"])
        else:
            results = {}
            for channel in job["channels"]:
                if self._abort.is_set():
                    break
                ok, info = self.pusher._send_one(channel, job["notice"])
                results[channel] = self.pusher._report_result(channel, job["notice"], ok, info)
        if not isinstance(results, dict):
            self.log(f"通知发送结果未知：{job['notice'].title}", "WARN")
            return []

        try:
            record = {
                "time": time.strftime("%Y-%m-%d %H:%M:%S"),
                "event_type": getattr(job["notice"], "event_type", job["notice"].kind),
                "title": job["notice"].title,
                "body": job["notice"].body,
                "level": getattr(job["notice"], "level", "info"),
                "results": results,
                "success": any(r == "ok" for r in results.values()),
            }
            with self._history_lock:
                self._history.append(record)
                if len(self._history) > 50:
                    self._history.pop(0)
        except Exception:
            pass

        return [
            channel for channel, result in results.items()
            if isinstance(result, str) and result != "ok" and self._retryable(result)
        ]

    def get_history(self) -> list[dict[str, Any]]:
        with self._history_lock:
            return list(self._history)

    def _run(self) -> None:
        while True:
            with self._condition:
                while not self._queue:
                    if self._closing:
                        return
                    self._condition.wait()
                now = time.monotonic()
                due, priority, _, _ = self._queue[0]
                if due > now and not self._closing:
                    self._condition.wait(due - now)
                    continue
                index = 0
                if priority == 1:
                    # 优先发送已到期的紧急通知，保留重试退避时间。
                    index = min(
                        (i for i, item in enumerate(self._queue) if item[1] == 0 and item[0] <= now),
                        key=self._queue.__getitem__,
                        default=0,
                    )
                job = self._pop_queued(index)
            try:
                pending = self._deliver(job)
            except Exception as exc:
                self.log(f"通知工作线程发送异常（{type(exc).__name__}）：{job['notice'].title}", "WARN")
                pending = list(job["channels"] or self.pusher.cfg.channels)
            with self._condition:
                if pending and not self._closing and not job["cancel_retry"]:
                    if job["attempt"] < self.max_attempts and len(self._queue) < self.capacity:
                        delay = self.retry_delay * (2 ** (job["attempt"] - 1))
                        job["attempt"] += 1
                        job["channels"] = pending
                        self._enqueue(job, delay)
                        self.log(f"通知将重试（第 {job['attempt']} 次，仅失败渠道 {pending}）：{job['notice'].title}", "WARN")
                        continue
                    reason = "重试次数已用尽" if job["attempt"] >= self.max_attempts else "重试队列已满"
                    self.log(f"通知停止重试（{reason}）：{job['notice'].title}", "WARN")
                self._active.pop(job["key"], None)
                self._condition.notify_all()

    def close(self, timeout: float = 5.0) -> None:
        with self._condition:
            self._closing = True
            for _, _, _, job in self._queue:
                if job["attempt"] > 1:
                    self._active.pop(job["key"], None)
                    self.log(f"停止期间取消通知重试：{job['notice'].title}", "WARN")
            self._queue = [item for item in self._queue if item[3]["attempt"] == 1]
            heapq.heapify(self._queue)
            self._condition.notify_all()
        if self._thread is not None:
            self._thread.join(max(0.0, timeout))
            if self._thread.is_alive():
                with self._condition:
                    self._abort.set()
                    dropped = len(self._queue)
                    for _, _, _, job in self._queue:
                        self._active.pop(job["key"], None)
                    self._queue.clear()
                    self._condition.notify_all()
                self.log(f"通知停止等待超时：丢弃 {dropped} 条排队通知；在途请求结束后线程退出", "WARN")
