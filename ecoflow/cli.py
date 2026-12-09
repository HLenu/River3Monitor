from __future__ import annotations

import argparse
import asyncio
import base64
import json
import logging
import sys
import time
from datetime import datetime
from pathlib import Path
from typing import Any

from ecoflow.doctor import run_doctor
from ecoflow.models import GridState, Metrics, Notice
from ecoflow.notify.channels import Pusher
from ecoflow.rules import (
    estimate_runtime_minutes,
    extract_metrics,
    format_minutes,
    now_str,
)
from ecoflow.service.monitor import MonitorService
from ecoflow.service.safety import cancel_shutdown
from ecoflow.sources.app_mqtt import AppMqttSource, EcoFlowAppClient
from ecoflow.sources.ble import BleSource, find_address, resolve_user_id
from ecoflow.sources.heartbeat import HeartbeatListener, heartbeat_send
from ecoflow.sources.local_ups import local_battery_devices, local_power_status, local_source_read
from ecoflow.sources.openapi import EcoFlowClient
from ecoflow.sources.proto import ProtoDecoder, RIVER3_SAMPLE_B64, RIVER3_SAMPLE_EXPECTED, decode_river3_payload, load_fieldmap
from ecoflow.state_machine import MonitorMachine
from ecoflow.storage import history, secrets
from ecoflow.storage.config import Config, DEFAULT_CONFIG, atomic_write_text, deep_merge, dump_toml


def setup_console() -> None:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[attr-defined]
        except Exception:
            pass


class Logger:
    def __init__(self, cfg: Config, sink: Any = None):
        self.cfg = cfg
        self.sink = sink
        self.file: Path | None = None
        rel = cfg.get("monitor.log_file", "logs/monitor.log")
        if rel:
            self.file = cfg.path(str(rel))
            try:
                self.file.parent.mkdir(parents=True, exist_ok=True)
                if self.file.exists() and self.file.stat().st_size > 5 * 1024 * 1024:
                    self.file.replace(self.file.with_suffix(self.file.suffix + ".1"))
            except OSError:
                pass

    def __call__(self, msg: str, level: str = "INFO") -> None:
        line = f"[{now_str()}] {level:<5} {msg}"
        try:
            print(line, flush=True)
        except Exception:
            pass
        if self.sink is not None:
            try:
                self.sink(line)
            except Exception:
                pass
        if self.file:
            try:
                with self.file.open("a", encoding="utf-8") as fh:
                    fh.write(line + "\n")
            except Exception:
                pass


