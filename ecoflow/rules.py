from __future__ import annotations

import json
import math
import re
import time
from datetime import datetime
from typing import Any

from ecoflow.models import GridState, Metrics


CHG_STATE_TEXT = {0: "空闲", 1: "放电中", 2: "充电中"}


def now_str(ts: float | None = None) -> str:
    return datetime.fromtimestamp(ts if ts is not None else time.time()).strftime("%Y-%m-%d %H:%M:%S")


def hhmm(ts: float | None = None) -> str:
    return datetime.fromtimestamp(ts if ts is not None else time.time()).strftime("%H:%M:%S")


def format_minutes(minutes: float | None) -> str:
    if minutes is None:
        return "未知"
    mins = max(0, int(round(minutes)))
    if mins >= 60:
        return f"{mins // 60} 小时 {mins % 60} 分钟"
    return f"{mins} 分钟"


def format_duration(seconds: float) -> str:
    secs = max(0, int(round(seconds)))
    if secs < 60:
        return f"{secs} 秒"
    return format_minutes(secs / 60)


def mask_account(value: str) -> str:
    val = str(value or "")
    if "@" in val:
        name, _, domain = val.partition("@")
        return (name[:2] + "***@" + domain) if len(name) > 2 else ("***@" + domain)
    digits = re.sub(r"\D", "", val)
    return digits[:3] + "****" + digits[-4:] if len(digits) >= 7 else "***"


def normalize_login_identity(account: str, area_code: str = "86") -> tuple[str, str, str]:
    """标准化登录凭证为 (email, phone, areaCode)。"""
    acct = (account or "").strip()
    area = re.sub(r"\D", "", str(area_code or ""))
    if "@" in acct:
        return acct, "", area[:3] if len(area) > 3 else (area or "86")

    digits = re.sub(r"\D", "", acct)
    if not digits:
        if len(area) > 3:
            for cut in (2, 3, 1):
                rest = area[cut:]
                if 10 <= len(rest) <= 15:
                    return "", rest, area[:cut]
        return "", "", area or "86"

    if len(area) > 3:
        common_areas = ("86", "91", "81", "82", "65", "66", "60", "62", "84", "44", "49", "33", "39", "1")
        area = area[:2] if area[:2] in common_areas else area[:3]
    area = area or "86"
    if digits.startswith(area) and len(digits) > len(area) + 9:
        digits = digits[len(area):]
    return "", digits, area


# 字段识别候选正则列表（按优先级排列）
KEY_CANDIDATES: dict[str, list[str]] = {
    "soc": [
        r"^local_battery_percent$",
        r"^f32_show_soc$",
        r"^bms_batt_soc$",
        r"^cms_batt_soc$",
        r"^bms_bmsStatus\.soc$",
        r"^pd\.soc$",
        r"^ems_batt_soc$",
        r"^act_soc$",
        r"^soc$",
        r"batt_soc$",
        r"(^|\.)soc$",
    ],
    "ac_in_vol": [
        r"^plug_in_info_ac_in_vol$",
        r"^inv\.acInVol$",
        r"^ac_in_vol$",
        r"ac_in_vol",
        r"acInVol",
        r"ac_input_vol",
    ],
    "ac_in_w": [
        r"^pow_get_ac_in$",
        r"^inv\.inputWatts$",
        r"^ac_in_w$",
        r"ac_in_watt",
        r"acInWatts",
        r"^inv\.acInWatts$",
    ],
    "in_sum_w": [r"^pow_in_sum_w$", r"^pd\.wattsInSum$", r"^watts_in_sum$", r"^inv\.inputWatts$", r"in_sum_w"],
    "pv_w": [r"^pow_get_pv$", r"^mppt\.inWatts$", r"^pv_in_w$", r"^mppt\.pvInWatts$", r"pv.*watt"],
    "chg_state": [r"^bms_chg_dsg_state$", r"^pd\.chgDsgState$", r"^bms_emsStatus\.chgState$", r"chg_dsg_state", r"chgDsgState"],
    "remain_min": [r"^bms_dsg_rem_time$", r"^pd\.remainTime$", r"^cms_dsg_rem_time$", r"dsg_rem_time", r"remainTime"],
    "out_w": [r"^pow_out_sum_w$", r"^pd\.wattsOutSum$", r"^pow_get_ac_out$", r"^inv\.outputWatts$", r"outputWatts"],
    "min_dsg_soc": [r"^cms_min_dsg_soc$", r"^ems\.minDsgSoc$", r"min_dsg_soc"],
    "local_battery_minutes": [r"^local_battery_minutes$"],
    "local_ac_line": [r"^local_ac_line$"],
    "max_chg_soc": [r"^cms_max_chg_soc$", r"^ems\.maxChargeSoc$", r"max_chg_soc"],
}


