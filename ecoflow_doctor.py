#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# 睿3 监控 · 一键体检：环境 / 依赖 / 配置 / 设备可达性 / 推送 / 开机自启 / 告警档位。
# 用法：py -3 ecoflow_monitor.py doctor [--no-notify]

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(BASE_DIR))

import ecoflow_monitor as em


def _task_state() -> str:
    """返回计划任务状态：Running / Ready / ... / MISSING。"""
    try:
        ps = ("$t=Get-ScheduledTask -TaskName 'EcoFlow-River3-Monitor' -ErrorAction SilentlyContinue;"
              "if($t){$t.State}else{'MISSING'}")
        out = subprocess.run(["powershell", "-NoProfile", "-Command", ps],
                             capture_output=True, text=True, timeout=30)
        return (out.stdout or "").strip() or "MISSING"
    except Exception:
        return "UNKNOWN"


def _task_running() -> bool:
    return _task_state().lower() == "running"


def run_doctor(cfg, log, args) -> int:
    log("=" * 62)
    log("睿3 监控 · 一键体检")
    log("=" * 62)
    counters = {"ok": 0, "warn": 0, "fail": 0}

    def report(level: str, title: str, detail: str = "", hint: str = "") -> None:
        icon = {"ok": "OK  ", "warn": "WARN", "fail": "FAIL"}[level]
        counters[level] += 1
        log(f"[{icon}] {title}" + (f"：{detail}" if detail else ""))
        if hint:
            log(f"          → {hint}")

    # 1) 运行环境
    py_ver = ".".join(str(x) for x in sys.version_info[:3])
    if sys.version_info >= (3, 11):
        report("ok", "Python 版本", py_ver)
    else:
        report("warn", "Python 版本偏低", py_ver, "读取 TOML 配置需要 3.11+")

    # 2) 依赖
    source = em.resolve_source(cfg)
    ble_needed = source in ("ble", "auto") or bool(cfg.get("ble.enabled", False))
    for module in ("bleak", "cryptography"):
        installed = importlib.util.find_spec(module) is not None
        level = "ok" if installed else ("fail" if ble_needed else "warn")
        report(level, f"依赖 {module}", "已安装" if installed else "未安装",
               f"蓝牙直读需要：py -3 -m pip install {module}")

    # 3) 配置文件
    cfg_path = Path(getattr(args, "config", BASE_DIR / "config.toml"))
    report("ok" if cfg_path.exists() else "fail", "配置文件", str(cfg_path),
           "复制 config.example.toml 为 config.toml")

    # 4) 通道与序列号
    report("ok", "取数通道", source)
    if source in ("ble", "app") and not cfg.device_sn:
        report("fail", "缺少设备序列号", "", "App → 睿3 → 齿轮 → 设备信息 → SN")
    else:
        report("ok", "设备序列号", cfg.device_sn or "（当前通道不需要）")

    # 5) 蓝牙可达性（只扫描，不连接，避免和正在运行的监控抢连接）
    if importlib.util.find_spec("bleak") is None:
        report("warn", "跳过蓝牙检查", "未安装 bleak", "py -3 -m pip install bleak")
    else:
        try:
            import asyncio

            import ecoflow_ble

            name_hint = str(cfg.get("ble.name", "") or "EF-R3")
            address = asyncio.new_event_loop().run_until_complete(
                ecoflow_ble.find_address(name_hint, 6.0)
            )
            if address:
                report("ok", "蓝牙：扫到设备", address)
                configured = str(cfg.get("ble.address", "") or "")
                if configured and configured != address:
                    report("warn", "蓝牙地址与配置不一致", f"配置 {configured} / 实际 {address}",
                           "在「蓝牙工具」页点「记住选中设备」更新")
            else:
                busy = _task_running()
                report("warn", "蓝牙：没扫到设备", "（监控正在后台运行时会占用蓝牙连接，属正常）" if busy else "",
                       "若监控没在跑：确认睿3 开机、在 5~10 米内、没被手机 App 占用连接")
        except Exception as exc:
            report("warn", "蓝牙扫描失败", str(exc), "检查 Windows 蓝牙适配器是否正常")

    # 6) 云端通道
    if cfg.app_email and cfg.app_password:
        try:
            client = em.EcoFlowAppClient(cfg.app_host, cfg.app_email, cfg.app_password,
                                         int(cfg.get("monitor.http_timeout", 20)), cfg.app_area_code)
            client.login()
            report("ok", "云端登录", f"userId={client.user_id}")
        except Exception as exc:
            report("warn", "云端登录失败", str(exc), "断网时属正常；否则核对区域与账号密码")
    else:
        report("warn", "云端通道未配置", "", "蓝牙不可用时就少了兜底数据源")

    # 7) 推送渠道（console / windows_toast 都到不了手机，必须至少有一个「真推送」）
    PHONE_CHANNELS = {"wecom", "dingtalk", "feishu", "serverchan", "pushplus", "bark",
                      "ntfy", "telegram", "smtp", "webhook"}
    channels = cfg.channels
    phone_channels = [c for c in channels if c in PHONE_CHANNELS]
    if not phone_channels:
        report("fail", "推送渠道", f"只有 {channels}（到不了手机）",
               "在「通知」页配置企微 / 邮件(SMTP) / Bark / ntfy 等，否则停电时收不到提醒")
    else:
        report("ok", "推送渠道", ", ".join(channels))
        if not getattr(args, "no_notify", False):
            results = em.Pusher(cfg, log).send(
                em.Notice("startup", "体检测试推送", f"收到这条说明推送链路是通的。\n时间：{em.now_str()}")
            )
            failed = [k for k, v in results.items() if v != "ok"]
            report("warn" if failed else "ok", "推送实测",
                   f"{len(results) - len(failed)}/{len(results)} 个渠道成功",
                   ("失败：" + "、".join(failed)) if failed else "")

    # 8) 开机自启（用 PowerShell 取状态，避免中英文 schtasks 输出差异）
    try:
        state = _task_state()
        if state and state.upper() != "MISSING":
            report("ok", "开机自启", f"已安装，状态 {state}")
            if state.lower() != "running":
                report("warn", "监控进程不在运行", f"状态 {state}",
                       "跑 install_task.ps1 -Restart，或在「电源保护」页重新安装自启")
        else:
            report("warn", "开机自启未安装", "", "在「电源保护」页点「安装开机自启」，或跑 install_task.ps1")
    except Exception as exc:
        report("warn", "无法查询计划任务", str(exc))

    # 9) 告警档位
    thresholds = [float(x) for x in cfg.get("monitor.low_battery_thresholds", [])]
    if not thresholds:
        report("warn", "告警档位为空", "", "至少留一个，例如 [50, 30, 20, 15]")
    elif min(thresholds) < 10:
        report("warn", "最低告警档偏低", f"{min(thresholds):g}%",
               "设备通常在放电下限处直接断电，建议最低档不低于下限+5%（程序会自动补一档）")
    else:
        report("ok", "告警档位", str(thresholds))

    # 10) 可选自动修复
    if getattr(args, "fix", False):
        log("-" * 62)
        log("自动修复：")
        _apply_fixes(cfg, cfg_path, log, report)

    log("-" * 62)
    log(f"体检完成：{counters['ok']} 项正常 · {counters['warn']} 项提醒 · {counters['fail']} 项待处理")
    if counters["fail"]:
        log("先把 FAIL 项处理掉，再跑一次 doctor 复查。")
    return 0 if counters["fail"] == 0 else 1


