from __future__ import annotations

import json
import logging
from pathlib import Path
from typing import Any

from ecoflow.storage.config import atomic_write_text

logger = logging.getLogger(__name__)


def load_state(cfg: Any) -> dict[str, Any]:
    if isinstance(cfg, Path):
        p = cfg / "state" / "monitor_state.json"
    elif hasattr(cfg, "path"):
        rel = cfg.get("monitor.state_file", "state/monitor_state.json")
        p = cfg.path(str(rel))
    else:
        return {}
    try:
        if p.exists():
            return json.loads(p.read_text(encoding="utf-8"))
    except Exception:
        pass
    return {}


def save_state(cfg: Any, data: dict[str, Any]) -> None:
    if isinstance(cfg, Path):
        p = cfg / "state" / "monitor_state.json"
    elif hasattr(cfg, "path"):
        rel = cfg.get("monitor.state_file", "state/monitor_state.json")
        p = cfg.path(str(rel))
    else:
        return
    try:
        p.parent.mkdir(parents=True, exist_ok=True)
        atomic_write_text(p, json.dumps(data, ensure_ascii=False, indent=2))
    except Exception as exc:
        logger.warning("保存监控状态失败 [%s]: %s", p, exc)
