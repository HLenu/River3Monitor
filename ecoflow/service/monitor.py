from __future__ import annotations

import logging
import math
import threading
import time
from datetime import datetime
from typing import Any, Callable

from ecoflow.models import GridState, LiveSnapshot, Metrics, Notice, grid_wire_value
from ecoflow.notify.channels import Pusher
from ecoflow.notify.dispatcher import NotificationDispatcher
from ecoflow.rules import (
    estimate_runtime_minutes,
    extract_metrics,
    format_minutes,
    grid_observation,
    now_str,
    status_line,
    telemetry_line,
)
from ecoflow.service.instance import clear_applied, config_revision, monitor_instance, publish_applied
from ecoflow.storage.config import Config
from ecoflow.service.multi_device import setup_extra_device
from ecoflow.service.safety import SafetyGuard
from ecoflow.sources.app_mqtt import AppMqttSource
from ecoflow.sources.base import TELEMETRY_MAX_AGE, BaseSource, TelemetrySample
from ecoflow.sources.ble import BleSource, resolve_user_id
from ecoflow.sources.heartbeat import HeartbeatListener
from ecoflow.sources.local_ups import local_power_status, local_source_read
from ecoflow.sources.openapi import PublicOpenApiSource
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
        self._run_lock = threading.Lock()
        self._closers: list[Callable[[], None]] = []
        self._interrupters: list[Callable[[], None]] = []
        self._interrupter_lock = threading.Lock()
        self._stdout_broken = False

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

    def run_forever(self, on_started: Callable[[], None] | None = None) -> int:
        if not self._run_lock.acquire(blocking=False):
            return 1
        try:
            with monitor_instance(self.cfg.config_path) as acquired:
                if not acquired:
                    self.log("同一配置已有监控实例运行", "WARN")
                    return 1
                self.is_running = True
                try:
                    if self._stop_event.is_set():
                        return 0
                    clear_applied(self.cfg.config_path)
                    if self.cfg.revision is not None and config_revision(self.cfg.config_path) != self.cfg.revision:
                        self.cfg = Config.load(self.cfg.config_path)
                    self.guard = SafetyGuard(self.cfg, self.log, dry_run=self.dry_run_safety)
                    publish_applied(self.cfg, self.guard.apply_error)
                    if on_started is not None:
                        on_started()
                    return self._run()
                finally:
                    with self._interrupter_lock:
                        self._interrupters.clear()
                    for close in reversed(self._closers):
                        try:
                            close()
                        except Exception as exc:
                            self.log(f"释放监控资源失败：{exc}", "WARN")
                    self._closers.clear()
                    self.is_running = False
                    clear_applied(self.cfg.config_path)
        finally:
            self._run_lock.release()

    def _refresh_safety(self) -> bool:
        if self.cfg.revision is None:
            return True
        try:
            if config_revision(self.cfg.config_path) != self.cfg.revision:
                updated = Config.load(self.cfg.config_path)
                if updated.data["safety"] != self.cfg.data["safety"]:
                    previous = self.cfg.data["safety"]
                    self.cfg.data["safety"] = updated.data["safety"]
                    try:
                        guard = SafetyGuard(self.cfg, self.log, dry_run=self.dry_run_safety)
                    except Exception:
                        self.cfg.data["safety"] = previous
                        raise
                    self.guard = guard
                publish_applied(updated, self.guard.apply_error)
                self.cfg.revision = updated.revision
            elif self.guard.apply_error:
                previous_error = self.guard.apply_error
                self.guard.reconcile_config()
                if self.guard.apply_error != previous_error:
                    publish_applied(self.cfg, self.guard.apply_error)
            return not self.guard.apply_error
        except Exception as exc:
            self.log(f"安全关机配置应用失败：{exc}", "ERROR")
            return False

    def _register_interrupter(self, fn: Callable[[], None]) -> None:
        with self._interrupter_lock:
            self._interrupters.append(fn)

    def _run(self) -> int:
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
                allowed_senders=self.cfg.get("heartbeat.allowed_senders", []),
                token=str(self.cfg.get("heartbeat.token", "") or ""),
            )
            try:
                self.heartbeat.start()
                self._closers.append(self.heartbeat.stop)
            except OSError as exc:
                self.log(f"心跳监听端口绑定失败：{exc}", "WARN")
                self.heartbeat = None

        fallback_cloud: dict[str, Any] = {"app": None, "retry_at": 0.0, "backoff": 5.0, "deadline": time.monotonic() + 60}
        device_display_name = f"睿3 ({sn or 'Local'})"

        # 初始化主数据源
        peek_sample: Callable[[str], TelemetrySample | None] | None = None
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
                self.log("蓝牙用户凭据已就绪")
            decoder = ProtoDecoder(load_fieldmap(self.cfg.base_dir))
            ble_source = BleSource(ble_addr, sn, user_id or raw_uid, decoder=decoder, log_fn=self.log)
            ble_source.start()
            self.primary_source = ble_source
            self._closers.append(ble_source.stop)
            self._register_interrupter(ble_source.stop_event.set)
            device_display_name = f"睿3 蓝牙直读 ({sn})"

            def peek_sample(channel: str) -> TelemetrySample | None:
                if channel == "app":
                    return fallback_cloud["app"].peek_sample(live_only=True)
                return ble_source.read_sample()

            def read_fn() -> tuple[TelemetrySample | None, str]:
                sample = ble_source.read_sample()
                if sample and sample.current(time.monotonic()):
                    return sample, "ble"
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
                                    self._closers.append(app.stop)
                                    self._register_interrupter(lambda a=app: (a._new_data.set(), a._new_live_data.set()))
                                    fallback_cloud["app"] = app
                                except Exception as exc:
                                    delay = fallback_cloud["backoff"]
                                    fallback_cloud["retry_at"] = time.monotonic() + delay
                                    fallback_cloud["backoff"] = min(delay * 2, 120.0)
                                    self.log(f"云端回退通道启动失败：{exc}", "WARN")
                        if fallback_cloud["app"] is not None:
                            return fallback_cloud["app"].read_sample(
                                wait=min(interval, 5.0), live_only=self.guard.enabled,
                            ), "app"
                return None, "ble"

        elif source_name == "heartbeat":
            device_display_name = "市电心跳（UDP）"
            def read_fn() -> tuple[TelemetrySample | None, str]:
                return TelemetrySample.polled(self.heartbeat.read() if self.heartbeat else None), "heartbeat"

        elif source_name == "local":
            status = local_power_status()
            if not status.get("available") or local_source_read() is None:
                self.log(f"本机没有检测到可用的 UPS/电池信息（状态: {status}）", "ERROR")
                return 1
            device_display_name = "本机 UPS（睿3 直读）"
            def peek_sample(_channel: str) -> TelemetrySample | None:
                return TelemetrySample.polled(local_source_read())

            def read_fn() -> tuple[TelemetrySample | None, str]:
                return peek_sample("local"), "local"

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
            self._closers.append(app_src.stop)
            self._register_interrupter(lambda: (app_src._new_data.set(), app_src._new_live_data.set()))
            device_display_name = f"睿3 ({sn})"
            def peek_sample(_channel: str) -> TelemetrySample | None:
                return app_src.peek_sample(live_only=True)

            def read_fn() -> tuple[TelemetrySample | None, str]:
                return app_src.read_sample(wait=min(interval, 10.0), live_only=self.guard.enabled), "app"

        elif source_name == "public":
            pub_src = PublicOpenApiSource(self.cfg.host, self.cfg.access_key, self.cfg.secret_key, sn, timeout)
            self.primary_source = pub_src
            device_display_name = f"睿3 开放平台 ({sn})"
            def read_fn() -> tuple[TelemetrySample | None, str]:
                return TelemetrySample.polled(pub_src.read()), "public"
        else:
            self.log(f"未配置或未知的取数通道：{source_name}", "ERROR")
            return 1

        self.log(f"开始监控：{device_display_name}，通道 {source_name}，轮询间隔 {interval:g}s，推送渠道 {self.cfg.channels}")

        # 状态机初始化与状态恢复
        self.machine = self._create_machine(device_display_name)
        last_grid_observed_at: float | None = None
        saved_state = state.load_state(self.cfg)
        if isinstance(saved_state, dict):
            saved_grid = saved_state.get("grid_on")
            saved_ts = saved_state.get("grid_observed_at", saved_state.get("updated_ts"))
            if (isinstance(saved_grid, bool) and saved_state.get("sn") == sn
                    and saved_state.get("source") == source_name
                    and not saved_state.get("offline")
                    and type(saved_ts) in (float, int) and 0 <= time.time() - saved_ts < 600):
                self.machine.grid_on = saved_grid
                last_grid_observed_at = saved_ts
                self.log(f"已恢复上次运行状态：市电{'正常' if saved_grid else '中断'}")

        self.pusher = Pusher(self.cfg, self.log)
        self.dispatcher = NotificationDispatcher(self.pusher)
        self._closers.append(self.dispatcher.close)
        if self.guard.enabled and source_name == "public":
            self.log("开放平台配额没有可验证的设备采样时间，自动关机需要 BLE、App 实时推送或本机 UPS 遥测", "WARN")
        if self.guard.enabled and self.guard.grace <= interval * self.machine.confirm_samples:
            self.log(
                f"关机倒计时 ({self.guard.grace}s) 不大于防抖检测周期 ({interval * self.machine.confirm_samples:g}s)，"
                f"建议增大 safety.grace_seconds 以留足来电取消窗口",
                "WARN",
            )

        # 局域网状态 Web 服务器（如果启用）
        if self.cfg.get("web.enabled", False):
            try:
                from ecoflow.web.server import StatusBus, start_server
                self.web_bus = StatusBus(self.cfg)
                web_server = start_server(self.web_bus, self.cfg, self.log, base_dir=self.cfg.base_dir)
                if web_server is not None:
                    self._closers.append(lambda s=web_server: (s.shutdown(), s.server_close()))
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
                    if ctx["close"]:
                        self._closers.append(ctx["close"])
            except Exception as exc:
                self.log(f"额外设备初始化失败：{exc}", "WARN")

        sample: TelemetrySample | None = None
        last_read_mono: float | None = None
        source_watermarks: dict[str, float] = {}
        grid_watermarks: dict[str, float] = {}
        current_source_channel = source_name
        source_generation: int | None = None
        is_hb_only = source_name == "heartbeat"
        tick = 1.0 if (self.heartbeat is not None or is_hb_only) else interval
        ticks_since_save = 0
        hb_verdict: bool | None = None
        hb_seen: float | None = None
        last_digest_day = ""

        try:
            while not self._stop_event.is_set():
                self._refresh_safety()
                loop_started_mono = time.monotonic()
                poll_period = (
                    (1.0 if source_name == "local" else min(interval, 5.0))
                    if self.guard.triggered
                    else interval
                )
                did_read = is_hb_only or last_read_mono is None or loop_started_mono - last_read_mono >= poll_period
                if did_read:
                    last_read_mono = loop_started_mono
                    try:
                        sample, channel = read_fn()
                        generation = sample.generation if sample else None
                        if channel != current_source_channel or generation != source_generation:
                            self.machine.reset_evidence()
                            self.guard.check(None, GridState.UNKNOWN, fresh=False)
                        current_source_channel, source_generation = channel, generation
                        # 若两次轮询间曾到达恢复或高于关机阈值的中间实时帧，打断连续确认
                        if sample and sample.intervening:
                            for mid_raw in sample.intervening:
                                mid_m = extract_metrics(mid_raw)
                                mid_obs = mid_m.grid_on(
                                    self.machine.grid_rule, self.machine.ac_vol_threshold, self.machine.ac_power_threshold,
                                )
                                if (mid_obs is True) or (mid_m.soc is not None and mid_m.soc > self.guard.threshold):
                                    self.machine.reset_evidence()
                                    self.guard.check(None, GridState.UNKNOWN, fresh=False)
                                    break
                    except Exception as exc:
                        sample = None
                        self.log(f"读取数据失败：{exc}", "WARN")

                if self._stop_event.is_set():
                    break

                loop_started = time.time()
                now = time.monotonic()
                raw = sample.current(now) if sample else {}
                metrics = extract_metrics(raw)
                field_times = sample.received_at if sample else {}
                observed, grid_fields = grid_observation(
                    metrics,
                    self.machine.grid_rule,
                    self.machine.ac_vol_threshold,
                    self.machine.ac_power_threshold,
                    field_times=field_times,
                )
                watermark = source_watermarks.get(current_source_channel, -math.inf)
                latest = max((field_times[key] for key in raw), default=-math.inf)
                grid_times = [field_times[metrics.used_keys.get(field, field)] for field in grid_fields]
                grid_at = max(grid_times, default=-math.inf)
                grid_fresh = (did_read and grid_at > grid_watermarks.get(current_source_channel, -math.inf)
                              and grid_at > watermark)
                if grid_fresh:
                    grid_watermarks[current_source_channel] = grid_at
                soc_at = field_times.get(metrics.used_keys.get("soc"))
                soc_fresh = did_read and soc_at is not None and soc_at > watermark
                fresh_sample = did_read and latest > watermark
                if fresh_sample:
                    source_watermarks[current_source_channel] = latest

                # 心跳在线可以否决关机。心跳静默也可能是网络故障，
                # 因此关机仍须设备遥测本身确认停电。
                if self.heartbeat is not None and not is_hb_only:
                    hb_status, received = self.heartbeat.observation()
                    if hb_verdict is not hb_status:
                        hb_verdict = hb_status
                        self.log(f"市电心跳：{'在线' if hb_status else '静默或未知'}")
                    if hb_status is True:
                        metrics.ac_line = True
                        grid_fresh = received != hb_seen or (observed is True and grid_fresh)
                        observed = True
                    hb_seen = received

                notices: list[Notice] = []
                has_device_data = bool(metrics.used_keys) or bool(grid_fields)
                if has_device_data or observed is True:
                    notices.extend(self.machine.feed(
                        metrics, loop_started, fresh=fresh_sample, grid_fresh=grid_fresh, soc_fresh=soc_fresh, mono=now,
                    ))
                if not has_device_data:
                    if observed is not True:
                        self.machine.reset_evidence()
                        metrics = None
                    if did_read:
                        notices.extend(self.machine.feed_failure(loop_started, reset_evidence=observed is not True))

                if grid_fresh and observed is self.machine.grid_on:
                    last_grid_observed_at = loop_started

                safety_current = self._refresh_safety()
                def may_schedule() -> bool:
                    # Recheck after acquiring the command lock. The GUI may have stopped
                    # monitoring or a new mains heartbeat may have arrived while waiting.
                    if (not safety_current or (self.cfg.revision is not None and config_revision(self.cfg.config_path) != self.cfg.revision)
                            or self._stop_event.is_set() or current_source_channel == "public"
                            or soc_at is None or not grid_times
                            or time.monotonic() - min(soc_at, *grid_times) > TELEMETRY_MAX_AGE
                            or (self.heartbeat is not None and self.heartbeat.status() is True)):
                        self.machine.reset_evidence()
                        return False
                    if peek_sample is None:
                        return True
                    latest_sample = peek_sample(current_source_channel)
                    if latest_sample is None or latest_sample.generation != source_generation:
                        self.machine.reset_evidence()
                        return False
                    current = extract_metrics(latest_sample.current(time.monotonic()))
                    allowed = (
                        not self._stop_event.is_set()
                        and current.grid_on(
                            self.machine.grid_rule,
                            self.machine.ac_vol_threshold,
                            self.machine.ac_power_threshold,
                        ) is False
                        and current.soc is not None
                        and current.soc <= self.guard.threshold
                    )
                    if not allowed:
                        self.machine.reset_evidence()
                    return allowed

                guard_notice = self.guard.check(
                    metrics, self.machine.grid_on, fresh=grid_fresh or soc_fresh,
                    grid_fresh=grid_fresh, soc_fresh=soc_fresh, outage_confirmed=self.machine.outage_confirmed,
                    may_schedule=may_schedule,
                )
                if guard_notice:
                    notices.append(guard_notice)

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
                elif self.web_bus is not None and (
                    (self.machine.offline_streak >= 2) or (not has_device_data and not is_hb_only) or (grid_fresh and observed is True)
                ):
                    try:
                        self.web_bus.update(
                            self.machine,
                            metrics,
                            current_source_channel,
                            device_display_name,
                            offline=(self.machine.offline_streak >= 2) or (not has_device_data and not is_hb_only),
                        )
                    except TypeError:
                        if metrics is not None:
                            self.web_bus.update(self.machine, metrics, current_source_channel, device_display_name)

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
                    is_offline = (self.machine.offline_streak >= 2) or (not has_device_data and not is_hb_only)
                    state.save_state(
                        self.cfg,
                        {
                            "grid_on": None if is_offline else grid_wire_value(self.machine.grid_on),
                            "offline": is_offline,
                            "updated_at": now_str(loop_started),
                            "updated_ts": loop_started,
                            "grid_observed_at": last_grid_observed_at,
                            "device": device_display_name,
                            "sn": sn,
                            "source": current_source_channel,
                        },
                    )

                # 构造 LiveSnapshot 并通知所有观察者
                is_offline = (self.machine.offline_streak >= 2) or (not has_device_data and not is_hb_only)
                grid_val = None if is_offline else (
                    GridState.UNKNOWN if observed is GridState.UNKNOWN else self.machine.grid_on
                )
                grid_txt = (
                    "通信中断"
                    if is_offline
                    else ("市电正常" if grid_val is True else ("停电中" if grid_val is False else "未知"))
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

                reported_grid = grid_val if grid_val is not None else GridState.UNKNOWN
                if not self._stdout_broken:
                    try:
                        print(
                            status_line(metrics, reported_grid, ts=loop_started, source=current_source_channel, fresh=metrics is not None and fresh_sample),
                            flush=True,
                        )
                    except OSError as exc:
                        self._stdout_broken = True
                        self.log(f"状态协议输出失败（后续静默忽略）：{exc}", "WARN")

                # 休眠到下一周期
                elapsed = time.monotonic() - loop_started_mono
                next_tick = (
                    (1.0 if source_name == "local" else min(tick, 5.0))
                    if self.guard.triggered
                    else tick
                )
                sleep_sec = max(0.0, next_tick - elapsed)
                deadline = time.monotonic() + sleep_sec
                while not self._stop_event.is_set() and time.monotonic() < deadline:
                    self._stop_event.wait(min(1.0, max(0.0, deadline - time.monotonic())))
                    if not self._stop_event.is_set():
                        self._refresh_safety()

        except KeyboardInterrupt:
            self.log("收到中断信号，退出监控")
        return 0

    def start_in_thread(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        self._stop_event.clear()
        self._thread = threading.Thread(target=self.run_forever, name="monitor-service", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        with self._interrupter_lock:
            interrupters = list(self._interrupters)
        for interrupt in interrupters:
            try:
                interrupt()
            except Exception:
                pass