def cmd_selftest(cfg: Config, log: Logger, args: Any) -> int:
    """离线自检，验证字段解析、判断逻辑与协议解码。"""
    failures: list[str] = []

    def check(name: str, cond: bool, extra: str = "") -> None:
        log(f"  {'PASS' if cond else 'FAIL'} - {name}" + (f" {extra}" if extra and not cond else ""))
        if not cond:
            failures.append(name)

    log("1) 字段识别")
    raw_new = {
        "bms_batt_soc": 88,
        "bms_chg_dsg_state": 2,
        "plug_in_info_ac_in_vol": 224,
        "pow_get_ac_in": 305,
        "pow_in_sum_w": 305,
        "bms_dsg_rem_time": 87,
    }
    m = extract_metrics(raw_new)
    check("新一代字段 soc", m.soc == 88)
    check("新一代字段 ac_in_vol", m.ac_in_vol == 224)
    check("新一代字段 ac_in_w", m.ac_in_w == 305)
    check("新一代字段 chg_state", m.chg_state == 2)
    check("新一代字段 remain", m.remain_min == 87)

    log("2) 市电判断")
    check("有电压且有电 → 市电正常", m.grid_on("auto", 100, 1) is True)
    check("电压 0V → 停电", Metrics(ac_in_vol=0, chg_state=1).grid_on("auto", 100, 1) is False)
    check("满电停充（0W/空闲）不误报停电", Metrics(ac_in_w=0, chg_state=0, soc=100).grid_on("auto", 100, 1) is True)
    check("无电压字段时按功率+放电判断", Metrics(ac_in_w=0, chg_state=1).grid_on("auto", 100, 1) is False)
    check(
        "高于充电上限放电时 auto 状态为 UNKNOWN",
        Metrics(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("auto", 100, 5) is GridState.UNKNOWN,
    )
    check(
        "显式功率规则保留高于充电上限时的市电正常判定",
        Metrics(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("ac_power", 100, 5) is True,
    )
    check(
        "本机 ac_line 在线最优先",
        Metrics(ac_line=True, ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80).grid_on("auto", 100, 5) is True,
    )

    log("3) 睿3 私有协议解码")
    decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
    check("字段表加载", decoder.ready)
    if decoder.ready:
        payload = base64.b64decode(RIVER3_SAMPLE_B64)
        out = decode_river3_payload(decoder, payload)
        check("解出字段数 >= 14", len(out) >= 14, f"实际 {len(out)}")
        for key, want in RIVER3_SAMPLE_EXPECTED.items():
            if want is None:
                continue
            got = out.get(key)
            check(f"字段 {key} = {want}", got is not None and abs(float(got) - float(want)) < 1e-3, f"实际 {got}")
        m_sample = extract_metrics(out)
        check("样本识别 soc/AC功率/状态", m_sample.soc == 88.0 and m_sample.ac_in_w == 305.5 and m_sample.chg_state == 2)
        check("样本判定为市电正常", m_sample.grid_on("auto", 100, 1) is True)

    log("4) 状态机停电与恢复转换")
    mach = MonitorMachine(confirm_samples=2, device_name="睿3", log_fn=log)
    t = 1_800_000_000.0
    on = Metrics(soc=92, ac_in_vol=224, chg_state=2)
    off = Metrics(soc=92, ac_in_vol=0, chg_state=1)
    check("首次采样不推送", mach.feed(on, t) == [])
    check("防抖：单次异常不推送", mach.feed(off, t + 5) == [])
    notices = mach.feed(off, t + 10)
    check("防抖：连续2次确认停电", len(notices) == 1 and notices[0].kind == "outage")
    check("停电持续期间不重复报停电", all(n.kind != "outage" or "持续" in n.title for n in mach.feed(off, t + 15)))
    rec_notices = mach.feed(on, t + 20)
    rec_notices += mach.feed(on, t + 25)
    check("市电恢复后推送恢复通知", any(n.kind == "recovery" for n in rec_notices))

    if failures:
        log(f"自检失败：{failures}", "ERROR")
        return 1
    log("自检全部通过 ✅")
    return 0


def cmd_probe(cfg: Config, log: Logger, args: Any) -> int:
    if getattr(args, "ble", False):
        log("正在扫描周边蓝牙 BLE 设备（8秒）...")
        try:
            from bleak import BleakScanner

            async def _scan():
                found = await BleakScanner.discover(timeout=8.0, return_adv=True)
                items = []
                for addr, (dev, adv) in found.items():
                    name = dev.name or "未知设备"
                    items.append({"name": name, "address": addr, "rssi": adv.rssi if adv else None})
                return items

            devices = asyncio.run(_scan())
            log(f"扫描完成，发现 {len(devices)} 个蓝牙广播设备：")
            scan_cache = cfg.path("state/ble_scan.json")
            scan_cache.parent.mkdir(parents=True, exist_ok=True)
            scan_cache.write_text(json.dumps(devices, ensure_ascii=False, indent=2), encoding="utf-8")
            for d in devices:
                rssi_str = f"{d['rssi']} dBm" if d.get('rssi') is not None else "--"
                log(f"  · {d['name']:<24} {d['address']:<20} RSSI: {rssi_str}")
        except Exception as exc:
            log(f"蓝牙扫描失败: {exc}", "ERROR")
            return 1
        return 0

    source = cfg.source
    log(f"当前配置取数通道：{source}")

    status = local_power_status()
    log(f"本机电源状态：{status}")
    batteries = local_battery_devices()
    if batteries:
        log("Windows 检测到电池/UPS 设备：")
        for line in batteries:
            log("  · " + line)
    else:
        log("Windows 未检测到电池/UPS 设备")

    raw: dict[str, Any] = {}
    if source == "local":
        raw = local_source_read() or {}
    elif source == "heartbeat":
        port = int(cfg.get("heartbeat.port", 9999))
        timeout_sec = float(cfg.get("heartbeat.timeout_seconds", 3.0))
        allowed_senders = cfg.get("heartbeat.allowed_senders", []) or []
        hb_token = str(cfg.get("heartbeat.token", "") or "")
        listener = HeartbeatListener(
            port,
            timeout_sec,
            log,
            allowed_senders=allowed_senders,
            token=hb_token,
        )
        listener.start()
        log(f"正在监听 UDP {port} 端口 10 秒...")
        time.sleep(10)
        raw = listener.read() or {}
        listener.stop()
    elif source == "ble":
        sn = cfg.device_sn
        addr = str(cfg.get("ble.address", "") or "")
        user_id = str(cfg.get("ble.user_id", "") or "auto")
        if not sn:
            log("蓝牙直读需要 device_sn", "ERROR")
            return 2
        user_id = resolve_user_id(user_id, cfg_data=cfg.data, cache_path=cfg.path("state/ble_user_id.txt"), log_fn=log)
        ble_src = BleSource(addr, sn, user_id, decoder=ProtoDecoder(load_fieldmap(cfg.base_dir)), log_fn=log)
        ble_src.start()
        log("等待蓝牙直读连接与采样（最多 30 秒）...")
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and not ble_src.telemetry:
            time.sleep(1)
        raw = ble_src.read() or {}
        ble_src.stop()
    elif source == "app":
        sn = cfg.device_sn
        if not cfg.app_email or not cfg.app_password or not sn:
            log("App 通道缺少账号、密码或设备 SN", "ERROR")
            return 2
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        app_src = AppMqttSource(cfg.app_host, cfg.app_email, cfg.app_password, sn, cfg.app_area_code, decoder=decoder, log_fn=log)
        app_src.start()
        log("MQTT 订阅已启动，等待实时数据（最多 30 秒）...")
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and app_src._decoded_count == 0:
            time.sleep(1)
        raw = app_src.read() or {}
        app_src.stop()
    elif source == "public":
        client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key)
        raw = client.quota_all(cfg.device_sn)

    if raw:
        m = extract_metrics(raw)
        log(f"关键指标提取：电量={m.soc}% 交流输入功率={m.ac_in_w}W 状态={m.chg_state} 判定={m.grid_on()}")
        dump_p = cfg.path(f"logs/quota_dump_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json")
        dump_p.parent.mkdir(parents=True, exist_ok=True)
        dump_p.write_text(json.dumps(raw, ensure_ascii=False, indent=2), encoding="utf-8")
        log(f"原始数据已转储到：{dump_p}")
    else:
        log("未获取到实时数据", "WARN")

    if not getattr(args, "no_notify", False):
        pusher = Pusher(cfg, log)
        pusher.send(Notice("startup", "🔔 睿3 监控 V2 联通测试", f"时间：{now_str()}\n通道：{source}"))
    return 0


def cmd_dump(cfg: Config, log: Logger, args: Any) -> int:
    source = cfg.source
    raw: dict[str, Any] = {}
    if source == "local":
        raw = local_source_read() or {}
    elif source == "app":
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        app_src = AppMqttSource(cfg.app_host, cfg.app_email, cfg.app_password, cfg.device_sn, cfg.app_area_code, decoder=decoder, log_fn=log)
        app_src.start()
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and app_src._decoded_count == 0:
            time.sleep(1)
        raw = app_src.read() or {}
        app_src.stop()
    else:
        log(f"当前通道 {source} 暂不支持 dump 或请先配置 app 通道", "WARN")

    out_path = Path(args.out) if getattr(args, "out", None) else cfg.path(f"logs/quota_dump_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(raw, ensure_ascii=False, indent=2), encoding="utf-8")
    log(f"已导出 {len(raw)} 个字段到 {out_path}")
    return 0


def cmd_test_notify(cfg: Config, log: Logger, args: Any) -> int:
    pusher = Pusher(cfg, log)
    notice = Notice("startup", "🔔 EcoFlow 监控 V2 推送渠道测试", f"如果你收到本通知，说明渠道配置正确。\n时间：{now_str()}")
    target_channel = getattr(args, "channel", "")
    if target_channel:
        ok, info = pusher._send_one(target_channel, notice)
        res = pusher._report_result(target_channel, notice, ok, info)
        log(f"渠道 {target_channel} 推送结果: {res}")
        return 0 if ok else 1
    results = pusher.send(notice)
    failed = [k for k, v in results.items() if v != "ok"]
    log(f"推送完成：成功 {len(results) - len(failed)} 个，失败 {len(failed)} 个")
    return 1 if failed and len(failed) == len(results) else 0


def cmd_run(cfg: Config, log: Logger, args: Any) -> int:
    service = MonitorService(cfg, log_fn=log, verbose=getattr(args, "verbose", False))
    return service.run_forever()


def cmd_history(cfg: Config, log: Logger, args: Any) -> int:
    hours = float(getattr(args, "hours", 24.0) or 24.0)
    stats = history.summarize(cfg.base_dir, cfg, hours)
    if not stats.get("rows"):
        log(f"最近 {hours:g} 小时没有历史采样记录", "WARN")
        return 1
    log(f"最近 {hours:g} 小时统计（{stats['rows']} 条采样，{stats['first_time']} ~ {stats['last_time']}）：")
    log(f"  · 市电中断：{stats['outages']} 次，合计 {stats['outage_minutes']} 分钟")
    log(f"  · 电量区间：最低 {stats['soc_min']}%，当前 {stats['soc_last']}%")
    log(f"  · 输出功率：平均 {stats['out_w_avg']} W，峰值 {stats['out_w_max']} W")
    if stats.get("est_wh"):
        log(f"  · 估算用电：约 {stats['est_wh']} Wh")
    return 0


def cmd_encrypt_config(cfg: Config, log: Logger, args: Any) -> int:
    path = Path(args.config)
    decrypt_mode = getattr(args, "decrypt", False)
    if not secrets.available():
        log("非 Windows 平台不支持 DPAPI 加密", "WARN")
        return 1
    import tomllib

    text = path.read_text(encoding="utf-8")
    data = tomllib.loads(text)
    backup = path.with_suffix(".toml.bak")
    if decrypt_mode:
        secrets.decrypt_config_dict(data)
        try:
            atomic_write_text(backup, text)
        except OSError as exc:
            log(f"无法备份配置文件 {backup}: {exc}", "WARN")
    else:
        secrets.encrypt_config_dict(data, strict=True)
    if backup.exists():
        log(f"备份 {backup} 可能含明文凭据，请在不再需要时删除", "WARN")
    atomic_write_text(path, dump_toml(data))
    log(f"配置敏感信息已{'解密' if decrypt_mode else '加密'}")
    return 0


def main(argv: list[str] | None = None, stdout_fn: Any = None) -> int:
    setup_console()

    # 规范化：如果 -c / --config 出现在子命令之后，提前到顶层，防止 argparse 报错退出
    clean_argv = list(argv) if argv is not None else list(sys.argv[1:])
    cfg_val = None
    for flag in ("-c", "--config"):
        if flag in clean_argv:
            idx = clean_argv.index(flag)
            if idx + 1 < len(clean_argv):
                cfg_val = clean_argv[idx + 1]
                del clean_argv[idx:idx + 2]
                break
    if cfg_val:
        clean_argv = ["--config", cfg_val] + clean_argv

    parser = argparse.ArgumentParser(prog="ecoflow_monitor.py", description="EcoFlow 睿3 UPS 监控系统 V2")
    parser.add_argument("-c", "--config", default="config.toml", help="配置文件路径")

    sub = parser.add_subparsers(dest="command", required=True)
    p_run = sub.add_parser("run", help="正式启动常驻监控")
    p_run.add_argument("-v", "--verbose", action="store_true", help="打印详细遥测日志")

    p_probe = sub.add_parser("probe", help="联通性探测与数据识别")
    p_probe.add_argument("--no-notify", action="store_true", help="不发送测试通知")
    p_probe.add_argument("--ble", action="store_true", help="主动扫描周边 BLE 设备")

    sub.add_parser("selftest", help="离线逻辑自检")

    p_dump = sub.add_parser("dump", help="导出原始字段")
    p_dump.add_argument("--out", help="导出文件路径")

    p_test = sub.add_parser("test-notify", help="测试推送渠道")
    p_test.add_argument("--channel", default="", help="指定测试单个渠道")

    p_hist = sub.add_parser("history", help="历史数据统计")
    p_hist.add_argument("--hours", type=float, default=24)

    p_enc = sub.add_parser("encrypt-config", help="就地加密配置敏感字段")
    p_enc.add_argument("--decrypt", action="store_true", help="解密敏感字段")

    sub.add_parser("cancel-shutdown", help="取消系统关机倒计时")

    p_doc = sub.add_parser("doctor", help="系统一键体检")
    p_doc.add_argument("--no-notify", action="store_true", help="体检不发测试通知")
    p_doc.add_argument("--fix", action="store_true", help="自动修复检测到的问题")

    p_hb = sub.add_parser("heartbeat-send", help="发送测试心跳包")
    p_hb.add_argument("--host", default="127.0.0.1")
    p_hb.add_argument("--port", type=int, default=9999)
    p_hb.add_argument("--seconds", type=float, default=60)
    p_hb.add_argument("--interval", type=float, default=1.0)
    p_hb.add_argument("--token", default="", help="可选心跳口令")

    p_br = sub.add_parser("ble-read", help="读取一次蓝牙数据")
    p_br.add_argument("--sn", help="设备序列号")
    p_br.add_argument("--address", help="蓝牙 MAC 地址")
    p_br.add_argument("--name", default="EF-R3")
    p_br.add_argument("--seconds", type=float, default=12.0)

    args = parser.parse_args(clean_argv)

    if args.command == "heartbeat-send":
        heartbeat_send(args.host, args.port, args.seconds, args.interval, token=args.token)
        return 0

    cfg_path = Path(args.config)
    cfg = Config.load(cfg_path)
    log = Logger(cfg, sink=stdout_fn)

    if args.command == "cancel-shutdown":
        return cancel_shutdown(log, cfg=cfg)

    handlers = {
        "run": cmd_run,
        "probe": cmd_probe,
        "selftest": cmd_selftest,
        "dump": cmd_dump,
        "test-notify": cmd_test_notify,
        "history": cmd_history,
        "encrypt-config": cmd_encrypt_config,
        "doctor": lambda c, l, a: run_doctor(c, l, a),
    }

    if args.command in handlers:
        return handlers[args.command](cfg, log, args)

    if args.command == "ble-read":
        sn = args.sn or cfg.device_sn
        if not sn:
            log("蓝牙读取需要指定 --sn", "ERROR")
            return 2
        addr = args.address or asyncio.run(find_address(args.name))
        if not addr:
            log("未找到匹配的蓝牙设备", "ERROR")
            return 3
        user_id = resolve_user_id("auto", cfg_data=cfg.data, cache_path=cfg.path("state/ble_user_id.txt"), log_fn=log)
        src = BleSource(addr, sn, user_id, decoder=ProtoDecoder(load_fieldmap(cfg.base_dir)), log_fn=log)
        src.start()
        log("等待数据读取...")
        time.sleep(args.seconds)
        data = src.read()
        log(f"读取结果: {data}")
        src.stop()
        return 0 if data else 1

    return 0


def run_cli(argv: list[str] | None = None, stdout_fn: Any = None) -> int:
    try:
        return main(argv, stdout_fn=stdout_fn)
    except SystemExit as exc:
        return exc.code if isinstance(exc.code, int) else (0 if exc.code is None else 1)
    except Exception as exc:
        if stdout_fn:
            stdout_fn(f"[CLI Error] {exc}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
