"""Apprise 通知适配器：统一接入现代化多通道远程推送，支持 ntfy 与各平台原生 Webhook。"""

from __future__ import annotations

import logging
import re

logger = logging.getLogger("ecoflow.notify.apprise")


class AppriseNotifier:
    def __init__(self, urls: list[str] | None = None):
        import apprise

        self.ap = apprise.Apprise()
        self.urls: list[str] = []
        if urls:
            for u in urls:
                self.add(u)

    def add(self, url: str) -> bool:
        if not url or not url.strip():
            return False
        clean = url.strip()
        try:
            ok = self.ap.add(clean)
            if ok:
                self.urls.append(clean)
            return ok
        except Exception as exc:
            scheme, separator, _ = clean.partition("://")
            label = f"{scheme}://***" if separator and re.fullmatch(r"[A-Za-z][A-Za-z0-9+.-]*", scheme) else "***"
            logger.warning("添加 Apprise 目标失败 [%s]: %s", label, type(exc).__name__)
            return False

    def notify(self, title: str, body: str, notify_type: str = "info") -> tuple[bool, str]:
        if not self.urls:
            return False, "no targets configured"
        import apprise

        type_map = {
            "info": apprise.NotifyType.INFO,
            "success": apprise.NotifyType.SUCCESS,
            "warning": apprise.NotifyType.WARNING,
            "error": apprise.NotifyType.FAILURE,
        }
        nt = type_map.get(notify_type, apprise.NotifyType.INFO)
        try:
            res = self.ap.notify(title=title, body=body, notify_type=nt)
            return bool(res), "ok" if res else "apprise dispatch returned False"
        except Exception as exc:
            return False, f"apprise error: {type(exc).__name__}"
