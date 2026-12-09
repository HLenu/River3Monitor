from __future__ import annotations

import logging
import time
from datetime import datetime
from typing import Any, Callable

from ecoflow.models import GridState, Metrics, Notice
from ecoflow.rules import (
    estimate_runtime_minutes,
    format_duration,
    format_minutes,
    now_str,
    valid_soc,
)

logger = logging.getLogger("ecoflow.state_machine")


def script_name() -> str:
    return f"睿3 供电监控 · {datetime.now().strftime('%m-%d %H:%M:%S')}"


class MonitorMachine:
    """设备状态机：负责电网在线/停电转换防抖、低电量分档与滞回、安静时段及重复提醒。"""

    def __init__(
        self,
        cfg: Any = None,
        log: Any = None,
        *,
        confirm_samples: int = 2,
        grid_rule: str = "auto",
        ac_vol_threshold: float = 100.0,
        ac_power_threshold: float = 5.0,
        low_battery_thresholds: list[float] | None = None,
        capacity_wh: float = 245.0,
        low_battery_only_on_outage: bool = True,
        low_battery_hysteresis: float = 3.0,
        auto_safe_threshold: bool = True,
        repeat_low_battery_minutes: float = 10.0,
        repeat_outage_minutes: float = 30.0,
        notify_recovery: bool = True,
        notify_device_offline_after: int = 5,
        quiet_hours: str = "",
        quiet_hours_min_soc: float = 10.0,
        device_name: str = "睿3",
        log_fn: Callable[[str, str], None] | None = None,
    ):
        if cfg is not None and hasattr(cfg, "get"):
            confirm_samples = cfg.get("monitor.confirm_samples", confirm_samples)
            grid_rule = cfg.get("monitor.grid_rule", grid_rule)
            ac_vol_threshold = cfg.get("monitor.ac_vol_threshold", ac_vol_threshold)
            ac_power_threshold = cfg.get("monitor.ac_power_threshold", ac_power_threshold)
            low_battery_thresholds = cfg.get("monitor.low_battery_thresholds", low_battery_thresholds)
            capacity_wh = cfg.get("monitor.capacity_wh", cfg.get("monitor.battery_wh", capacity_wh))
            low_battery_only_on_outage = cfg.get("monitor.low_battery_only_on_outage", low_battery_only_on_outage)
            low_battery_hysteresis = cfg.get("monitor.low_battery_hysteresis", low_battery_hysteresis)
            auto_safe_threshold = cfg.get("monitor.auto_safe_threshold", auto_safe_threshold)
            repeat_low_battery_minutes = cfg.get("monitor.repeat_low_battery_minutes", repeat_low_battery_minutes)
            repeat_outage_minutes = cfg.get("monitor.repeat_outage_minutes", repeat_outage_minutes)
            notify_recovery = cfg.get("monitor.notify_recovery", notify_recovery)
            notify_device_offline_after = cfg.get("monitor.notify_device_offline_after", notify_device_offline_after)
            quiet_hours = cfg.get("monitor.quiet_hours", cfg.get("quiet_hours.time_range", quiet_hours))
            quiet_hours_min_soc = cfg.get("monitor.quiet_hours_min_soc", cfg.get("quiet_hours.min_soc", quiet_hours_min_soc))
            device_name = cfg.get("ecoflow.device_name", cfg.get("ecoflow.device_name_match", device_name))
        if log is not None and log_fn is None:
            log_fn = log
        self.confirm_samples = max(1, int(confirm_samples))
        self.grid_rule = str(grid_rule).lower()
        self.ac_vol_threshold = float(ac_vol_threshold)
        self.ac_power_threshold = float(ac_power_threshold)
        self.raw_thresholds = [float(x) for x in (low_battery_thresholds or [50, 30, 20, 10])]
        self.capacity_wh = float(capacity_wh)
        self.low_battery_only_on_outage = bool(low_battery_only_on_outage)
        self.low_battery_hysteresis = float(low_battery_hysteresis)
        self.auto_safe_threshold = bool(auto_safe_threshold)
        self.repeat_low_battery_minutes = float(repeat_low_battery_minutes)
        self.repeat_outage_minutes = float(repeat_outage_minutes)
        self.notify_recovery = bool(notify_recovery)
        self.notify_device_offline_after = int(notify_device_offline_after)
        self.quiet_hours = str(quiet_hours or "").strip()
        self.quiet_hours_min_soc = float(quiet_hours_min_soc)
        self.device_name = device_name
        self._log_fn = log_fn

        # 状态追踪
        self.grid_on: bool | GridState = GridState.UNKNOWN
        self.outage_streak = 0
        self.pending: int = 0
        self.pending_value: bool | GridState = GridState.UNKNOWN
        self.outage_started_at: float | None = None
        self.outage_start_soc: float | None = None
        self.outage_samples: list[tuple[float, float | None]] = []
        self.last_outage_reminder: float | None = None
        self._outage_started_mono: float | None = None
        self._last_outage_reminder_mono: float | None = None
        self._last_low_reminder_mono: float = 0.0
        self._outage_energy_wh_acc: float = 0.0
        self._last_outage_sample_mono: float | None = None
        self._last_outage_sample_w: float | None = None

        self.notified_thresholds: set[float] = set()
        self.last_low_reminder: float = 0.0
        self.low_reminder_level: float | None = None

        self.offline_streak: int = 0
        self.offline_alerted: bool = False
        self.device_floor: float | None = None
        self._floor_warned: bool = False
        self._no_field_warned: bool = False

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log_fn is not None:
            self._log_fn(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    @property
    def thresholds(self) -> list[float]:
        return sorted({v for v in self.raw_thresholds if v > 0}, reverse=True)

    def effective_thresholds(self) -> list[float]:
        """实际生效的告警档位。若开启 auto_safe_threshold 且下限已知，补齐下限+5% 档。"""
        vals = self.thresholds
        floor = self.device_floor
        if self.auto_safe_threshold and floor is not None and vals and min(vals) <= floor:
            safe = min(95.0, float(floor) + 5.0)
            if safe not in vals:
                vals = sorted(set(vals) | {safe}, reverse=True)
        return vals

    def in_quiet_hours(self, ts: float) -> bool:
        if not self.quiet_hours or "-" not in self.quiet_hours:
            return False
        try:
            start_s, end_s = self.quiet_hours.split("-", 1)
            sh, sm = [int(x) for x in start_s.strip().split(":")]
            eh, em = [int(x) for x in end_s.strip().split(":")]
        except ValueError:
            return False
        t = datetime.fromtimestamp(ts)
        cur = t.hour * 60 + t.minute
        start, end = sh * 60 + sm, eh * 60 + em
        if start <= end:
            return start <= cur < end
        return cur >= start or cur < end

    @property
    def outage_confirmed(self) -> bool:
        return self.grid_on is False and self.outage_streak >= self.confirm_samples

    def reset_evidence(self) -> None:
        self.outage_streak = 0
        self._reset_pending()

    def _reset_pending(self) -> None:
        self.pending = 0
        self.pending_value = GridState.UNKNOWN

    def feed(
        self, metrics: Metrics | None, ts: float | None = None, *,
        fresh: bool = True, grid_fresh: bool | None = None, soc_fresh: bool | None = None,
        mono: float | None = None,
    ) -> list[Notice]:
        ts = time.time() if ts is None else ts
        elapsed_ts = ts if mono is None else mono
        if metrics is None:
            return self.feed_failure(ts)

        grid_fresh = fresh if grid_fresh is None else grid_fresh
        soc_fresh = fresh if soc_fresh is None else soc_fresh
        if fresh:
            self.offline_streak = 0
            self.offline_alerted = False

        observed = metrics.grid_on(self.grid_rule, self.ac_vol_threshold, self.ac_power_threshold)
        if observed is GridState.UNKNOWN:
            self.reset_evidence()
            if self.grid_on is not GridState.UNKNOWN and not self._no_field_warned:
                self.log("当前采样不足以确认市电状态，保留已确认状态", "WARN")
                self._no_field_warned = True
            return []

        notices: list[Notice] = []
        if grid_fresh:
            self._no_field_warned = False
            self.outage_streak = min(self.confirm_samples, self.outage_streak + 1) if observed is False else 0
            if self.grid_on is GridState.UNKNOWN and observed is True:
                self.grid_on = True
                self._reset_pending()
                self.log(f"初始状态：市电正常（电量 {self._soc_text(metrics)}）")
            elif observed != self.grid_on:
                self.pending = self.pending + 1 if observed == self.pending_value else 1
                self.pending_value = observed
                if self.pending >= self.confirm_samples:
                    self.grid_on = observed
                    self._reset_pending()
                    notices.extend(self._on_transition(observed, metrics, ts, elapsed_ts))
            else:
                self._reset_pending()

        if (observed is True and self.grid_on is False) or self.grid_on is GridState.UNKNOWN:
            return notices

        if fresh:
            self._check_floor_advice(metrics)
        if soc_fresh or (grid_fresh and notices):
            notices.extend(self._check_low_battery(metrics, ts, elapsed_ts))
        if grid_fresh:
            notices.extend(self._check_outage_reminder(metrics, ts, elapsed_ts))
            if self.grid_on is False:
                load = metrics.out_w or metrics.ac_in_w
                if self._last_outage_sample_mono is not None and self._last_outage_sample_w is not None:
                    self._outage_energy_wh_acc += (
                        float(self._last_outage_sample_w) * max(0.0, elapsed_ts - self._last_outage_sample_mono) / 3600.0
                    )
                self._last_outage_sample_mono = elapsed_ts
                self._last_outage_sample_w = load
                self.outage_samples.append((elapsed_ts, load))
                if len(self.outage_samples) > 2000:
                    del self.outage_samples[:1000]

        return notices

    def _check_floor_advice(self, metrics: Metrics) -> None:
        if metrics.min_dsg_soc is not None:
            self.device_floor = float(metrics.min_dsg_soc)
        if self._floor_warned or self.device_floor is None:
            return
        thresholds = self.thresholds
        if not thresholds:
            return
        floor = self.device_floor
        lowest = min(thresholds)
        if lowest <= floor:
            suggest = int(floor) + 5
            self.log(
                f"配置说明：设备放电下限是 {floor:g}%，而最低告警档设成了 {lowest:g}% —— "
                f"设备触及下限会直接切断输出，该档位来不及提醒。"
                f"已自动按 {suggest}% 作为最低档（auto_safe_threshold = true）；"
                f"当前生效档位：{self.effective_thresholds()}",
                "INFO",
            )
        self._floor_warned = True

    def _on_transition(self, grid_on: bool, metrics: Metrics, ts: float, elapsed_ts: float | None = None) -> list[Notice]:
        elapsed = ts if elapsed_ts is None else elapsed_ts
        if not grid_on:
            self.outage_started_at = ts
            self._outage_started_mono = elapsed
            self.outage_start_soc = metrics.soc
            self.outage_samples = []
            self._outage_energy_wh_acc = 0.0
            self._last_outage_sample_mono = None
            self._last_outage_sample_w = None
            self.last_outage_reminder = ts
            self._last_outage_reminder_mono = elapsed
            self.log(f"检测到停电：市电中断，已切换电池供电（电量 {self._soc_text(metrics)}）", "WARN")
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"剩余电量：{self._soc_text(metrics)}\n"
                f"预计可支撑：{self._runtime_text(metrics)}\n"
                f"{self._load_text(metrics)}"
                f"台式机仍在供电，请尽快保存工作、必要时关机。"
            )
            return [Notice("outage", f"⚠️ 停电：{self.device_name} 已切换到电池供电", body, urgent=True)]

        duration = ""
        summary_lines = []
        if self.outage_started_at is not None:
            base_elapsed = self._outage_started_mono if self._outage_started_mono is not None else self.outage_started_at
            seconds = max(0, int(elapsed - base_elapsed))
            duration = f"停电时长：{format_duration(seconds)}　"
            used_wh = self._outage_energy_wh()
            if used_wh is not None:
                summary_lines.append(f"本次耗电：约 {used_wh:.0f} Wh")
            if self.outage_start_soc is not None and metrics.soc is not None:
                drop = self.outage_start_soc - metrics.soc
                if drop > 0:
                    summary_lines.append(f"电量变化：{self.outage_start_soc:.0f}% → {metrics.soc:.0f}%（-{drop:.0f}%）")
            self.outage_started_at = None
            self._outage_started_mono = None
            self.outage_start_soc = None

        self.log("市电已恢复", "WARN")
        self.notified_thresholds.clear()
        self.low_reminder_level = None
        self.outage_samples.clear()
        self._outage_energy_wh_acc = 0.0
        self._last_outage_sample_mono = None
        self._last_outage_sample_w = None
        self.last_outage_reminder = None
        self._last_outage_reminder_mono = None
        if not self.notify_recovery:
            return []

        extra = ("\n" + "\n".join(summary_lines)) if summary_lines else ""
        body = (
            f"{script_name()}\n时间：{now_str(ts)}\n{duration}\n"
            f"当前电量：{self._soc_text(metrics)}{extra}"
        )
        return [Notice("recovery", f"✅ 市电已恢复（{self.device_name} 回到充电状态）", body)]

    def _outage_energy_wh(self) -> float | None:
        if self._outage_energy_wh_acc > 0:
            return self._outage_energy_wh_acc
        if len(self.outage_samples) < 2:
            return None
        total = 0.0
        for (t0, w0), (t1, _w1) in zip(self.outage_samples, self.outage_samples[1:]):
            if w0 is not None:
                total += float(w0) * max(0.0, t1 - t0) / 3600.0
        return total if total > 0 else None

    @staticmethod
    def _load_text(metrics: Metrics) -> str:
        out_w = metrics.out_w or metrics.ac_in_w
        parts = []
        if out_w:
            parts.append(f"当前负载：{out_w:.0f} W")
        raw = metrics.raw or {}
        temp = next((raw[k] for k in ("bms_max_cell_temp", "temperature", "inv_temperature", "cell_temp")
                     if isinstance(raw.get(k), (int, float))), None)
        if temp is not None:
            parts.append(f"电芯温度：{float(temp):.0f}℃")
        soh = next((raw[k] for k in ("cms_batt_soh", "bms_batt_soh", "soh", "real_soh")
                    if isinstance(raw.get(k), (int, float))), None)
        if soh is not None:
            parts.append(f"健康度：{float(soh):.0f}%")
        return ("　".join(parts) + "\n") if parts else ""

    def _check_low_battery(self, metrics: Metrics, ts: float, elapsed_ts: float | None = None) -> list[Notice]:
        elapsed = ts if elapsed_ts is None else elapsed_ts
        if not valid_soc(metrics.soc):
            return []
        soc = float(metrics.soc)
        # 电量回升超过门槛 + 滞回值后重置提醒
        self.notified_thresholds = {t for t in self.notified_thresholds if soc < t + self.low_battery_hysteresis}

        if self.low_battery_only_on_outage and self.grid_on is not False:
            return []

        for threshold in self.effective_thresholds():
            if soc > threshold or threshold in self.notified_thresholds:
                continue
            self.notified_thresholds.add(threshold)
            self.low_reminder_level = threshold
            self.last_low_reminder = ts
            self._last_low_reminder_mono = elapsed
            label = "🔴 电量严重不足" if threshold <= 10 else "🔋 电量不足"
            title = f"{label}：{self.device_name} 剩余 {soc:.0f}%（阈值 {threshold:g}%）"
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"{'仍处于停电状态' if self.grid_on is False else '市电正常'}\n"
                f"剩余电量：{soc:.0f}%\n"
                f"预计可支撑：{self._runtime_text(metrics)}\n"
                f"建议立即保存工作并让台式机正常关机，避免电池耗尽突然断电。"
            )
            return [Notice("low_battery", title, body, urgent=threshold <= 20)]
        return []

    def _check_outage_reminder(self, metrics: Metrics, ts: float, elapsed_ts: float | None = None) -> list[Notice]:
        elapsed = ts if elapsed_ts is None else elapsed_ts
        if self.grid_on is not False:
            return []
        notices: list[Notice] = []

        rem_base = self._last_outage_reminder_mono if self._last_outage_reminder_mono is not None else self.last_outage_reminder
        if self.repeat_outage_minutes > 0 and rem_base is not None:
            if elapsed - rem_base >= self.repeat_outage_minutes * 60:
                self.last_outage_reminder = ts
                self._last_outage_reminder_mono = elapsed
                start_base = self._outage_started_mono if self._outage_started_mono is not None else (
                    self.outage_started_at if self.outage_started_at is not None else elapsed
                )
                body = (
                    f"{script_name()}\n"
                    f"时间：{now_str(ts)}\n"
                    f"停电已持续：{format_duration(elapsed - start_base)}\n"
                    f"剩余电量：{self._soc_text(metrics)}\n"
                    f"预计可支撑：{self._runtime_text(metrics)}"
                )
                notices.append(Notice("outage", "⏳ 停电仍在持续", body))

        low_base = self._last_low_reminder_mono or self.last_low_reminder
        if (
            self.repeat_low_battery_minutes > 0
            and self.low_reminder_level is not None
            and valid_soc(metrics.soc)
            and float(metrics.soc) <= self.low_reminder_level
            and elapsed - low_base >= self.repeat_low_battery_minutes * 60
        ):
            self.last_low_reminder = ts
            self._last_low_reminder_mono = elapsed
            body = (
                f"{script_name()}\n"
                f"时间：{now_str(ts)}\n"
                f"剩余电量：{self._soc_text(metrics)}\n"
                f"预计可支撑：{self._runtime_text(metrics)}"
            )
            notices.append(Notice("low_battery", f"🔋 {self.device_name} 电量仍然偏低", body, urgent=True))
        return notices

    def feed_failure(self, ts: float, *, reset_evidence: bool = True) -> list[Notice]:
        if reset_evidence:
            self.reset_evidence()
        self.offline_streak += 1
        limit = self.notify_device_offline_after
        if limit <= 0 or self.offline_streak < limit or self.offline_alerted:
            return []
        self.offline_alerted = True
        body = (
            f"{script_name()}\n"
            f"时间：{now_str(ts)}\n"
            f"已连续 {self.offline_streak} 次读取不到 {self.device_name} 数据，可能原因：\n"
            f"· 设备关机或网络掉线\n"
            f"· EcoFlow 云端接口异常 / 限频\n"
            f"· 本机网络中断\n"
            f"（此提醒不会重复发送，恢复取数后自动复位）"
        )
        return [Notice("device_offline", f"❗ {self.device_name} 数据读取失败", body)]

    def filter_quiet(self, notices: list[Notice], metrics: Metrics | None, ts: float) -> list[Notice]:
        if not self.in_quiet_hours(ts):
            return notices
        min_soc = self.quiet_hours_min_soc
        kept: list[Notice] = []
        for n in notices:
            if n.kind == "shutdown" or (n.kind == "outage" and "停电" in n.title):
                kept.append(n)
            elif (
                n.kind in ("low_battery", "device_offline")
                and metrics is not None
                and metrics.soc is not None
                and metrics.soc <= min_soc
            ):
                kept.append(n)
        return kept

    @staticmethod
    def _soc_text(metrics: Metrics) -> str:
        return "未知" if metrics.soc is None else f"{metrics.soc:.0f}%"

    def _runtime_text(self, metrics: Metrics) -> str:
        estimate = estimate_runtime_minutes(metrics, self.capacity_wh)
        if estimate is not None:
            load = metrics.out_w or metrics.ac_in_w or 0.0
            return f"{format_minutes(estimate)}（按当前负载 {load:.0f} W 估算）"
        if metrics.remain_min:
            return f"{format_minutes(metrics.remain_min)}（设备上报）"
        return "未知（负载太低，设备没有给出估算）"
