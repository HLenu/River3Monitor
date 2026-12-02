"""V2 CLI 入口与 GUI 无头环境回归测试。"""

import json
import os
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from ecoflow.cli import run_cli
from ecoflow.storage import secrets


class TestGuiHeadless(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        os.environ["QT_QPA_PLATFORM"] = "offscreen"
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory(prefix="river3-gui-")
        self.base_dir = Path(self.tmpdir.name)
        self.cfg_path = self.base_dir / "config.toml"

    def tearDown(self):
        self.app.processEvents()
        self.tmpdir.cleanup()

    def _make_window(self):
        from app.window import MainWindow

        win = MainWindow(config_path=self.cfg_path)

        def _cleanup():
            win._force_exit = True
            win.close()
            self.app.processEvents()

        self.addCleanup(_cleanup)
        return win

    def test_gui_headless_initialization_isolated(self):
        win = self._make_window()
        self.assertIsNotNone(win)
        self.assertTrue(self.cfg_path.is_file())
        self.assertEqual(win.dashboard.events.count(), 0)
        win.ctx._record_event("测试事件")
        win.dashboard.refresh()
        self.assertEqual(win.dashboard.events.count(), 1)
        self.assertIn("测试事件", win.dashboard.events.item(0).text())

    def test_notify_page_channel_switch_deferred_delete_and_save(self):
        from PySide6.QtCore import QCoreApplication, QEvent

        win = self._make_window()
        page = win.notify

        # 选中 apprise 并填写多条 URL
        page.channel_list.setCurrentRow(0)
        page.editors["_enabled"].setChecked(True)
        page.editors["urls"].setPlainText("ntfy://topic-a\njson://example.test/hook")

        # 切换到 wecom 并强制派发 DeferredDelete，确认旧控件销毁不导致崩溃
        page.channel_list.setCurrentRow(1)
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        self.app.processEvents()
        page.editors["_enabled"].setChecked(True)
        page.editors["webhook"].setText("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=demo")

        # 切换到 smtp 并修改端口为 587
        smtp_row = list(page._drafts).index("smtp")
        page.channel_list.setCurrentRow(smtp_row)
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        self.app.processEvents()
        page.editors["port"].setText("587")

        # 保存全部渠道配置（应无 RuntimeError 且草稿完整保留）
        with patch.object(secrets, "available", return_value=False):
            self.assertTrue(page._save_all())

        saved = tomllib.loads(self.cfg_path.read_text(encoding="utf-8"))
        self.assertIn("apprise", saved["push"]["channels"])
        self.assertIn("wecom", saved["push"]["channels"])
        self.assertEqual(saved["push"]["apprise"]["urls"], ["ntfy://topic-a", "json://example.test/hook"])
        self.assertEqual(saved["push"]["smtp"]["port"], 587)

    def test_power_page_safety_fields_and_cross_page_ui_sync(self):
        win = self._make_window()
        power = win.power
        settings = win.settings

        # 验证 PR #1 安全关机字段双向保存
        power.shutdown_enable.setChecked(True)
        power.cancel_on_recovery.setChecked(False)
        power.custom_cmd_edit.setText("echo shutdown {seconds}")
        power.cancel_cmd_edit.setText("echo cancel")
        with patch.object(secrets, "available", return_value=False):
            power._save()

        saved = tomllib.loads(self.cfg_path.read_text(encoding="utf-8"))
        self.assertTrue(saved["safety"]["auto_shutdown"])
        self.assertFalse(saved["safety"]["cancel_on_power_restored"])
        self.assertEqual(saved["safety"]["command"], "echo shutdown {seconds}")
        self.assertEqual(saved["safety"]["cancel_command"], "echo cancel")

        # 验证跨页托盘选项同步
        with patch.object(secrets, "available", return_value=False):
            power.close_to_tray_chk.setChecked(False)
        self.assertFalse(settings.close_to_tray_chk.isChecked())
        with patch.object(secrets, "available", return_value=False):
            settings.close_to_tray_chk.setChecked(True)
        self.assertTrue(power.close_to_tray_chk.isChecked())

    def test_settings_log_filter_and_ble_scan_table(self):
        win = self._make_window()
        settings = win.settings

        settings._append_log("[INFO] 正常启动")
        settings._append_log("[WARN] 监控连接超时")
        settings._append_log("[2026-12-02 23:00:00] ERROR 蓝牙握手失败")

        settings.level_box.setCurrentIndex(2)  # ERROR
        text = settings.log_view.toPlainText()
        self.assertIn("蓝牙握手失败", text)
        self.assertNotIn("监控连接超时", text)
        self.assertNotIn("正常启动", text)

        settings.level_box.setCurrentIndex(1)  # WARN
        text = settings.log_view.toPlainText()
        self.assertIn("监控连接超时", text)
        self.assertIn("蓝牙握手失败", text)

        # 验证 BLE 扫描结果载入表格并优先排布 EcoFlow 设备
        scan_file = self.base_dir / "state" / "ble_scan.json"
        scan_file.parent.mkdir(parents=True, exist_ok=True)
        scan_file.write_text(
            json.dumps(
                [
                    {"name": "OtherDev", "address": "11:22:33:44:55:66", "rssi": -40},
                    {"name": "EF-R3-DEMO", "address": "AA:BB:CC:DD:EE:FF", "rssi": -65},
                ],
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )
        settings._load_ble_scan(0)
        self.assertEqual(settings.ble_table.rowCount(), 2)
        self.assertEqual(settings.ble_table.item(0, 0).text(), "EF-R3-DEMO")
        self.assertEqual(settings.ble_table.item(0, 3).text(), "EcoFlow")

    def test_config_store_detects_plaintext_apprise_list_and_skips_plaintext_backup(self):
        from app.core.config_store import ConfigStore

        self.cfg_path.write_text(
            '[push.apprise]\nurls = ["tgram://bot_token/chat_id"]\n',
            encoding="utf-8",
        )
        store = ConfigStore(self.cfg_path)
        data = store.load()
        with patch.object(secrets, "available", return_value=True), patch.object(
            secrets,
            "protect",
            side_effect=lambda value, strict=False: f"dpapi:{value}" if value and not value.startswith("dpapi:") else value,
        ):
            store.save(data, backup=True)

        written = tomllib.loads(self.cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(written["push"]["apprise"]["urls"], ["dpapi:tgram://bot_token/chat_id"])
        self.assertEqual(list(self.base_dir.glob("config.toml.*.bak")), [])


class TestCliCommands(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory(prefix="river3-cli-")
        self.base_dir = Path(self.tmpdir.name)
        self.cfg_path = self.base_dir / "config.toml"
        self.cfg_path.write_text(
            '[ecoflow]\nsource = "local"\n[monitor]\nlog_file = "logs/monitor.log"\n',
            encoding="utf-8",
        )

    def tearDown(self):
        self.tmpdir.cleanup()

    def test_cli_selftest(self):
        code = run_cli(["--config", str(self.cfg_path), "selftest"])
        self.assertEqual(code, 0)

    def test_cli_doctor_and_fix(self):
        async def _fake_find_address(*_args, **_kwargs):
            return None

        with patch("ecoflow.doctor.find_address", side_effect=_fake_find_address), patch(
            "ecoflow.doctor._task_state", return_value="MISSING"
        ):
            code = run_cli(["--config", str(self.cfg_path), "doctor", "--no-notify"])
            self.assertIn(code, (0, 1))
            code_fix = run_cli(["--config", str(self.cfg_path), "doctor", "--fix", "--no-notify"])
            self.assertIn(code_fix, (0, 1))

    def test_cli_probe_trailing_config(self):
        code = run_cli(["probe", "--no-notify", "--config", str(self.cfg_path)])
        self.assertIn(code, (0, 1, 2))


if __name__ == "__main__":
    unittest.main()
