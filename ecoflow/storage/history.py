from __future__ import annotations

import csv
import math
import time
from datetime import datetime
from io import StringIO
from pathlib import Path
from typing import Any

CSV_HEADER = ["ts", "time", "device", "source", "grid", "soc", "out_w", "in_w", "remain_min", "temp"]


def history_path(base_dir: Path, cfg: Any = None) -> Path:
    if isinstance(base_dir, Path) and base_dir.suffix.lower() == ".csv":
        return base_dir
    rel = "logs/history.csv"
    if cfg is not None and hasattr(cfg, "get"):
        rel = str(cfg.get("monitor.history_file", rel) or rel)
    p = Path(rel)
    return p if p.is_absolute() else (base_dir / p)


def append_sample(
    base_dir: Path,
    cfg: Any,
    device: str,
    source: str,
    grid: Any,
    soc: Any,
    out_w: Any,
    in_w: Any,
    remain_min: Any,
    temp: Any,
    path: Path | None = None,
) -> None:
    """追加单条采样记录到 CSV 文件中。"""
    target = path or history_path(base_dir, cfg)
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        new_file = not target.exists()
        with target.open("a", newline="", encoding="utf-8") as fh:
            writer = csv.writer(fh)
            if new_file:
                writer.writerow(CSV_HEADER)
            writer.writerow([
                int(time.time()),
                datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
                device,
                source,
                "" if grid is None else (1 if grid else 0),
                "" if soc is None else f"{float(soc):.1f}",
                "" if out_w is None else f"{float(out_w):.0f}",
                "" if in_w is None else f"{float(in_w):.0f}",
                "" if remain_min is None else f"{float(remain_min):.0f}",
                "" if temp is None else f"{float(temp):.0f}",
            ])
    except Exception:
        pass


def load_rows(base_dir: Path, cfg: Any = None, hours: float = 24.0, limit: int | None = None) -> list[dict[str, Any]]:
    path = history_path(base_dir, cfg)
    if not path.exists():
        return []
    cutoff = time.time() - hours * 3600.0 if hours > 0 else 0
    rows: list[dict[str, Any]] = []
    try:
        with path.open("r", newline="", encoding="utf-8") as fh:
            for raw in csv.DictReader(fh):
                try:
                    ts = float(raw.get("ts") or 0)
                except (TypeError, ValueError):
                    continue
                if cutoff == 0 or ts >= cutoff:
                    rows.append(raw)
    except Exception:
        return []
    if limit is not None:
        return rows[-limit:] if limit > 0 else rows
    return rows


def read_last_row(base_dir: Path, cfg: Any = None) -> dict[str, Any] | None:
    """从文件尾部读取最近一条 CSV 记录。"""
    try:
        with history_path(base_dir, cfg).open("rb") as fh:
            header = fh.readline()
            data_start = fh.tell()
            end = fh.seek(0, 2)
            window = 8192
            while end > data_start:
                start = max(data_start, end - window)
                fh.seek(start)
                lines = fh.read(end - start).split(b"\n")
                first_line = 0 if start == data_start else 1
                row_end = len(lines)
                while row_end > first_line and not lines[row_end - 1].strip():
                    row_end -= 1
                in_quotes = False
                for index in range(row_end - 1, first_line - 1, -1):
                    # Escaped quotes occur in pairs, including in multiline fields.
                    in_quotes ^= bool(lines[index].count(b'"') % 2)
                    if not in_quotes:
                        record = b"\n".join(lines[index:row_end])
                        reader = csv.DictReader(StringIO((header + record).decode("utf-8-sig"), newline=""), strict=True)
                        return next(reader, None)
                if start == data_start:
                    break
                window *= 2
    except (OSError, UnicodeError, csv.Error):
        return None
    return None


def _num(row: dict[str, Any], key: str) -> float | None:
    try:
        val = row.get(key)
        return float(val) if val not in (None, "") else None
    except (TypeError, ValueError):
        return None


