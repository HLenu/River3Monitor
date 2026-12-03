"""UI 状态桥接：将 LiveSnapshot 与历史 CSV 数据映射为界面直接使用的数据结构。"""

from __future__ import annotations

import json
import math
import time
from dataclasses import dataclass, field
from pathlib import Path

from app import resources
from ecoflow.models import GridState, LiveSnapshot
from ecoflow.storage import history
from ecoflow.storage.config import Config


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
    background_active: bool = False
    events: list[str] = field(default_factory=list)

    sample_ts: float | None = None
    offline: bool = False

    def apply_snapshot(self, snap: LiveSnapshot, *, from_history: bool = False) -> None:
        if snap.device != self.device:
            self.sample_ts = None
        self.offline = snap.grid_text in ("通信中断", "通信超时 (设备离线)")
        # A live tick can repeat cached telemetry. Only CSV rows or new samples
        # identify a sample time, including the last CSV row of an offline device.
        if from_history or snap.fresh:
            self.sample_ts = snap.ts if math.isfinite(snap.ts) and snap.ts > 0 else None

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

        self.source = snap.source
        self.device = snap.device
        if snap.ts:
            self.updated = time.strftime("%H:%M:%S", time.localtime(snap.ts))


def history_snapshot(
    path: Path | None = None, max_age: float = 45.0, cfg=None, base_dir: Path | None = None,
) -> LiveSnapshot | None:
    base_dir = base_dir or getattr(cfg, "base_dir", None) or resources.app_dir()
    cfg = Config(cfg, base_dir) if isinstance(cfg, dict) else cfg or Config({}, base_dir)
    csv_path = path or history.history_path(base_dir, cfg)
    if not csv_path.is_file():
        return None
    read_last_row = getattr(history, "read_last_row", None)
    if read_last_row is None:
        rows = history.load_rows(csv_path, limit=1)
        row = rows[-1] if rows else None
    elif path is None:
        row = read_last_row(base_dir, cfg)
    else:
        row = read_last_row(base_dir, Config({"monitor": {"history_file": str(path.absolute())}}, base_dir))
    if row is None:
        return None
    now = time.time()
    try:
        row_ts = float(row.get("ts", 0))
    except (TypeError, ValueError):
        row_ts = 0.0

    time_str = str(row.get("time", ""))
    updated_str = time_str.split()[-1] if time_str else ""
    is_stale = (now - row_ts > max_age) if row_ts > 0 else True

    state_file = base_dir / str(cfg.get("monitor.state_file", "state/monitor_state.json"))
    try:
        state_data = json.loads(state_file.read_text(encoding="utf-8"))
        is_stale = is_stale or (isinstance(state_data, dict) and state_data.get("offline") is True)
    except (OSError, ValueError):
        pass

    if is_stale:
        return LiveSnapshot(
            ts=row_ts,
            device=str(row.get("device", "")),
            source=str(row.get("source") or ""),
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
        ts=row_ts,
        device=str(row.get("device", "")),
        source=str(row.get("source") or ""),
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


def resolve_history_path(cfg=None, base_dir: Path | None = None) -> Path:
    base_dir = base_dir or getattr(cfg, "base_dir", None) or resources.app_dir()
    return history.history_path(base_dir, Config(cfg, base_dir) if isinstance(cfg, dict) else cfg)


def history_series(hours: int = 24, path: Path | None = None, cfg=None, base_dir: Path | None = None) -> list[dict]:
    res = history.series(path or resolve_history_path(cfg, base_dir), hours=hours)
    if isinstance(res, dict):
        return res.get("points") or []
    return res or []


def history_summary(hours: int = 24, path: Path | None = None, cfg=None, base_dir: Path | None = None) -> dict:
    return history.summarize(path or resolve_history_path(cfg, base_dir), hours=hours)
