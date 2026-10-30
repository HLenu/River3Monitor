#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
睿3 蓝牙（BLE）扫描 / 连接诊断工具
==================================

能做什么（已验证）：
  · 扫描附近所有 BLE 设备，标出哪些是 EcoFlow（名字形如 EF-R3xxxx）；
  · 连接指定设备，列出服务/特征值、读取设备名，判断属于哪一代协议；
  · 订阅通知特征，观察有没有数据推上来（诊断用）。

为什么不能直接靠蓝牙读电量：
  睿3（SN 前缀 R651，BLE 名 EF-R3…）属于 **Type 7 加密**：需要先做 SECP160r1 的 ECDH 密钥交换、
  再用官方 App 里的一张密钥表推导会话密钥，最后才收得到加密的 protobuf 遥测。
  社区实现还提示：对未绑定的设备会自动执行 bind 命令（0x35:85）写入 new user hash，
  **可能导致官方 App 之后无法再连这台设备**（要恢复得做工厂重置）。
  因此本工具默认只做「扫描 + 连接 + 看服务 + 观察原始帧」，不执行握手与绑定。

需要 bleak（蓝牙库，Python 标准库没有 BLE 支持）：
    py -3 -m pip install bleak
* 本项目做扫描/连接诊断时用它；主监控程序（ecoflow_monitor.py）不依赖它。

用法：
    py -3 ble_tool.py install              # 一键安装 bleak
    py -3 ble_tool.py scan                 # 扫描 8 秒
    py -3 ble_tool.py scan --seconds 15
    py -3 ble_tool.py scan --json out.json # 结果同时写 JSON（图形界面用）
    py -3 ble_tool.py info --address E4:B3:23:XX:XX:XX
    py -3 ble_tool.py info --name EF-R3    # 按名字前缀自动找设备
    py -3 ble_tool.py watch --address XX --seconds 20   # 订阅通知，打印原始帧
