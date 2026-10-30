"""UI 状态桥接：将 LiveSnapshot 与历史 CSV 数据映射为界面直接使用的数据结构。"""

from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path

from app import resources
from ecoflow.models import GridState, LiveSnapshot
from ecoflow.storage.history import load_rows, series, summarize


@dataclass
class LiveStatus:
    soc: int | None = None
    in_w: float | None = None
    out_w: float | None = None
    remain: str = ""
    grid_ok: bool | None = None
    grid: str = "未知"
    source: str = ""
    device: str = ""
    temp: float | None = None
    updated: str = ""
    events: list[str] = field(default_factory=list)

    def apply_snapshot(self, snap: LiveSnapshot) -> None:
        if snap.soc is not None:
            self.soc = int(snap.soc)
        elif getattr(snap, "battery", None) is not None:
            self.soc = int(snap.battery)
        else:
            self.soc = None

        if snap.in_w is not None:
            self.in_w = snap.in_w
        elif getattr(snap, "in_power", None) is not None:
            self.in_w = snap.in_power
        else:
            self.in_w = None

        if snap.out_w is not None:
            self.out_w = snap.out_w
        elif getattr(snap, "out_power", None) is not None:
            self.out_w = snap.out_power
        else:
            self.out_w = None

        if snap.remain_min is not None:
            h, m = divmod(int(snap.remain_min), 60)
            self.remain = f"{h}h{m:02d}m" if h else f"{m}m"
        elif snap.remain_text:
            self.remain = snap.remain_text
        else:
            self.remain = ""

        if getattr(snap, "temp", None) is not None:
            self.temp = snap.temp
        elif getattr(snap, "temp_c", None) is not None:
            self.temp = snap.temp_c
        else:
            self.temp = None

        if snap.grid is True or snap.grid == GridState.ONLINE:
            self.grid_ok = True
            self.grid = "正常"
        elif snap.grid is False or snap.grid == GridState.OFFLINE:
            self.grid_ok = False
            self.grid = "中断"
        else:
            self.grid_ok = None
            self.grid = snap.grid_text or "未知"

        if snap.source:
            self.source = snap.source
        if snap.device:
            self.device = snap.device
        if snap.ts:
            self.updated = time.strftime("%H:%M:%S", time.localtime(snap.ts))


def history_snapshot(path: Path | None = None, max_age: float = 45.0) -> LiveSnapshot | None:
    csv_path = path or (resources.logs_dir() / "history.csv")
    if not csv_path.exists():
        return None
    rows = load_rows(csv_path, limit=1)
    if not rows:
        return None
    row = rows[-1]
    now = time.time()
    try:
        row_ts = float(row.get("ts", 0))
    except (TypeError, ValueError):
        row_ts = 0.0

    time_str = str(row.get("time", ""))
    updated_str = time_str.split()[-1] if time_str else ""
    is_stale = (now - row_ts > max_age) if row_ts > 0 else True

    # 检查 state/monitor_state.json 是否记录了离线状态
    state_file = resources.app_dir() / "state" / "monitor_state.json"
    if state_file.exists():
        try:
            import json

            s_data = json.loads(state_file.read_text(encoding="utf-8"))
            if s_data.get("offline") is True:
                is_stale = True
        except Exception:
            pass

    if is_stale:
        return LiveSnapshot(
            ts=row_ts or now,
            device=str(row.get("device", "")),
            source=f"后台监控 (通信超时/最后更新 {updated_str})" if updated_str else "后台监控 (通信超时)",
            grid=GridState.UNKNOWN,
            grid_text="通信超时 (设备离线)",
            soc=None,
            in_w=None,
            out_w=None,
            remain_min=None,
            remain_text="",
            temp=None,
            updated=updated_str,
            fresh=False,
        )

    raw_grid = row.get("grid")
    grid_bool = True if str(raw_grid) in ("1", "正常") else (False if str(raw_grid) in ("0", "中断") else GridState.UNKNOWN)
    soc_val = float(row["soc"]) if row.get("soc") not in (None, "") else None
    in_w_val = float(row["in_w"]) if row.get("in_w") not in (None, "") else None
    out_w_val = float(row["out_w"]) if row.get("out_w") not in (None, "") else None
    remain_raw = row.get("remain_min") if row.get("remain_min") not in (None, "") else row.get("remain_m")
    remain_val = float(remain_raw) if remain_raw not in (None, "") else None
    temp_val = float(row["temp"]) if row.get("temp") not in (None, "") else None

    return LiveSnapshot(
        ts=row_ts or now,
        device=str(row.get("device", "")),
        source=f"后台监控 ({row.get('source', '')})",
        grid=grid_bool,
        grid_text="市电正常" if grid_bool is True else ("停电中" if grid_bool is False else "未知"),
        soc=soc_val,
        in_w=in_w_val,
        out_w=out_w_val,
        remain_min=remain_val,
        remain_text=f"{int(remain_val)}m" if remain_val else "",
        temp=temp_val,
        updated=updated_str,
        fresh=True,
    )


def history_series(hours: int = 24, path: Path | None = None) -> list[dict]:
    csv_path = path or (resources.logs_dir() / "history.csv")
    res = series(csv_path, hours=hours)
    if isinstance(res, dict):
        return res.get("points") or []
    return res or []


def history_summary(hours: int = 24, path: Path | None = None) -> dict:
    csv_path = path or (resources.logs_dir() / "history.csv")
    return summarize(csv_path, hours=hours)


def history_summary(hours: int = 24, path: Path | None = None) -> dict:
    csv_path = path or (resources.logs_dir() / "history.csv")
    return summarize(csv_path, hours=hours)
