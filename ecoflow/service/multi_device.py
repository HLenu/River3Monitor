from __future__ import annotations

import logging
import threading
import time
from typing import Any, Callable

from ecoflow.models import Metrics
from ecoflow.rules import extract_metrics
from ecoflow.sources.app_mqtt import AppMqttSource
from ecoflow.sources.openapi import EcoFlowClient
from ecoflow.sources.proto import ProtoDecoder, load_fieldmap
from ecoflow.state_machine import MonitorMachine

logger = logging.getLogger("ecoflow.service.multi_device")


def setup_extra_device(cfg: Any, entry: dict[str, Any], log_fn: Callable[[str, str], None] | None = None) -> dict[str, Any] | None:
    source = str(entry.get("source", "app") or "app").lower()
    sn = str(entry.get("sn", "") or "").strip()
    name = str(entry.get("name", "") or sn or "设备")
    if not sn or source not in ("app", "public"):
        return None

    timeout = int(cfg.get("monitor.http_timeout", 20))
    poll_interval = max(5.0, float(cfg.get("monitor.poll_seconds", 10)))
    stop_event = threading.Event()
    lock = threading.Lock()
    state: dict[str, Any] = {"raw": None, "seq": 0}
    underlying_close: Callable[[], None] | None = None

    if source == "app":
        decoder = ProtoDecoder(load_fieldmap(cfg.base_dir))
        app = AppMqttSource(
            host=cfg.app_host,
            account=cfg.app_email,
            password=cfg.app_password,
            sn=sn,
            area_code=cfg.app_area_code,
            timeout=timeout,
            decoder=decoder,
            log_fn=log_fn,
        )
        app.start()
        underlying_close = app.stop

        def _poll_loop() -> None:
            last_seq = -1
            while not stop_event.is_set():
                try:
                    data = app.read(wait=min(poll_interval, 5.0))
                    seq = app.sequence_id
                    if data and seq != last_seq:
                        last_seq = seq
                        with lock:
                            state["raw"] = data
                            state["seq"] += 1
                except Exception:
                    pass
                stop_event.wait(min(poll_interval, 2.0))
    else:
        client = EcoFlowClient(cfg.host, cfg.access_key, cfg.secret_key, timeout)

        def _poll_loop() -> None:
            while not stop_event.is_set():
                try:
                    data = client.quota_all(sn)
                    if data:
                        with lock:
                            state["raw"] = data
                            state["seq"] += 1
                except Exception:
                    pass
                stop_event.wait(poll_interval)

    worker = threading.Thread(target=_poll_loop, name=f"extra-dev-{sn[-6:]}", daemon=True)
    worker.start()

    def reader() -> dict[str, Any] | None:
        with lock:
            return dict(state["raw"]) if isinstance(state["raw"], dict) else None

    def sequence() -> int:
        with lock:
            return int(state["seq"])

    def closer() -> None:
        stop_event.set()
        if underlying_close is not None:
            underlying_close()
        if worker.is_alive():
            worker.join(timeout=2.0)

    machine = MonitorMachine(
        confirm_samples=int(cfg.get("monitor.confirm_samples", 2)),
        grid_rule=str(cfg.get("monitor.grid_rule", "auto")),
        ac_vol_threshold=float(cfg.get("monitor.ac_vol_threshold", 100)),
        ac_power_threshold=float(cfg.get("monitor.ac_power_threshold", 5)),
        low_battery_thresholds=[float(x) for x in cfg.get("monitor.low_battery_thresholds", [50, 30, 20, 10])],
        capacity_wh=float(cfg.get("monitor.capacity_wh", 245)),
        low_battery_only_on_outage=bool(cfg.get("monitor.low_battery_only_on_outage", True)),
        low_battery_hysteresis=float(cfg.get("monitor.low_battery_hysteresis", 3)),
        auto_safe_threshold=bool(cfg.get("monitor.auto_safe_threshold", True)),
        repeat_low_battery_minutes=float(cfg.get("monitor.repeat_low_battery_minutes", 10)),
        repeat_outage_minutes=float(cfg.get("monitor.repeat_outage_minutes", 30)),
        notify_recovery=bool(cfg.get("monitor.notify_recovery", True)),
        notify_device_offline_after=int(cfg.get("monitor.notify_device_offline_after", 5)),
        quiet_hours=str(cfg.get("monitor.quiet_hours", "") or ""),
        quiet_hours_min_soc=float(cfg.get("monitor.quiet_hours_min_soc", 10)),
        device_name=name,
        log_fn=log_fn,
    )

    if log_fn:
        log_fn(f"已加入额外监控设备：{name}（{source}，SN {sn}）", "INFO")

    return {
        "name": name,
        "sn": sn,
        "source": source,
        "read": reader,
        "machine": machine,
        "close": closer,
        "sequence": sequence,
        "last_sequence": None,
    }