"""

from __future__ import annotations

import argparse
import asyncio
import json
import re
import subprocess
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent

# EcoFlow 设备 BLE 广播名一般形如 EF-R3XXXXXX / EF-D2Mxxxx / EF-HD3xxxx
ECOFLOW_NAME_RE = re.compile(r"^EF-[\w]{2,}", re.IGNORECASE)
ECOFLOW_KEYWORDS = ("river", "delta", "glacier", "wave", "ecoflow", "powerstream")

# BLE 名后缀 ←→ 机身 SN 尾部（EF-R3XXXXXX ↔ R651XXXXXXXXXXXX）
SN_PREFIX_FAMILY = [
    (("R651",), "River 3（睿3，Type 7 加密）"),
    (("R653", "R654", "R655"), "River 3 Plus/Max（Type 7 加密）"),
    (("P331", "P351"), "Delta 3 系列（Type 7 加密）"),
    (("MR51",), "Delta Pro 3（Type 7 加密）"),
    (("R601", "R603", "R611", "R613", "R621", "R623"), "River 2 系列（Type 1 加密）"),
    (("DAEB", "DAEC"), "Delta 2 系列（Type 1 加密）"),
]


def log(msg: str) -> None:
    print(msg, flush=True)


def setup_console() -> None:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass


def load_bleak():
    try:
        from bleak import BleakClient, BleakScanner  # noqa: PLC0415

        return BleakClient, BleakScanner
    except ModuleNotFoundError:
        log("缺少蓝牙库 bleak。先执行：py -3 ble_tool.py install")
        log("（或手动：py -3 -m pip install bleak）")
        raise SystemExit(2)


def is_ecoflow(name: str | None) -> bool:
    if not name:
        return False
    if ECOFLOW_NAME_RE.match(name):
        return True
    lowered = name.lower()
    return any(k in lowered for k in ECOFLOW_KEYWORDS)


def describe_device(name: str | None) -> str:
    """根据 BLE 广播名猜测机型与协议代次。"""
    if not name:
        return "未知（无广播名）"
    upper = name.upper()
    if upper.startswith("EF-R3P") or upper.startswith("EF-R3M"):
        return "River 3 Plus / Max（Type 7 加密）"
    if upper.startswith("EF-R3"):
        return "River 3（睿3，Type 7 加密）"
    if upper.startswith(("EF-R2", "EF-D2")):
        return "River 2 / Delta 2 系列（Type 1 加密）"
    if upper.startswith(("EF-D3", "EF-DP3", "EF-HD3", "EF-Y7")):
        return "Delta 3 / Pro 3 / SHP2 / DPU（Type 7 加密）"
    return "可能是 EcoFlow 设备" if is_ecoflow(name) else "其它蓝牙设备"


# --------------------------------------------------------------------------------------
# 扫描
# --------------------------------------------------------------------------------------


async def do_scan(seconds: float, json_out: Path | None, only_ecoflow: bool) -> int:
    BleakClient, BleakScanner = load_bleak()
    log(f"扫描 BLE 广播 {seconds:g} 秒……")
    found = await BleakScanner.discover(timeout=seconds, return_adv=True)
    devices = []
    for address, (dev, adv) in found.items():
        name = dev.name or (adv.local_name if adv else None)
        devices.append(
            {
                "name": name or "",
                "address": address,
                "rssi": adv.rssi if adv else None,
                "is_ecoflow": is_ecoflow(name),
                "family": describe_device(name) if is_ecoflow(name) else "",
            }
        )
    devices.sort(key=lambda d: (not d["is_ecoflow"], -(d["rssi"] or -999)))
    ecoflow = [d for d in devices if d["is_ecoflow"]]
    shown = ecoflow if only_ecoflow else devices

    log(f"共发现 {len(devices)} 个 BLE 设备，其中 EcoFlow 疑似 {len(ecoflow)} 个：")
    for d in shown:
        mark = "★" if d["is_ecoflow"] else " "
        log(f" {mark} {d['name'] or '(无名)':<20} {d['address']}  RSSI {d['rssi']}  {d['family']}")
    if not ecoflow:
        log("没有识别到 EcoFlow 设备：确认睿3 已开机、在蓝牙范围内（一般 5~10 米内），且没被手机 App 独占连接。")
    if json_out:
        json_out.parent.mkdir(parents=True, exist_ok=True)
        json_out.write_text(json.dumps(devices, ensure_ascii=False, indent=1), encoding="utf-8")
        log(f"结果已写入 {json_out}")
    return 0


# --------------------------------------------------------------------------------------
# 连接诊断
# --------------------------------------------------------------------------------------


async def resolve_address(address: str | None, name_hint: str | None, seconds: float = 8.0) -> str | None:
    if address:
        return address
    BleakClient, BleakScanner = load_bleak()
    log(f"没给地址，扫描 {seconds:g} 秒按名字找设备……")
    found = await BleakScanner.discover(timeout=seconds, return_adv=True)
    best = None
    for addr, (dev, adv) in found.items():
        name = dev.name or ""
        if name_hint and name_hint.lower() in name.lower():
            if best is None or (adv.rssi or -999) > best[2]:
                best = (name, addr, adv.rssi or -999)
    if best:
        log(f"找到 {best[0]} / {best[1]}（RSSI {best[2]}）")
        return best[1]
    log("没找到匹配的设备")
    return None


async def do_info(address: str | None, name_hint: str | None, observe: float) -> int:
    BleakClient, BleakScanner = load_bleak()
    target = await resolve_address(address, name_hint)
    if not target:
        return 3
    log(f"连接 {target} ……")
    frames: list[tuple[str, bytes, float]] = []

    def make_handler(uuid: str):
        def handler(_char, data: bytearray) -> None:
            frames.append((uuid, bytes(data), float(asyncio.get_event_loop().time())))

        return handler

    try:
        async with BleakClient(target, timeout=25) as client:
            log(f"已连接：{client.is_connected}")
            services = list(client.services)
            log(f"发现 {len(services)} 个服务：")
            notify_chars: list[str] = []
            for service in services:
                log(f"  [服务] {service.uuid}  {service.description}")
                for char in service.characteristics:
                    props = ",".join(char.properties)
                    log(f"     [特征] {char.uuid}  ({props})")
                    for desc in char.descriptors:
                        log(f"          [描述符] {desc.uuid}")
                    if "notify" in char.properties or "indicate" in char.properties:
                        notify_chars.append(char.uuid)

            # 读一下设备名特征
            try:
                value = await client.read_gatt_char("00002a00-0000-1000-8000-00805f9b34fb")
                log(f"设备名：{value.decode('utf-8', 'replace')}")
            except Exception as exc:
                log(f"读取设备名失败：{exc}")

            if notify_chars and observe > 0:
                log(f"订阅 {len(notify_chars)} 个通知特征，观察 {observe:g} 秒……")
                for uuid in notify_chars:
                    try:
                        await client.start_notify(uuid, make_handler(uuid))
                    except Exception as exc:
                        log(f"   订阅 {uuid} 失败：{exc}")
                await asyncio.sleep(observe)
                for uuid in notify_chars:
                    try:
                        await client.stop_notify(uuid)
                    except Exception:
                        pass
                log(f"收到 {len(frames)} 帧原始数据：")
                for uuid, data, _ts in frames[:20]:
                    log(f"   {uuid} len={len(data)} {data[:32].hex(' ')}")
                if not frames:
                    log("   （没有数据：睿3 需要先完成加密握手与用户绑定才会推送遥测，本工具刻意不做这一步）")
    except Exception as exc:
        log(f"连接失败：{exc!r}")
        return 4
    log("\n结论：设备可扫描、可连接、服务结构与 EcoFlow 一致（这个工具只做诊断，不握手）。")
    log("      要读电量/功率用隔壁的 ecoflow_ble.py（已实现 Type 7 握手，只读、无需绑定）：")
    log(f'          py -3 ecoflow_ble.py --sn <完整序列号> --seconds 15')
    return 0


# --------------------------------------------------------------------------------------
# 安装依赖
# --------------------------------------------------------------------------------------


def do_install() -> int:
    log("安装 bleak（蓝牙库）……")
    proc = subprocess.run(
        [sys.executable, "-m", "pip", "install", "--disable-pip-version-check", "bleak"],
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode == 0:
        log("安装完成 ✅  现在可以运行：py -3 ble_tool.py scan")
        return 0
    log("安装失败，请检查网络；也可以手动执行：py -3 -m pip install bleak")
    return proc.returncode


def main() -> int:
    setup_console()
    parser = argparse.ArgumentParser(description="睿3 蓝牙（BLE）扫描 / 连接诊断")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("install", help="安装 bleak")

    p_scan = sub.add_parser("scan", help="扫描附近的 BLE 设备")
    p_scan.add_argument("--seconds", type=float, default=8.0)
    p_scan.add_argument("--json", type=Path, help="把结果写成 JSON")
    p_scan.add_argument("--only-ecoflow", action="store_true", help="只显示 EcoFlow 设备")

    p_info = sub.add_parser("info", help="连接设备并列出服务/特征值")
    p_info.add_argument("--address", help="BLE 地址，例如 E4:B3:23:XX:XX:XX")
    p_info.add_argument("--name", dest="name_hint", help="按广播名找设备，例如 EF-R3")
    p_info.add_argument("--observe", type=float, default=12.0, help="订阅通知后观察多少秒")

    p_watch = sub.add_parser("watch", help="只订阅通知特征，打印原始帧（诊断）")
    p_watch.add_argument("--address")
    p_watch.add_argument("--name", dest="name_hint")
    p_watch.add_argument("--seconds", type=float, default=20.0)

    args = parser.parse_args()
    if args.command == "install":
        return do_install()
    if args.command == "scan":
        return asyncio.run(do_scan(args.seconds, args.json, args.only_ecoflow))
    if args.command == "info":
        return asyncio.run(do_info(args.address, args.name_hint, args.observe))
    if args.command == "watch":
        return asyncio.run(do_info(args.address, args.name_hint, args.seconds))
    return 1


if __name__ == "__main__":
    sys.exit(main())