def _apply_fixes(cfg, cfg_path: Path, log, report) -> None:
    """能自动修的：补齐配置项、清理过期文件、重启未运行的计划任务。"""
    import ecoflow_history
    import ecoflow_monitor as em

    # 1) 清理过期导出文件
    removed = ecoflow_history.cleanup(cfg.base_dir, cfg, days=7)
    report("ok" if removed else "warn", "清理过期文件", f"删除 {removed} 个" if removed else "没有需要清理的",
           "logs 下的 dump/临时文件按 7 天保留")

    # 2) 补齐缺失的配置项（保留原文件备份）
    try:
        import tomllib

        data = tomllib.loads(cfg_path.read_text(encoding="utf-8"))
        changed = []
        merged = em._deep_merge(em.DEFAULT_CONFIG, data)

        def ensure(path: str, value) -> None:
            node = merged
            parts = path.split(".")
            for part in parts[:-1]:
                node = node.setdefault(part, {})
            if parts[-1] not in node or node[parts[-1]] in ("", None):
                node[parts[-1]] = value
                changed.append(path)

        ensure("monitor.history_file", "logs/history.csv")
        ensure("monitor.digest_hour", 9)
        ensure("monitor.auto_safe_threshold", True)
        ensure("safety.auto_shutdown", False)
        ensure("web.enabled", False)
        if changed:
            backup = cfg_path.with_suffix(".toml.bak")
            backup.write_text(cfg_path.read_text(encoding="utf-8"), encoding="utf-8")
            cfg_path.write_text(em._dump_toml(merged), encoding="utf-8")
            report("ok", "补齐配置项", ", ".join(changed), f"已备份为 {backup.name}")
        else:
            report("ok", "配置项完整", "无需补齐")
    except Exception as exc:
        report("warn", "补齐配置项失败", str(exc))

    # 3) 计划任务没在跑 → 重启
    if _task_state().upper() != "RUNNING":
        try:
            script = cfg.base_dir / "install_task.ps1"
            if script.exists():
                out = subprocess.run(
                    ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                     "-File", str(script), "-Restart"],
                    capture_output=True, text=True, timeout=90,
                )
                text = ((out.stdout or "") + (out.stderr or "")).strip().splitlines()
                report("ok", "重启计划任务", (text[-1] if text else "已执行")[:80])
            else:
                report("warn", "找不到 install_task.ps1", str(script))
        except Exception as exc:
            report("warn", "重启计划任务失败", str(exc))
    else:
        report("ok", "计划任务在运行", "无需处理")
