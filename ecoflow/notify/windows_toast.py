"""Windows 本机通知：通过 windows-toasts (WinRT) 原生接口发送，彻底消除 PowerShell 依赖。"""

from __future__ import annotations

import logging
import sys

logger = logging.getLogger("ecoflow.notify.toast")


def show_toast(title: str, body: str, app_id: str = "睿3 供电监控") -> tuple[bool, str]:
    if sys.platform != "win32":
        return False, "Not Windows"

    try:
        from windows_toasts import Toast, WindowsToaster

        toaster = WindowsToaster(app_id)
        toast = Toast()
        toast.text_fields = [title, body]
        toaster.show_toast(toast)
        return True, "ok"
    except Exception as exc:
        logger.warning("windows-toasts 触发异常，尝试 WinRT 官方底层 DOM: %s", exc)
        try:
            import html
            from winrt.windows.data.xml.dom import XmlDocument
            from winrt.windows.ui.notifications import ToastNotification, ToastNotificationManager

            safe_title = html.escape(title)
            safe_body = html.escape(body)
            xml_text = (
                f'<toast><visual><binding template="ToastGeneric">'
                f'<text>{safe_title}</text><text>{safe_body}</text>'
                f'</binding></visual></toast>'
            )
            xml_doc = XmlDocument()
            xml_doc.load_xml(xml_text)
            notification = ToastNotification(xml_doc)
            notifier = ToastNotificationManager.create_toast_notifier(app_id)
            notifier.show(notification)
            return True, "ok"
        except Exception as exc2:
            return False, f"Toast failed: {exc} / {exc2}"
