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
    return grid_observation(metrics, rule, ac_vol_threshold, ac_power_threshold)[0]


def grid_observation(
    metrics: Metrics,
    rule: str = "auto",
    ac_vol_threshold: float = 100.0,
    ac_power_threshold: float = 5.0,
    field_times: dict[str, float] | None = None,
) -> tuple[bool | GridState, tuple[str, ...]]:
    """返回电网判定和支持该判定的采样字段。"""
    if isinstance(metrics.ac_line, bool):
        return metrics.ac_line, ("ac_line",)

    voltage = metrics.ac_in_vol
    if voltage is not None and not 0 <= voltage < math.inf:
        voltage = None
    if rule == "ac_vol":
        if voltage is None:
            return GridState.UNKNOWN, ()
        return voltage >= ac_vol_threshold, ("ac_in_vol",)

    power_field = "ac_in_w" if metrics.ac_in_w is not None else "in_sum_w"
    power = getattr(metrics, power_field)
    if power is not None and not 0 <= power < math.inf:
        power = None
    charge = metrics.chg_state
    if charge not in (0, 1, 2):
        charge = None
    power_fields = (power_field,)
    if rule == "auto" and power_field == "in_sum_w" and power is not None and metrics.pv_w:
        power = max(0, power - metrics.pv_w)
        power_fields += ("pv_w",)

    above_ceiling = (
        metrics.soc is not None
        and metrics.max_chg_soc is not None
        and metrics.soc > metrics.max_chg_soc + 1
    )

    # 显式规则严格只依据用户指定的维度，不被其他原始标志位劫持
    if rule == "ac_power":
        if power is None:
            return GridState.UNKNOWN, ()
        if power > ac_power_threshold:
            return True, power_fields
        if charge is None:
            return False, power_fields
        return charge != 1 or above_ceiling, power_fields + ("chg_state",)

    if rule == "chg_state":
        if charge is None:
            return GridState.UNKNOWN, ()
        return charge != 1, ("chg_state",)

    if rule == "auto":
        raw = metrics.raw
        plug_zero_key = next(
            (
                key
                for key in ("plug_in_info_ac_charger_flag", "ac_charger_flag", "plug_in_info_ac_in_flag")
                if type(raw.get(key)) in (int, float, str) and raw[key] in (0, "0")
            ),
            None,
        )

        def pick_freshest(candidates: list[tuple[str, ...]]) -> tuple[str, ...]:
            if not field_times or len(candidates) <= 1:
                return candidates[0]
            return max(
                candidates,
                key=lambda group: max(
                    (field_times.get(metrics.used_keys.get(field, field), -math.inf) for field in group),
                    default=-math.inf,
                ),
            )

        if voltage is not None:
            if voltage < ac_vol_threshold:
                if (power_field == "ac_in_w" and power is not None and power > ac_power_threshold) or charge == 2:
                    return GridState.UNKNOWN, ()
                proofs: list[tuple[str, ...]] = [("ac_in_vol",)]
                if plug_zero_key is not None:
                    proofs.append((plug_zero_key,))
                return False, pick_freshest(proofs)
            if power is not None and power <= ac_power_threshold and charge == 1 and not above_ceiling:
                proofs = [power_fields + ("chg_state",)]
                if plug_zero_key is not None:
                    proofs.append((plug_zero_key,))
                return False, pick_freshest(proofs)
            if plug_zero_key is not None:
                return GridState.UNKNOWN, ()
            return True, ("ac_in_vol",)

        if plug_zero_key is not None and (
            (power_field == "ac_in_w" and power is not None and power > ac_power_threshold)
            or charge == 2
        ):
            return GridState.UNKNOWN, ()

        if power is not None:
            if power > ac_power_threshold:
                if plug_zero_key is not None:
                    return GridState.UNKNOWN, ()
                return True, power_fields
            proofs = []
            if charge == 1 and not above_ceiling:
                proofs.append(power_fields + ("chg_state",))
            elif charge == 2 or above_ceiling:
                if plug_zero_key is None:
                    return GridState.UNKNOWN, ()
            if metrics.out_w is not None and metrics.out_w > ac_power_threshold and charge != 2 and not above_ceiling:
                proofs.append(power_fields + ("out_w",))
            if plug_zero_key is not None:
                proofs.append((plug_zero_key,))
            if proofs:
                return False, pick_freshest(proofs)
            if metrics.soc is not None and metrics.soc >= 98:
                return True, power_fields
            return GridState.UNKNOWN, ()

        if plug_zero_key is not None:
            return False, (plug_zero_key,)

        if charge is not None:
            return charge != 1, ("chg_state",)

    return GridState.UNKNOWN, ()


def valid_soc(soc: float | None) -> bool:
    return type(soc) in (int, float) and 0 <= soc <= 100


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
