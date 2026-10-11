#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# 历史记录：把每次采样写进 logs/history.csv，并提供统计 / 日报 / 曲线数据 / 过期清理。
# CSV 列：ts, time, device, source, grid, soc, out_w, in_w, remain_min, temp

from __future__ import annotations

import csv
import time
from datetime import datetime
from pathlib import Path

CSV_HEADER = ["ts", "time", "device", "source", "grid", "soc", "out_w", "in_w", "remain_min", "temp"]
MAX_AGE_DAYS = 30


def history_path(base_dir: Path, cfg=None) -> Path:
    rel = "logs/history.csv"
    if cfg is not None:
        rel = str(cfg.get("monitor.history_file", rel) or rel)
    path = Path(rel)
    return path if path.is_absolute() else base_dir / path


def append_sample(base_dir: Path, cfg, device: str, source: str, grid, soc, out_w, in_w,
                  remain_min, temp) -> None:
    """追加一条采样；任何异常都吞掉（历史记录不能影响告警）。"""
    path = history_path(base_dir, cfg)
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        new_file = not path.exists()
        with path.open("a", newline="", encoding="utf-8") as fh:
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


def load_rows(base_dir: Path, cfg=None, hours: float = 24) -> list[dict]:
    path = history_path(base_dir, cfg)
    if not path.exists():
        return []
    cutoff = time.time() - hours * 3600
    rows: list[dict] = []
    try:
        with path.open("r", newline="", encoding="utf-8") as fh:
            for raw in csv.DictReader(fh):
                try:
                    ts = float(raw.get("ts") or 0)
                except (TypeError, ValueError):
                    continue
                if ts >= cutoff:
                    rows.append(raw)
    except Exception:
        return []
    return rows


def _num(row: dict, key: str):
    try:
        return float(row.get(key) or "")
    except (TypeError, ValueError):
        return None


def series(base_dir: Path, cfg=None, hours: float = 24, max_points: int = 240) -> dict:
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


def summarize(base_dir: Path, cfg=None, hours: float = 24) -> dict:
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

    span = (_num(rows[-1], "ts") or 0.0) - (_num(rows[0], "ts") or 0.0)
    gap = span / max(1, len(rows) - 1) if len(rows) > 1 else 0.0
    est_wh = (sum(outs) / len(outs) * gap / 3600.0) if outs and gap else None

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


def digest_text(base_dir: Path, cfg=None, hours: float = 24) -> str:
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


def cleanup(base_dir: Path, cfg=None, days: int = MAX_AGE_DAYS) -> int:
    """清理过期的导出文件（quota_dump / ble_* 等），返回删除数量。"""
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


if __name__ == "__main__":
    base = Path(__file__).resolve().parent
    print(digest_text(base))