def extract_metrics(raw: dict[str, Any]) -> Metrics:
    """从原始数据字典中提取标准 Metrics 模型。"""
    m = Metrics(raw=dict(raw or {}))

    def pick(field: str) -> tuple[str | None, float | None]:
        keys = sorted(
            (k for k in m.raw if isinstance(k, str)),
            key=lambda k: (1 if re.match(r"^msg\d+_\d+", k) else 0, len(k)),
        )
        for pattern in KEY_CANDIDATES[field]:
            for real_key in keys:
                if re.search(pattern, real_key, re.IGNORECASE):
                    val = m.raw[real_key]
                    if isinstance(val, bool) or val is None:
                        continue
                    try:
                        val_num = float(val)
                    except (TypeError, ValueError, OverflowError):
                        continue
                    if not math.isfinite(val_num):
                        continue
                    if field in ("soc", "max_chg_soc", "min_dsg_soc") and not (0 <= val_num <= 100):
                        continue
                    if field == "chg_state" and val_num not in (0, 1, 2):
                        continue
                    if field == "local_ac_line" and val_num not in (0, 1):
                        continue
                    if field in ("ac_in_vol", "ac_in_w", "in_sum_w", "pv_w", "remain_min", "local_battery_minutes") and val_num < 0:
                        continue
                    return real_key, val_num
        return None, None

    for field in (
        "soc", "ac_in_vol", "ac_in_w", "in_sum_w", "pv_w", "remain_min",
        "max_chg_soc", "out_w", "min_dsg_soc",
    ):
        k, v = pick(field)
        if k is not None:
            setattr(m, field, v)
            m.used_keys[field] = k

    k_chg, v_chg = pick("chg_state")
    if k_chg is not None:
        m.chg_state = int(v_chg)
        m.used_keys["chg_state"] = k_chg

    if m.out_w is not None and m.out_w < 0:
        m.out_w = abs(m.out_w)

    k_ac, v_ac = pick("local_ac_line")
    if k_ac is not None:
        m.ac_line = bool(int(v_ac))
        m.used_keys["ac_line"] = k_ac

    k_min, v_min = pick("local_battery_minutes")
    if k_min is not None and v_min is not None and v_min > 0:
        m.remain_min = float(v_min)
        m.used_keys["remain_min"] = k_min

    # 固件异常单位修正：若 remain_min 在 600 到 2400 之间且不是 local_battery_minutes，推断单位为秒并转为分钟
    if (
        m.remain_min is not None
        and m.used_keys.get("remain_min") != "local_battery_minutes"
        and 600 < m.remain_min <= 2400
    ):
        m.remain_min = m.remain_min / 60.0

    return m


