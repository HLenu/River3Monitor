#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""EcoFlow 睿 3（RIVER 3）停电 / 低电量监控 V2 启动入口与兼容外观。"""

from __future__ import annotations

import sys
import time
from pathlib import Path

# 将当前目录加入模块搜索路径
ROOT_DIR = Path(__file__).resolve().parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

# 暴露核心类与函数以保持对旧测试及调用方的完全兼容
from ecoflow.cli import Logger, main, cmd_run
from ecoflow.models import GridState, LiveSnapshot, Metrics, Notice, grid_wire_value
from ecoflow.notify.channels import (
    Pusher,
    http_post_form,
    http_post_json,
    notification_result,
    windows_toast,
)
from ecoflow.notify.dispatcher import NotificationDispatcher
from ecoflow.rules import (
    CHG_STATE_TEXT,
    KEY_CANDIDATES,
    estimate_runtime_minutes,
    evaluate_grid,
    extract_metrics,
    format_duration as fmt_duration,
    format_minutes as fmt_minutes,
    hhmm,
    mask_account,
    normalize_login_identity,
    now_str,
    status_line,
    telemetry_line,
)
from ecoflow.service.monitor import MonitorService
from ecoflow.service.multi_device import setup_extra_device
from ecoflow.service.safety import SafetyGuard, cancel_shutdown
from ecoflow.sources.app_mqtt import AppMqttSource as AppSource, EcoFlowAppClient, MqttClient, MqttError
from ecoflow.sources.ble import BleSource, River3Ble, find_address, resolve_user_id
from ecoflow.sources.heartbeat import HeartbeatListener, heartbeat_send
from ecoflow.sources.local_ups import local_battery_devices, local_power_status, local_source_read
from ecoflow.sources.openapi import ApiError, EcoFlowClient, PublicOpenApiSource, flatten_quota, pick_device
from ecoflow.sources.proto import (
    FIELDMAP_FILE,
    RIVER3_BMS_HEARTBEAT,
    RIVER3_CMD_MAP,
    RIVER3_SAMPLE_B64,
    RIVER3_SAMPLE_EXPECTED,
    ProtoDecoder,
    decode_river3_payload,
    flatten_dict,
    load_fieldmap,
)
from ecoflow.state_machine import MonitorMachine as Machine, script_name
from ecoflow.storage.config import Config, DEFAULT_CONFIG, deep_merge as _deep_merge, dump_toml as _dump_toml
from ecoflow.storage.state import load_state, save_state

VERSION = "2.2.0"
APP_NAME = "睿3 监控 V2"


def script_dir() -> Path:
    return ROOT_DIR


if __name__ == "__main__":
    sys.exit(main())
