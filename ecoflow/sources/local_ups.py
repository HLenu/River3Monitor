from __future__ import annotations

import subprocess
import sys
from typing import Any

from ecoflow.sources.base import BaseSource


def local_power_status() -> dict[str, Any]:
    info: dict[str, Any] = {"available": False, "platform": sys.platform}
    if sys.platform != "win32":
        return info
    import ctypes

    class SYSTEM_POWER_STATUS(ctypes.Structure):
        _fields_ = [
            ("ACLineStatus", ctypes.c_ubyte),
            ("BatteryFlag", ctypes.c_ubyte),
            ("BatteryLifePercent", ctypes.c_ubyte),
            ("SystemStatusFlag", ctypes.c_ubyte),
            ("BatteryLifeTime", ctypes.c_ulong),
            ("BatteryFullLifeTime", ctypes.c_ulong),
        ]

    try:
        status = SYSTEM_POWER_STATUS()
        if ctypes.windll.kernel32.GetSystemPowerStatus(ctypes.byref(status)):
            ac_line = {0: "断开（电池供电）", 1: "接通"}.get(status.ACLineStatus, "未知")
            no_battery = bool(status.BatteryFlag & 0x80)
            percent = status.BatteryLifePercent
            if percent == 255 or percent > 100 or no_battery:
                percent = None
            info.update({
                "available": True,
                "ac_line": ac_line,
                "no_battery": no_battery,
                "battery_percent": percent,
                "battery_minutes": None if status.BatteryLifeTime == 0xFFFFFFFF else status.BatteryLifeTime // 60,
            })
    except Exception as exc:
        info["error"] = str(exc)
    return info


def local_battery_devices() -> list[str]:
    if sys.platform != "win32":
        return []
    devices: list[str] = []
    try:
        import win32com.client

        wmi = win32com.client.GetObject("winmgmts:")
        for bat in wmi.InstancesOf("Win32_Battery"):
            name = getattr(bat, "Name", "") or getattr(bat, "DeviceID", "Battery")
            status = getattr(bat, "BatteryStatus", "")
            est = getattr(bat, "EstimatedChargeRemaining", "")
            devices.append(f"{name}|{status}|{est}")
    except Exception:
        pass
    return devices


def local_source_read() -> dict[str, Any] | None:
    status = local_power_status()
    if not status.get("available"):
        return None
    if status.get("no_battery") is True:
        return None
    ac_line = status.get("ac_line")
    if ac_line not in ("接通", "断开（电池供电）"):
        return None
    percent = status.get("battery_percent")
    out: dict[str, Any] = {
        "local_ac_line": 1 if ac_line == "接通" else 0,
        "local_ac_line_text": ac_line,
    }
    if isinstance(percent, int) and 0 <= percent <= 100:
        out["local_battery_percent"] = percent
    minutes = status.get("battery_minutes")
    if isinstance(minutes, int) and 0 < minutes < 24 * 60:
        out["local_battery_minutes"] = minutes
    return out


class LocalUpsSource(BaseSource):
    """Windows 本机 UPS / 电池直读通道。"""

    @property
    def name(self) -> str:
        return "local"

    def start(self) -> None:
        pass

    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        return local_source_read()

    def stop(self) -> None:
        pass

    def is_healthy(self) -> bool:
        return local_source_read() is not None
