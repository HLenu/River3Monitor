from __future__ import annotations

import dataclasses
from enum import Enum
from typing import Any


class GridState(Enum):
    ONLINE = "online"
    OFFLINE = "offline"
    UNKNOWN = "unknown"

    def __bool__(self) -> bool:
        raise TypeError("UNKNOWN 市电状态必须显式判断，不能直接隐式转换为布尔值")


def grid_wire_value(state: bool | GridState) -> bool | None:
    """在 JSON / CSV / 外部边界把状态转换为布尔值或 None。"""
    if isinstance(state, bool):
        return state
    if state == GridState.ONLINE:
        return True
    if state == GridState.OFFLINE:
        return False
    return None


@dataclasses.dataclass
class Metrics:
    soc: float | None = None
    ac_in_vol: float | None = None
    ac_in_w: float | None = None
    in_sum_w: float | None = None
    pv_w: float | None = None
    chg_state: int | None = None  # 0 空闲 / 1 放电 / 2 充电
    remain_min: float | None = None
    ac_line: bool | None = None  # 本机 UPS 直读或心跳信号
    max_chg_soc: float | None = None  # 充电上限
    out_w: float | None = None  # 当前输出功率
    min_dsg_soc: float | None = None  # 放电下限
    used_keys: dict[str, str] = dataclasses.field(default_factory=dict)
    raw: dict[str, Any] = dataclasses.field(default_factory=dict)

    def grid_on(
        self,
        rule: str = "auto",
        ac_vol_threshold: float = 100.0,
        ac_power_threshold: float = 5.0,
    ) -> bool | GridState:
        """评估电网状态（委托给 rules.evaluate_grid，保持模型方法便利性）。"""
        from ecoflow.rules import evaluate_grid

        return evaluate_grid(self, rule, ac_vol_threshold, ac_power_threshold)


# 标准统一通知事件接口
EVENT_OUTAGE = "outage"                  # 停电
EVENT_RECOVERY = "recovery"              # 市电恢复
EVENT_LOW_BATTERY = "low_battery"        # 电池电量过低
EVENT_MONITOR_ERROR = "monitor_error"    # 监控异常 / 通信中断
EVENT_COMM_RESTORED = "comm_restored"    # 通信恢复

STANDARD_EVENTS = {
    EVENT_OUTAGE,
    EVENT_RECOVERY,
    EVENT_LOW_BATTERY,
    EVENT_MONITOR_ERROR,
    EVENT_COMM_RESTORED,
}


@dataclasses.dataclass
class Notice:
    kind: str  # outage | recovery | low_battery | monitor_error | comm_restored | startup | digest | shutdown | test
    title: str = ""
    body: str = ""
    urgent: bool = False
    event_type: str = ""
    level: str = "info"  # info | success | warning | error
    ts: float = 0.0

    def __post_init__(self):
        if not self.event_type:
            # 兼容别名
            if self.kind == "device_offline":
                self.event_type = EVENT_MONITOR_ERROR
            elif self.kind in STANDARD_EVENTS:
                self.event_type = self.kind
            else:
                self.event_type = self.kind
        if not self.ts:
            import time
            self.ts = time.time()
        if not self.level:
            if self.event_type in (EVENT_OUTAGE, "shutdown"):
                self.level = "error"
            elif self.event_type in (EVENT_LOW_BATTERY, EVENT_MONITOR_ERROR):
                self.level = "warning"
            elif self.event_type in (EVENT_RECOVERY, EVENT_COMM_RESTORED):
                self.level = "success"
            else:
                self.level = "info"


@dataclasses.dataclass
class LiveSnapshot:
    """提供给 GUI / Web / 外部订阅者的统一数据快照。"""
    ts: float
    device: str = ""
    source: str = ""
    grid: bool | GridState = GridState.UNKNOWN
    grid_text: str = "未知"
    soc: float | None = None
    out_w: float | None = None
    in_w: float | None = None
    remain_min: float | None = None
    remain_text: str = ""
    temp: float | None = None
    updated: str = ""
    fresh: bool = True
