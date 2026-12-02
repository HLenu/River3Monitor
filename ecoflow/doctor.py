from __future__ import annotations

import importlib.util
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable

from ecoflow.models import Notice
from ecoflow.notify.channels import Pusher
from ecoflow.rules import now_str
from ecoflow.sources.ble import find_address


def _task_state() -> str:
    from ecoflow.service import task_scheduler

    return task_scheduler.get_status()


def _task_running() -> bool:
    from ecoflow.service import task_scheduler

    return task_scheduler.is_running()


def run_doctor(cfg: Any, log: Callable[[str, str], None] | Any, args: Any) -> int:
    def log_line(msg: str, lvl: str = "INFO"):
        if callable(log):
            log(msg, lvl)
        else:
            log(msg)

    log_line("=" * 62)
    log_line("睿3 监控 V2 · 一键体检")
    log_line("=" * 62)
    counters = {"ok": 0, "warn": 0, "fail": 0}

    def report(level: str, title: str, detail: str = "", hint: str = "") -> None:
        icon = {"ok": "OK  ", "warn": "WARN", "fail": "FAIL"}[level]
        counters[level] += 1
        log_line(f"[{icon}] {title}" + (f"：{detail}" if detail else ""), "INFO" if level == "ok" else ("WARN" if level == "warn" else "ERROR"))
        if hint:
            log_line(f"          → {hint}", "INFO")

    # 1) Python 环境
    py_ver = ".".join(str(x) for x in sys.version_info[:3])
    if sys.version_info >= (3, 11):
        report("ok", "Python 版本", py_ver)
    else:
        report("warn", "Python 版本偏低", py_ver, "读取 TOML 配置需要 3.11+")

    # 2) 关键依赖
    source = str(cfg.get("ecoflow.source", "auto")).lower()
    ble_needed = source in ("ble", "auto") or bool(cfg.get("ble.enabled", False))
    for module in ("bleak", "cryptography", "PySide6", "qfluentwidgets"):
        installed = importlib.util.find_spec(module) is not None
        if module in ("bleak", "cryptography"):
            lvl = "ok" if installed else ("fail" if ble_needed else "warn")
        else:
            lvl = "ok" if installed else "warn"
        report(lvl, f"依赖 {module}", "已安装" if installed else "未安装")

    # 3) 配置文件
    cfg_path = Path(getattr(args, "config", cfg.base_dir / "config.toml"))
    report("ok" if cfg_path.exists() else "fail", "配置文件", str(cfg_path))

    # 4) 取数通道与设备序列号
    report("ok", "取数通道", source)
    if source in ("ble", "app") and not cfg.device_sn:
        report("fail", "缺少设备序列号", "", "在 config.toml 或界面中填入设备 SN")
    else:
        report("ok", "设备序列号", cfg.device_sn or "（当前通道不需要）")

    # 5) 蓝牙可达性检查
    if importlib.util.find_spec("bleak") is not None:
        try:
            import asyncio
            name_hint = str(cfg.get("ble.name", "") or "EF-R3")
            addr = asyncio.run(find_address(name_hint, 6.0))
            if addr:
                report("ok", "蓝牙：扫描到设备", addr)
            else:
                report("warn", "蓝牙：未扫描到设备", "确认设备已开机并在蓝牙有效范围内")
        except Exception as exc:
            report("warn", "蓝牙扫描异常", str(exc))
    else:
        report("warn", "跳过蓝牙检查", "未安装 bleak")

    # 6) 推送渠道测试
    channels = cfg.channels
    report("ok" if channels else "warn", "启用推送渠道", ", ".join(channels) if channels else "未启用")
    if not getattr(args, "no_notify", False) and channels:
        pusher = Pusher(cfg, log_line)
        notice = Notice("startup", "🔔 睿3 监控 V2 体检测试", f"体检测试消息，收到表示推送链路正常。\n时间：{now_str()}")
        res = pusher.send(notice)
        failed = [ch for ch, stat in res.items() if stat != "ok"]
        if not failed:
            report("ok", "推送通道自测", "全部已受理")
        else:
            report("warn", "部分推送通道失败", f"失败: {failed}")

    # 7) Windows 计划任务必须在 BLE 扫描之后查询，避免 STA 影响 WinRT 回调。
    if sys.platform == "win32":
        task_st = _task_state()
        if task_st == "Running":
            report("ok", "后台计划任务", "正在运行 (Running)")
        elif task_st == "Ready":
            report("warn", "后台计划任务", "就绪但未运行 (Ready)", "可在界面「电源保护」点击重启任务")
        else:
            report("warn", "后台计划任务", f"未安装或状态未知 ({task_st})")

    # 8) 自动修复
    if getattr(args, "fix", False):
        log_line("执行体检自动修复...")
        try:
            for p in (cfg.base_dir / "logs").glob("quota_dump_*.json"):
                if (time.time() - p.stat().st_mtime) > 7 * 86400:
                    p.unlink(missing_ok=True)
            log_line("已清理过期 dump 文件")
        except Exception as exc:
            log_line(f"清理文件失败：{exc}", "WARN")

    log_line("=" * 62)
    log_line(f"体检结果：{counters['ok']} 项正常，{counters['warn']} 项警告，{counters['fail']} 项失败")
    return 1 if counters["fail"] > 0 else 0
