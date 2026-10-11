"""状态解析：把监控输出/历史数据整理成界面需要的结构化信息。"""

from __future__ import annotations

import json
import math
import os
import re
import time
from dataclasses import dataclass, field
from datetime import datetime

from app import resources

# 与 ecoflow_history.CSV_HEADER 一致：history.csv 的固定列顺序
CSV_COLUMNS = ["ts", "time", "device", "source", "grid", "soc", "out_w", "in_w", "remain_min", "temp"]


@dataclass
class LiveStatus:
    soc: float | None = None
    out_w: float | None = None
    in_w: float | None = None
    remain: str = ""
    grid: str = ""          # 市电正常 / 停电中 / 未知
    temp: float | None = None
    source: str = ""
    device: str = ""
    updated: str = ""
    events: list[str] = field(default_factory=list)

    @property
    def grid_ok(self) -> bool | None:
        if self.grid.startswith("市电"):
            return True
        if "停电" in self.grid:
            return False
        return None


def _num(text: str) -> float | None:
    match = re.search(r"-?\d+(?:\.\d+)?", text)
    return float(match.group()) if match else None


def _parse_status_json(status: LiveStatus, line: str) -> bool:
    """验证完整消息后一次更新，损坏或不支持的协议不覆盖当前显示。"""
    try:
        data = json.loads(line)
        keys = {"type", "version", "ts", "source", "grid", "fresh", "soc", "out_w", "in_w"}
        if (not isinstance(data, dict) or set(data) != keys
                or data["type"] != "river3_status"
                or type(data["version"]) is not int or data["version"] != 1
                or data["source"] not in ("ble", "cloud", "local")
                or data["grid"] not in ("online", "offline", "unknown")
                or type(data["fresh"]) is not bool):
            return False
        ts = data["ts"]
        if type(ts) not in (int, float) or not math.isfinite(ts) or ts < 0:
            return False
        updated = datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M:%S")
        for key in ("soc", "out_w", "in_w"):
            value = data[key]
            if value is not None and (type(value) not in (int, float)
                    or not math.isfinite(value) or value < 0
                    or (key == "soc" and value > 100)):
                return False
    except (TypeError, ValueError, OverflowError, OSError):
        return False
    status.soc, status.out_w, status.in_w = data["soc"], data["out_w"], data["in_w"]
    status.grid = {"online": "市电正常", "offline": "停电中", "unknown": "未知"}[data["grid"]]
    status.source = {"ble": "蓝牙直读", "cloud": "云端", "local": "本机 UPS"}[data["source"]]
    status.updated = updated
    status._json_status_active = True  # 解析会话标记，不改变 LiveStatus 数据字段
    return True


def parse_line(status: LiveStatus, line: str) -> bool:
    """优先解析状态协议；旧日志仍提供事件和协议未覆盖的诊断信息。"""
    if line.strip().startswith("{"):
        return _parse_status_json(status, line)
    if "开始监控：" in line:
        status._json_status_active = False  # 新监控可能来自旧版本，恢复兼容解析
    authoritative = None
    if getattr(status, "_json_status_active", False):
        authoritative = (status.soc, status.out_w, status.in_w, status.grid, status.source, status.updated)
    changed = _parse_legacy_line(status, line)
    if authoritative is not None:
        status.soc, status.out_w, status.in_w, status.grid, status.source, status.updated = authoritative
    return changed


def _parse_legacy_line(status: LiveStatus, line: str) -> bool:
    """从一行日志里更新状态；返回是否有变化。"""
    changed = False
    if "遥测：" in line:
        parts = [p.strip() for p in line.split("遥测：", 1)[1].split("·")]
        for part in parts:
            if part.startswith("电量"):
                status.soc = _num(part)
            elif part.startswith("输出"):
                status.out_w = _num(part)
            elif part.startswith("输入"):
                status.in_w = _num(part.split("（")[0])
            elif part.startswith("剩余"):
                status.remain = part.replace("剩余", "").strip()
            elif part.startswith("电芯"):
                status.temp = _num(part)
            elif "放电" in part:
                status.grid = "停电中"
            elif "充电" in part or "空闲" in part:
                status.grid = "市电正常"
        status.updated = line[1 : line.find("]")] if line.startswith("[") else ""
        changed = True
    elif "采样：" in line:
        tail = line.split("采样：", 1)[1]
        if "市电=中断" in tail:
            status.grid = "停电中"
        elif "市电=正常" in tail:
            status.grid = "市电正常"
        for token in tail.split():
            if token.startswith("电量="):
                status.soc = _num(token)
            elif token.startswith("AC功率="):
                # 这里的 AC功率 是「交流输入功率」（充电输入），别当成输出功率填错格子
                status.in_w = _num(token)
        changed = True
    elif "检测到停电" in line or "停电：睿3" in line:
        status.grid = "停电中"
        status.events.insert(0, f"⚠️ 检测到停电　{line[:19]}")
        changed = True
    elif "市电已恢复" in line:
        status.grid = "市电正常"
        status.events.insert(0, f"✅ 市电已恢复　{line[:19]}")
        changed = True
    elif "低电量" in line or "电量不足" in line:
        status.events.insert(0, f"🔋 {line.split('INFO', 1)[-1].strip()[:60]}")
        changed = True
    elif "安全关机" in line and "低电量安全关机" in line:
        status.events.insert(0, f"⏻ {line.split('WARN', 1)[-1].strip()[:60]}")
        changed = True
    elif "蓝牙通道就绪" in line or "开始监控" in line:
        status.source = "蓝牙直读" if "蓝牙" in line else "云端/其它"
        parts = line.split("开始监控：", 1)
        if len(parts) > 1:
            status.device = parts[1].split("，")[0]
        changed = True
    del status.events[10:]
    return changed