def evaluate_grid(
    metrics: Metrics,
    rule: str = "auto",
    ac_vol_threshold: float = 100.0,
    ac_power_threshold: float = 5.0,
) -> bool | GridState:
    """根据优先级与规则判定市电状态。"""
    if metrics.ac_line is not None:
        return bool(metrics.ac_line)

    if rule == "ac_vol":
        return metrics.ac_in_vol >= ac_vol_threshold if metrics.ac_in_vol is not None else GridState.UNKNOWN

    # 检查硬件充电插头状态（若存在且为 0 则必然未插市电）
    raw = metrics.raw or {}
    for k in ("plug_in_info_ac_charger_flag", "ac_charger_flag", "plug_in_info_ac_in_flag"):
        if k in raw:
            try:
                if int(raw[k]) == 0:
                    return False
            except (ValueError, TypeError):
                pass

    power = metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w

    above_ceiling = (
        metrics.soc is not None
        and metrics.max_chg_soc is not None
        and metrics.soc > metrics.max_chg_soc + 1
    )

    if rule == "ac_power":
        if power is not None and metrics.chg_state is not None:
            if power > ac_power_threshold:
                return True
            if metrics.chg_state == 1:
                return True if above_ceiling else False
            return True
        if power is not None:
            return power > ac_power_threshold
        return GridState.UNKNOWN

    if rule == "chg_state":
        if metrics.chg_state is not None:
            return metrics.chg_state != 1
        return GridState.UNKNOWN

    # auto 规则：多维度协同决策
    if rule == "auto":
        # 1. 明确的输入电压为核心第一依据
        if metrics.ac_in_vol is not None:
            if metrics.ac_in_vol < ac_vol_threshold:
                return False  # 输入电压低于阈值（如断电 0V），断定停电
            # 输入电压正常（如 220V），但处于明确放电中且无输入功率，判定停电
            if power is not None and power <= ac_power_threshold and metrics.chg_state == 1:
                if not above_ceiling:
                    return False
            return True

        # 2. 无电压字段时，根据输入功率与输出负载协同判定
        if power is not None:
            if power > ac_power_threshold:
                return True
            # 输入功率 <= 阈值（0W）：
            # 若有负载输出（如电脑 120W 在工作），但无市电输入，必定由电池逆变供电 -> 停电！
            if metrics.out_w is not None and metrics.out_w > ac_power_threshold:
                return False
            # 明确放电中
            if metrics.chg_state == 1:
                if above_ceiling:
                    return GridState.UNKNOWN
                return False
            # 电池已满且无负载时，推断为市电旁路浮充
            if metrics.soc is not None and metrics.soc >= 98:
                return True
            return False

        if metrics.chg_state is not None:
            return metrics.chg_state != 1

    return GridState.UNKNOWN


def estimate_runtime_minutes(metrics: Metrics, capacity_wh: float, fallback_floor: float = 5.0) -> float | None:
    """根据电池可用容量及当前负载估算可用续航时间（分钟）。"""
    if metrics.chg_state == 2 or (metrics.ac_in_w and metrics.out_w is not None and metrics.ac_in_w > metrics.out_w):
        return None
    load = metrics.out_w if metrics.out_w else (metrics.ac_in_w or 0.0)
    if metrics.soc is None or capacity_wh <= 0 or not load or load < 5:
        return None
    floor = metrics.min_dsg_soc if metrics.min_dsg_soc is not None else fallback_floor
    usable_soc = max(0.0, float(metrics.soc) - float(floor))
    return capacity_wh * usable_soc / 100.0 / float(load) * 60.0


def telemetry_line(
    metrics: Metrics,
    *,
    remain_minutes: float | None = None,
    temp: float | None = None,
) -> str:
    """生成标准单行遥测摘要。"""
    parts: list[str] = []
    if metrics.soc is not None:
        parts.append(f"电量 {float(metrics.soc):.1f}%")
    if metrics.out_w is not None:
        parts.append(f"输出 {float(metrics.out_w):.0f} W")
    if metrics.ac_in_w is not None:
        parts.append(f"输入 {float(metrics.ac_in_w):.0f} W")
    state = CHG_STATE_TEXT.get(metrics.chg_state if metrics.chg_state is not None else -1, "状态未知")
    parts.append(state)
    if remain_minutes:
        parts.append(f"剩余 {format_minutes(remain_minutes)}")
    if temp is not None:
        parts.append(f"电芯 {float(temp):.0f}℃")
    return "遥测：" + " · ".join(parts)


def status_line(
    metrics: Metrics | None,
    grid: bool | GridState,
    *,
    ts: float,
    source: str,
    fresh: bool,
) -> str:
    """生成 river3_status 协议 JSON 行。"""
    source_map = {
        "ble": "ble", "app": "cloud", "public": "cloud",
        "cloud": "cloud", "local": "local", "heartbeat": "local"
    }
    grid_str = "online" if grid is True else ("offline" if grid is False else "unknown")
    return json.dumps({
        "type": "river3_status",
        "version": 1,
        "ts": ts,
        "source": source_map.get(source, "local"),
        "grid": grid_str,
        "fresh": fresh,
        "soc": metrics.soc if metrics is not None else None,
        "out_w": metrics.out_w if metrics is not None else None,
        "in_w": (metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w)
                if metrics is not None else None,
    }, allow_nan=False, separators=(",", ":"))
