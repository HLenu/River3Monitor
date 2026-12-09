from __future__ import annotations

import time
from dataclasses import dataclass
from abc import ABC, abstractmethod
from typing import Any


TELEMETRY_MAX_AGE = 30.0


@dataclass(frozen=True)
class TelemetrySample:
    data: dict[str, Any]
    received_at: dict[str, float]
    generation: int = 0
    intervening: tuple[dict[str, Any], ...] = ()

    @classmethod
    def polled(cls, data: dict[str, Any] | None) -> TelemetrySample | None:
        return cls(data, dict.fromkeys(data, time.monotonic())) if data else None

    def current(self, now: float) -> dict[str, Any]:
        return {key: value for key, value in self.data.items()
                if 0 <= now - self.received_at[key] <= TELEMETRY_MAX_AGE}


class BaseSource(ABC):
    """所有数据采集通道的抽象基类。"""

    @property
    @abstractmethod
    def name(self) -> str:
        """数据源名称（例如：app, ble, local, heartbeat, public）。"""
        ...

    @abstractmethod
    def start(self) -> None:
        """启动数据源连接与后台监听。"""
        ...

    @abstractmethod
    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        """读取最新一次采样的原始数据字典。超时或无数据时返回 None。"""
        ...

    @abstractmethod
    def stop(self) -> None:
        """停止数据源并释放资源。"""
        ...

    def is_healthy(self) -> bool:
        """数据源当前是否健康可用。"""
        return True

    @property
    def sequence_id(self) -> int:
        """数据源最新采样的序号，用于判断数据是否属于新帧（freshness）。"""
        return 0