def history_series(hours: float = 24, max_points: int = 240) -> list[dict]:
    try:
        import ecoflow_history

        return ecoflow_history.series(resources.app_dir(), None, hours=hours, max_points=max_points).get("points") or []
    except Exception:
        return []


def history_snapshot(max_age: float = 90.0) -> dict | None:
    """从 logs/history.csv 的最后一行取一份实时快照。

    用途：计划任务里的「后台监控」在跑、但界面自己没点「开始监控」时，
    状态页/迷你条也能显示实时数据（否则四个格子全是 "--"）。
    数据超过 max_age 秒就当作不新鲜，返回 None。
    """
    path = resources.logs_dir() / "history.csv"
    # 只读文件尾部：history.csv 会长期增长（每天 ~8600 行），不要整份读进来
    try:
        with path.open("rb") as fh:
            fh.seek(0, os.SEEK_END)
            size = fh.tell()
            fh.seek(max(0, size - 8192))
            chunk = fh.read().decode("utf-8", "replace")
    except Exception:
        return None
    lines = [line for line in chunk.splitlines() if line.strip()]
    if len(lines) < 1:
        return None
    columns = list(CSV_COLUMNS)
    if lines[0].split(",")[0].strip() == "ts":      # 尾巴里带表头（小文件）
        columns = [part.strip() for part in lines[0].split(",")]
        lines = lines[1:]
    for raw in reversed(lines):
        parts = raw.split(",")
        # device 名字里理论上可能有逗号：从右边开始对齐固定列
        if len(parts) < len(columns):
            continue
        if len(parts) > len(columns):
            parts = parts[: len(columns) - 1] + [",".join(parts[len(columns) - 1:])]
        row = dict(zip(columns, parts))
        try:
            ts = float(row.get("ts") or 0)
        except Exception:
            continue
        if ts <= 0:
            continue
        if time.time() - ts > max_age:
            return None

        def num(key: str) -> float | None:
            try:
                return float(row.get(key) or "")
            except Exception:
                return None

        return {
            "ts": ts,
            "time": row.get("time", ""),
            "device": row.get("device", ""),
            "source": row.get("source", ""),
            "grid": "市电正常" if str(row.get("grid", "")).strip() == "1" else "停电中",
            "soc": num("soc"),
            "out_w": num("out_w"),
            "in_w": num("in_w"),
            "remain_min": num("remain_min"),
            "temp": num("temp"),
        }
    return None


def apply_snapshot(status: LiveStatus, snap: dict) -> bool:
    """把 history.csv 快照填进 LiveStatus；返回是否真的更新了。"""
    if snap.get("ts", 0) <= getattr(status, "_snapshot_ts", 0):
        return False
    status._snapshot_ts = snap["ts"]  # type: ignore[attr-defined]
    status.soc = snap.get("soc")
    status.out_w = snap.get("out_w")
    status.in_w = snap.get("in_w")
    status.grid = snap.get("grid") or ""
    status.updated = str(snap.get("time") or "")
    if snap.get("device"):
        status.device = str(snap["device"])
    source = str(snap.get("source") or "")
    status.source = {"app": "云端（后台监控）", "ble": "蓝牙直读（后台监控）",
                     "local": "本机 UPS（后台监控）"}.get(source, source or "后台监控")
    remain_min = snap.get("remain_min")
    if remain_min is not None:
        try:
            import ecoflow_monitor

            status.remain = ecoflow_monitor.fmt_minutes(remain_min)
        except Exception:
            status.remain = f"{remain_min:.0f} 分钟"
    if snap.get("temp") is not None:
        status.temp = snap["temp"]
    return True


def history_summary(hours: float = 24) -> dict:
    try:
        import ecoflow_history

        return ecoflow_history.summarize(resources.app_dir(), None, hours=hours)
    except Exception:
        return {"rows": 0}
