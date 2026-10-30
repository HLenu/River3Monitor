from __future__ import annotations

import logging
import threading
import time
from datetime import datetime
from pathlib import Path
from typing import Any, Callable

from ecoflow.models import GridState, LiveSnapshot, Metrics, Notice, grid_wire_value
from ecoflow.notify.channels import Pusher
from ecoflow.notify.dispatcher import NotificationDispatcher
from ecoflow.rules import (
    estimate_runtime_minutes,
    extract_metrics,
    format_duration,
    format_minutes,
    now_str,
    status_line,
    telemetry_line,
)
from ecoflow.service.multi_device import setup_extra_device
from ecoflow.service.safety import SafetyGuard
from ecoflow.sources.app_mqtt import AppMqttSource
from ecoflow.sources.base import BaseSource
from ecoflow.sources.ble import BleSource, resolve_user_id
from ecoflow.sources.heartbeat import HeartbeatListener
from ecoflow.sources.local_ups import LocalUpsSource, local_power_status, local_source_read
from ecoflow.sources.openapi import EcoFlowClient, PublicOpenApiSource
from ecoflow.sources.proto import ProtoDecoder, load_fieldmap
from ecoflow.state_machine import MonitorMachine
from ecoflow.storage import history, state

logger = logging.getLogger("ecoflow.service.monitor")