def series(base_dir: Path, cfg: Any = None, hours: float = 24.0, max_points: int = 240) -> dict[str, Any]:
    rows = load_rows(base_dir, cfg, hours)
    if not rows:
        return {"points": [], "hours": hours}
    step = max(1, len(rows) // max_points)
    points = []
    for row in rows[::step]:
        points.append({
            "ts": _num(row, "ts"),
            "soc": _num(row, "soc"),
            "out_w": _num(row, "out_w"),
            "in_w": _num(row, "in_w"),
            "grid": row.get("grid"),
        })
    return {"points": points, "hours": hours}


def summarize(base_dir: Path, cfg: Any = None, hours: float = 24.0) -> dict[str, Any]:
    rows = load_rows(base_dir, cfg, hours)
    if not rows:
        return {"rows": 0}
    socs = [v for v in (_num(r, "soc") for r in rows) if v is not None]
    outs = [v for v in (_num(r, "out_w") for r in rows) if v is not None]
    outages = 0
    outage_seconds = 0.0
    prev_grid = None
    outage_start = None
    for row in rows:
        flag = row.get("grid")
        ts = _num(row, "ts") or 0.0
        if flag == "0":
            if prev_grid != "0":
                outages += 1
                outage_start = ts
        elif prev_grid == "0" and outage_start is not None:
            outage_seconds += ts - outage_start
            outage_start = None
        prev_grid = flag
    if outage_start is not None and rows:
        outage_seconds += (_num(rows[-1], "ts") or 0.0) - outage_start

    est_wh = None
    previous = None
    for row in rows:
        ts, watts = _num(row, "ts"), _num(row, "out_w")
        if ts is None or watts is None or not (math.isfinite(ts) and math.isfinite(watts)):
            continue
        if previous is not None:
            prev_ts, prev_watts = previous
            est_wh = 0.0 if est_wh is None else est_wh
            dt = ts - prev_ts
            if 0 < dt <= 3600:
                est_wh += prev_watts * dt / 3600.0
        previous = ts, watts

    return {
        "rows": len(rows),
        "hours": hours,
        "outages": outages,
        "outage_minutes": round(outage_seconds / 60.0, 1),
        "soc_min": min(socs) if socs else None,
        "soc_last": socs[-1] if socs else None,
        "out_w_avg": round(sum(outs) / len(outs), 1) if outs else None,
        "out_w_max": max(outs) if outs else None,
        "est_wh": round(est_wh, 1) if est_wh is not None else None,
        "first_time": rows[0].get("time"),
        "last_time": rows[-1].get("time"),
    }


def digest_text(base_dir: Path, cfg: Any = None, hours: float = 24.0) -> str:
    stats = summarize(base_dir, cfg, hours)
    if not stats.get("rows"):
        return "最近 24 小时没有采样记录（监控可能没在运行）。"
    soc_min = stats["soc_min"]
    soc_last = stats["soc_last"]
    lines = [
        f"统计区间：{stats['first_time']} ~ {stats['last_time']}（{stats['rows']} 条采样）",
        f"市电中断：{stats['outages']} 次，合计 {stats['outage_minutes']} 分钟",
        f"最低电量：{'未知' if soc_min is None else f'{soc_min:.0f}%'}　"
        f"当前电量：{'未知' if soc_last is None else f'{soc_last:.0f}%'}",
        f"输出功率：平均 {stats['out_w_avg']} W，峰值 {stats['out_w_max']} W",
    ]
    if stats.get("est_wh"):
        lines.append(f"估算用电：约 {stats['est_wh']} Wh")
    return "\n".join(lines)


def cleanup(base_dir: Path, cfg: Any = None, days: int = 30) -> int:
    """清理过期的历史临时文件（quota_dump / ble_* 等），返回删除数量。"""
    logs = base_dir / "logs"
    if not logs.exists():
        return 0
    cutoff = time.time() - days * 86400
    removed = 0
    for pattern in ("quota_dump_*.json", "ble_result.json", "_ble_scan.json", "_gui_*.toml", "smtp_received.json"):
        for path in logs.glob(pattern):
            try:
                if path.stat().st_mtime < cutoff:
                    path.unlink()
                    removed += 1
            except Exception:
                continue
    return removed