class MonitorService:
    """监控服务：协调数据采集、状态机流转、安全关机、历史落盘与通知分发。

    无论是在无头 CLI 还是在 PySide6 GUI 模式下运行，都共用本服务。
    UI 或外部进程可通过 add_observer 订阅强类型的 LiveSnapshot，无需解析文本日志。
    """

    def __init__(
        self,
        cfg: Any,
        log_fn: Callable[[str, str], None] | None = None,
        verbose: bool = False,
        dry_run_safety: bool = False,
    ):
        self.cfg = cfg
        self._log = log_fn
        self.verbose = verbose
        self.dry_run_safety = dry_run_safety

        self._stop_event = threading.Event()
        self._observers: list[Callable[[LiveSnapshot], None]] = []
        self._thread: threading.Thread | None = None

        self.machine: MonitorMachine | None = None
        self.primary_source: BaseSource | None = None
        self.heartbeat: HeartbeatListener | None = None
        self.guard: SafetyGuard | None = None
        self.dispatcher: NotificationDispatcher | None = None
        self.pusher: Pusher | None = None
        self.web_bus: Any = None

        self.current_snapshot: LiveSnapshot | None = None
        self.is_running = False

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def add_observer(self, callback: Callable[[LiveSnapshot], None]) -> None:
        """注册状态观察者（GUI 或 API 可以直接接收结构化状态）。"""
        if callback not in self._observers:
            self._observers.append(callback)

    def remove_observer(self, callback: Callable[[LiveSnapshot], None]) -> None:
        if callback in self._observers:
            self._observers.remove(callback)

    def get_notification_history(self) -> list[dict[str, Any]]:
        if self.dispatcher is not None:
            return self.dispatcher.get_history()
        return []

    def _notify_observers(self, snapshot: LiveSnapshot) -> None:
        self.current_snapshot = snapshot
        for observer in list(self._observers):
            try:
                observer(snapshot)
            except Exception as exc:
                self.log(f"状态观察者回调异常：{exc}", "WARN")

    def _resolve_source_name(self) -> str:
        explicit = self.cfg.source
        if explicit in ("app", "public", "local", "heartbeat", "ble"):
            return explicit
        if explicit == "auto" and self.cfg.get("ble.enabled", False) and self.cfg.get("ble.address"):
            return "ble"
        if self.cfg.app_email and self.cfg.app_password:
            return "app"
        if self.cfg.access_key and self.cfg.secret_key:
            return "public"
        return "unset"

    def _create_machine(self, device_name: str) -> MonitorMachine:
        return MonitorMachine(
            confirm_samples=int(self.cfg.get("monitor.confirm_samples", 2)),
            grid_rule=str(self.cfg.get("monitor.grid_rule", "auto")),
            ac_vol_threshold=float(self.cfg.get("monitor.ac_vol_threshold", 100)),
            ac_power_threshold=float(self.cfg.get("monitor.ac_power_threshold", 5)),
            low_battery_thresholds=[float(x) for x in self.cfg.get("monitor.low_battery_thresholds", [50, 30, 20, 10])],
            capacity_wh=float(self.cfg.get("monitor.capacity_wh", 245)),
            low_battery_only_on_outage=bool(self.cfg.get("monitor.low_battery_only_on_outage", True)),
            low_battery_hysteresis=float(self.cfg.get("monitor.low_battery_hysteresis", 3)),
            auto_safe_threshold=bool(self.cfg.get("monitor.auto_safe_threshold", True)),
            repeat_low_battery_minutes=float(self.cfg.get("monitor.repeat_low_battery_minutes", 10)),
            repeat_outage_minutes=float(self.cfg.get("monitor.repeat_outage_minutes", 30)),
            notify_recovery=bool(self.cfg.get("monitor.notify_recovery", True)),
            notify_device_offline_after=int(self.cfg.get("monitor.notify_device_offline_after", 5)),
            quiet_hours=str(self.cfg.get("monitor.quiet_hours", "") or ""),
            quiet_hours_min_soc=float(self.cfg.get("monitor.quiet_hours_min_soc", 10)),
            device_name=device_name,
            log_fn=self.log,
        )

    def run_forever(self) -> int:
        self.is_running = True
        self._stop_event.clear()
        interval = max(3.0, float(self.cfg.get("monitor.poll_seconds", 10)))
        timeout = int(self.cfg.get("monitor.http_timeout", 20))
        source_name = self._resolve_source_name()
        sn = self.cfg.device_sn

        # 启动 UDP 心跳监听（如果启用）
        hb_enabled = bool(self.cfg.get("heartbeat.enabled", False)) or source_name == "heartbeat"
        if hb_enabled:
            self.heartbeat = HeartbeatListener(
                port=int(self.cfg.get("heartbeat.port", 9999)),
                timeout=float(self.cfg.get("heartbeat.timeout_seconds", 3)),
                log_fn=self.log,
            )
            try:
                self.heartbeat.start()
            except OSError as exc:
                self.log(f"心跳监听端口绑定失败：{exc}", "WARN")
                self.heartbeat = None

        fallback_cloud: dict[str, Any] = {"app": None, "retry_at": 0.0, "backoff": 5.0, "deadline": time.monotonic() + 60}
        device_display_name = f"睿3 ({sn or 'Local'})"

        # 初始化主数据源
        if source_name == "ble":
            if not sn:
                self.log("蓝牙直读需要完整序列号 (ecoflow.device_sn)", "ERROR")
                return 1
            ble_addr = str(self.cfg.get("ble.address", "") or "").strip()
            raw_uid = str(self.cfg.get("ble.user_id", "") or "auto")
            user_id = resolve_user_id(
                raw_uid,
                cfg_data=self.cfg.data,
                cache_path=self.cfg.path("state/ble_user_id.txt"),
                log_fn=self.log,
            )
            if user_id:
                self.log(f"蓝牙用户凭据已就绪 (userId: {user_id})")
            decoder = ProtoDecoder(load_fieldmap(self.cfg.base_dir))
            ble_source = BleSource(ble_addr, sn, user_id or raw_uid, decoder=decoder, log_fn=self.log)
            ble_source.start()
            self.primary_source = ble_source
            device_display_name = f"睿3 蓝牙直读 ({sn})"

            def read_fn() -> tuple[dict[str, Any] | None, str, int]:
                data = ble_source.read()
                if data:
                    return data, "ble", ble_source.sequence_id
                # 检查是否允许回退到云端
                if self.cfg.source == "auto" and self.cfg.app_email and self.cfg.app_password:
                    if time.monotonic() > fallback_cloud["deadline"]:
                        if fallback_cloud["app"] is None:
                            if time.monotonic() >= fallback_cloud["retry_at"]:
                                self.log("尝试回退到 App 云端通道...", "WARN")
                                try:
                                    decoder = ProtoDecoder(load_fieldmap(self.cfg.base_dir))
                                    app = AppMqttSource(
                                        self.cfg.app_host, self.cfg.app_email, self.cfg.app_password,
                                        sn, area_code=self.cfg.app_area_code, timeout=timeout,
                                        decoder=decoder, log_fn=self.log,
                                    )
                                    app.start()
                                    fallback_cloud["app"] = app
                                except Exception as exc:
                                    delay = fallback_cloud["backoff"]
                                    fallback_cloud["retry_at"] = time.monotonic() + delay
                                    fallback_cloud["backoff"] = min(delay * 2, 120.0)
                                    self.log(f"云端回退通道启动失败：{exc}", "WARN")
                        if fallback_cloud["app"] is not None:
                            cloud_data = fallback_cloud["app"].read(wait=min(interval, 5.0))
                            return cloud_data, "app", fallback_cloud["app"].sequence_id
                return None, "ble", 0

        elif source_name == "heartbeat":
            device_display_name = "市电心跳（UDP）"
            def read_fn() -> tuple[dict[str, Any] | None, str, int]:
                return (self.heartbeat.read() if self.heartbeat else None), "heartbeat", 0

        elif source_name == "local":
            status = local_power_status()
            if not status.get("available") or local_source_read() is None:
                self.log(f"本机没有检测到可用的 UPS/电池信息（状态: {status}）", "ERROR")
                return 1
            device_display_name = "本机 UPS（睿3 直读）"
            def read_fn() -> tuple[dict[str, Any] | None, str, int]:
                return local_source_read(), "local", 0

        elif source_name == "app":
            if not self.cfg.app_email or not self.cfg.app_password:
                self.log("App 通道缺少登录账号或密码", "ERROR")
                return 1
            decoder = ProtoDecoder(load_fieldmap(self.cfg.base_dir))
            app_src = AppMqttSource(
                self.cfg.app_host, self.cfg.app_email, self.cfg.app_password,
                sn, area_code=self.cfg.app_area_code, timeout=timeout,
                decoder=decoder, log_fn=self.log,
            )
            try:
                app_src.start()
            except Exception as exc:
                self.log(f"App 账号通道启动失败：{exc}", "ERROR")
                return 1
            self.primary_source = app_src
            device_display_name = f"睿3 ({sn})"
            def read_fn() -> tuple[dict[str, Any] | None, str, int]:
                return app_src.read(wait=min(interval, 10.0)), "app", app_src.sequence_id

        elif source_name == "public":
            pub_src = PublicOpenApiSource(self.cfg.host, self.cfg.access_key, self.cfg.secret_key, sn, timeout)
            self.primary_source = pub_src
            device_display_name = f"睿3 开放平台 ({sn})"
            def read_fn() -> tuple[dict[str, Any] | None, str, int]:
                return pub_src.read(), "public", 0
        else:
            self.log(f"未配置或未知的取数通道：{source_name}", "ERROR")
            return 1

        self.log(f"开始监控：{device_display_name}，通道 {source_name}，轮询间隔 {interval:g}s，推送渠道 {self.cfg.channels}")

        # 状态机初始化与状态恢复
        self.machine = self._create_machine(device_display_name)
        saved_state = state.load_state(self.cfg)
        if saved_state.get("grid_on") is not None:
            saved_ts = saved_state.get("updated_ts")
            if saved_ts and (time.time() - float(saved_ts)) < 600:
                self.machine.grid_on = bool(saved_state["grid_on"])
                self.log(f"已恢复上次运行状态：市电{'正常' if self.machine.grid_on else '中断'}")

        self.pusher = Pusher(self.cfg, self.log)
        self.dispatcher = NotificationDispatcher(self.pusher)
        self.guard = SafetyGuard(self.cfg, self.log, dry_run=self.dry_run_safety)

        # 局域网状态 Web 服务器（如果启用）
        if self.cfg.get("web.enabled", False):
            try:
                from ecoflow.web.server import StatusBus, start_server
                self.web_bus = StatusBus(self.cfg)
                start_server(self.web_bus, self.cfg, self.log, base_dir=self.cfg.base_dir)
            except Exception as exc:
                self.log(f"局域网 Web 状态页启动失败：{exc}", "WARN")

        # 启动通知
        if self.cfg.get("monitor.notify_on_start", False):
            self.dispatcher.submit(
                Notice("startup", "🟢 睿3 监控已启动", f"设备：{device_display_name}\n时间：{now_str()}")
            )

        # 额外设备配置
        extras: list[dict[str, Any]] = []
        for entry in (self.cfg.get("device") or []):
            try:
                ctx = setup_extra_device(self.cfg, entry, self.log)
                if ctx:
                    extras.append(ctx)
            except Exception as exc:
                self.log(f"额外设备初始化失败：{exc}", "WARN")

        cached_data: dict[str, Any] | None = None
        last_read_mono: float | None = None
        last_sample_seq = -1
        is_hb_only = source_name == "heartbeat"
        tick = 1.0 if (self.heartbeat is not None or is_hb_only) else interval
        ticks_since_save = 0
        hb_verdict: bool | None = None
        last_digest_day = ""

        try:
            while not self._stop_event.is_set():
                loop_started = time.time()
                loop_started_mono = time.monotonic()
                did_read = is_hb_only or last_read_mono is None or (loop_started_mono - last_read_mono >= interval)
                fresh_sample = False
                current_source_channel = source_name

                if did_read:
                    last_read_mono = loop_started_mono
                    try:
                        raw_sample, ch_name, seq = read_fn()
                        current_source_channel = ch_name
                        if raw_sample:
                            cached_data = raw_sample
                            fresh_sample = (seq == 0) or (seq != last_sample_seq)
                            last_sample_seq = seq
                        else:
                            if not is_hb_only:
                                cached_data = None
                    except Exception as exc:
                        cached_data = None
                        self.log(f"读取数据失败：{exc}", "WARN")

                metrics: Metrics | None = None
                if cached_data:
                    try:
                        metrics = extract_metrics(cached_data)
                        if not metrics.used_keys:
                            metrics = None
                    except Exception:
                        metrics = None

                # 心跳信号判定覆盖
                if metrics is not None and self.heartbeat is not None and not is_hb_only:
                    hb_st = self.heartbeat.status()
                    if hb_st is not None:
                        if hb_verdict is not hb_st:
                            hb_verdict = hb_st
                            self.log(
                                f"市电心跳：{'有信号（市电在线）' if hb_st else '已静默 → 判定停电'}",
                                "INFO" if hb_st else "WARN",
                            )
                        metrics.ac_line = hb_st
                        fresh_sample = True

                # 驱动状态机
                notices: list[Notice] = []
                if metrics is not None:
                    notices = self.machine.feed(metrics, loop_started, fresh=fresh_sample)
                elif did_read and cached_data is None:
                    notices = self.machine.feed(None, loop_started)

                # 剩余续航与历史记录
                remain_minutes: float | None = None
                if metrics is not None and did_read and fresh_sample:
                    remain_minutes = estimate_runtime_minutes(
                        metrics, float(self.cfg.get("monitor.capacity_wh", 245))
                    ) or metrics.remain_min

                    history.append_sample(
                        self.cfg.base_dir, self.cfg, device_display_name, current_source_channel,
                        grid_wire_value(self.machine.grid_on), metrics.soc,
                        metrics.out_w or metrics.ac_in_w, metrics.in_sum_w or metrics.ac_in_w,
                        remain_minutes, (metrics.raw or {}).get("bms_max_cell_temp"),
                    )

                    if self.web_bus is not None:
                        self.web_bus.update(self.machine, metrics, current_source_channel, device_display_name)

                # 安全关机判断
                if metrics is not None and fresh_sample and self.guard:
                    guard_notice = self.guard.check(metrics, self.machine.grid_on, fresh=fresh_sample)
                    if guard_notice:
                        notices.append(guard_notice)

                # 每日小结
                digest_hour = int(self.cfg.get("monitor.digest_hour", 9) or -1)
                if digest_hour >= 0 and metrics is not None:
                    today = datetime.fromtimestamp(loop_started).strftime("%Y-%m-%d")
                    if datetime.fromtimestamp(loop_started).hour == digest_hour and last_digest_day != today:
                        last_digest_day = today
                        try:
                            notices.append(Notice("digest", "📊 睿3 昨日小结", f"{history.digest_text(self.cfg.base_dir, self.cfg, 24)}\n时间：{now_str(loop_started)}"))
                        except Exception:
                            pass

                # 处理额外设备
                for ctx in extras:
                    if not did_read:
                        continue
                    try:
                        ex_raw = ctx["read"]()
                    except Exception:
                        ex_raw = None
                    if ex_raw:
                        ex_m = extract_metrics(ex_raw)
                        if ex_m.used_keys:
                            ex_seq = ctx["sequence"]() if ctx.get("sequence") else None
                            ex_fresh = ex_seq is None or ex_seq != ctx.get("last_sequence")
                            ctx["last_sequence"] = ex_seq
                            if ex_fresh:
                                history.append_sample(
                                    self.cfg.base_dir, self.cfg, ctx["name"], ctx["source"],
                                    grid_wire_value(ctx["machine"].grid_on), ex_m.soc,
                                    ex_m.out_w or ex_m.ac_in_w, ex_m.in_sum_w or ex_m.ac_in_w,
                                    ex_m.remain_min, (ex_m.raw or {}).get("bms_max_cell_temp"),
                                )
                            for n in ctx["machine"].feed(ex_m, loop_started, fresh=ex_fresh):
                                n.title = f"[{ctx['name']}] {n.title}"
                                self.dispatcher.submit(n, scope=str(ctx["sn"]))

                # 安静时段过滤并发送
                filtered_notices = self.machine.filter_quiet(notices, metrics, loop_started)
                for notice in filtered_notices:
                    self.dispatcher.submit(notice, scope=sn)

                # 周期性保存状态
                ticks_since_save += 1
                if notices or fresh_sample or ticks_since_save >= 2:
                    ticks_since_save = 0
                    is_offline = (self.machine.offline_streak >= 2) or (cached_data is None and not is_hb_only)
                    state.save_state(
                        self.cfg,
                        {
                            "grid_on": None if is_offline else grid_wire_value(self.machine.grid_on),
                            "offline": is_offline,
                            "updated_at": now_str(loop_started),
                            "updated_ts": loop_started,
                            "device": device_display_name,
                            "sn": sn,
                        },
                    )

                # 构造 LiveSnapshot 并通知所有观察者
                is_offline = (self.machine.offline_streak >= 2) or (cached_data is None and not is_hb_only)
                grid_val = None if is_offline else self.machine.grid_on
                grid_txt = (
                    "通信中断"
                    if is_offline
                    else ("市电正常" if self.machine.grid_on is True else ("停电中" if self.machine.grid_on is False else "未知"))
                )
                snapshot = LiveSnapshot(
                    ts=loop_started,
                    device=device_display_name,
                    source=current_source_channel if not is_offline else f"{current_source_channel} (离线)",
                    grid=grid_val,
                    grid_text=grid_txt,
                    soc=metrics.soc if metrics else None,
                    out_w=metrics.out_w or metrics.ac_in_w if metrics else None,
                    in_w=(metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w) if metrics else None,
                    remain_min=remain_minutes,
                    remain_text=format_minutes(remain_minutes) if remain_minutes is not None else "",
                    temp=(metrics.raw or {}).get("bms_max_cell_temp") if metrics else None,
                    updated=datetime.fromtimestamp(loop_started).strftime("%Y-%m-%d %H:%M:%S"),
                    fresh=metrics is not None and fresh_sample,
                )
                self._notify_observers(snapshot)

                # 打印日志与协议行（CLI 模式）
                if metrics is not None and self.verbose and did_read:
                    self.log(telemetry_line(metrics, remain_minutes=remain_minutes))

                reported_grid = GridState.UNKNOWN
                if metrics is not None and self.machine.grid_on is not GridState.UNKNOWN:
                    reported_grid = self.machine.grid_on
                print(status_line(metrics, reported_grid, ts=loop_started, source=current_source_channel, fresh=metrics is not None and fresh_sample), flush=True)

                # 休眠到下一周期
                elapsed = time.monotonic() - loop_started_mono
                sleep_sec = max(0.0, tick - elapsed)
                time.sleep(0)
                self._stop_event.wait(sleep_sec)

        except KeyboardInterrupt:
            self.log("收到中断信号，退出监控")
        finally:
            self.stop()
            self.is_running = False
        return 0

    def start_in_thread(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        self._thread = threading.Thread(target=self.run_forever, name="monitor-service", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        if self.primary_source:
            self.primary_source.stop()
        if self.heartbeat:
            self.heartbeat.stop()
        if self.dispatcher:
            self.dispatcher.close()
        self.is_running = False
