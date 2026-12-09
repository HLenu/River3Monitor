"""V2 CLI 入口与 GUI 无头环境回归测试。"""

import json
import os
import tempfile
import time
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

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
        self.addCleanup(self.tmpdir.cleanup)
        self.base_dir = Path(self.tmpdir.name)
        self.cfg_path = self.base_dir / "config.toml"

    def tearDown(self):
        self.app.processEvents()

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

    def test_theme_switch_is_synchronous_in_both_directions(self):
        from PySide6.QtCore import QAbstractAnimation
        from qfluentwidgets import Theme, qconfig

        self.cfg_path.write_text('[ui]\ntheme = "dark"\n', encoding="utf-8")
        win = self._make_window()
        win.show()
        win.switchTo(win.settings)
        win.settings.stacked.setCurrentWidget(win.settings.tab_ui)
        self.app.processEvents()
        combo = win.settings.theme_box
        self.assertEqual(qconfig.theme, Theme.DARK)
        for index, theme in ((1, Theme.LIGHT), (2, Theme.DARK)):
            with self.subTest(theme=theme):
                before = [widget.styleSheet() for widget in (
                    win.titleBar, win.navigationInterface.panel, combo
                )]
                combo.setCurrentIndex(index)
                self.assertEqual(qconfig.theme, theme)
                self.assertEqual(win.backgroundColor, win._normalBackgroundColor())
                self.assertEqual(win.backgroundColorAni.state(), QAbstractAnimation.State.Stopped)
                for widget, old_style in zip((win.titleBar, win.navigationInterface.panel, combo), before):
                    self.assertNotEqual(widget.styleSheet(), old_style)

    def test_auto_theme_updates_on_system_color_scheme_signal(self):
        from PySide6.QtCore import QAbstractAnimation, Qt
        from qfluentwidgets import Theme, qconfig

        self.cfg_path.write_text('[ui]\ntheme = "dark"\n', encoding="utf-8")
        with patch("darkdetect.theme", return_value="Dark") as system_theme:
            win = self._make_window()
            win.show()
            win.settings.theme_box.setCurrentIndex(0)
            self.assertEqual(qconfig.theme, Theme.DARK)
            old_style = win.titleBar.styleSheet()
            system_theme.return_value = "Light"
            self.app.styleHints().colorSchemeChanged.emit(Qt.ColorScheme.Light)
            self.assertEqual(qconfig.themeMode.value, Theme.AUTO)
            self.assertEqual(qconfig.theme, Theme.LIGHT)
            self.assertEqual(win.backgroundColor, win._normalBackgroundColor())
            self.assertEqual(win.backgroundColorAni.state(), QAbstractAnimation.State.Stopped)
            self.assertNotEqual(win.titleBar.styleSheet(), old_style)

    def test_exit_disconnects_system_color_scheme_signal(self):
        from PySide6.QtCore import Qt
        from app.window import MainWindow

        original = MainWindow._on_system_color_scheme_changed
        calls = Mock(wraps=original)

        def observe(window):
            calls(window)

        with patch.object(MainWindow, "_on_system_color_scheme_changed", observe):
            win = self._make_window()
            win.show()
            signal = self.app.styleHints().colorSchemeChanged
            win._tray_tip_shown = True
            win.close()
            self.assertFalse(win._closing)
            signal.emit(Qt.ColorScheme.Dark)
            calls.assert_called_once_with(win)

            win._exit_app()
            self.assertTrue(win._closing)
            signal.emit(Qt.ColorScheme.Light)
            calls.assert_called_once_with(win)

    def test_dashboard_refresh_updates_live_and_offline_readings_without_timer(self):
        from PySide6.QtWidgets import QSizePolicy
        from app.pages.dashboard import MUTED, RED, TEXT

        win = self._make_window()
        win.show()
        page = win.dashboard
        page.timer.stop()
        status = win.ctx.status
        status.background_active = True
        status.source = "App MQTT"
        status.grid_ok = True
        status.offline = False
        stamp = int(time.time()) - 12
        status.sample_ts = stamp
        clock = time.strftime("%H:%M:%S", time.localtime(stamp))

        page.refresh()
        self.assertEqual(page.grid.text(), "●  市电正常")
        self.assertEqual(page.mode.text(), "●  监控运行中")
        self.assertEqual(page.mode.styleSheet(), f"color: {TEXT}")
        self.assertEqual(page.source.text(), "后台监控 · App MQTT")
        self.assertEqual(page.source.toolTip(), page.source.text())
        self.assertEqual(page.source.font().pixelSize(), 12)
        self.assertEqual(page.source.styleSheet(), f"color: {MUTED}")
        self.assertEqual(page.source.sizePolicy().horizontalPolicy(), QSizePolicy.Policy.Ignored)
        self.assertEqual(page.sample.text(), f"最后采样  {clock}")
        self.assertRegex(page.age.text(), r"^\d+ 秒前采样$")
        self.assertEqual(page.age.styleSheet(), f"color: {TEXT}")
        self.assertTrue(page.trend_notice.isHidden())

        status.offline = True
        win._apply_history([{"ts": stamp + 1, "in_w": 12, "out_w": 8}], {})
        page.refresh()
        self.assertEqual(page.grid.text(), "未知")
        self.assertEqual(page.mode.text(), "●  监控运行中")
        self.assertEqual(page.source.text(), "后台监控 · App MQTT")
        self.assertEqual(page.sample.text(), f"最后采样  {clock}")
        self.assertEqual(page.age.text(), "●  设备已掉线")
        self.assertEqual(page.age.styleSheet(), f"color: {RED}")
        self.assertTrue(page.trend_notice.isVisible())
        self.assertEqual(page.trend_notice.text(), f"历史数据 · 最后采样 {clock}")

        status.sample_ts = None
        win._apply_history([], {})
        page.refresh()
        self.assertEqual(page.sample.text(), "最后采样  未知")
        self.assertEqual(page.trend_notice.text(), "历史数据 · 最后采样 未知")
        win._apply_history([{"ts": stamp + 90}, {"ts": stamp}], {})
        self.assertEqual(page.trend_notice.text(), f"历史数据 · 最后采样 {clock}")

        status.background_active = False
        status.source = ""
        with patch.object(win.ctx, "monitor_running", return_value=True):
            page.refresh()
            self.assertEqual(page.source.text(), "独立监控")
        status.offline = False
        page.refresh()
        self.assertEqual(page.mode.text(), "监控未运行")
        self.assertEqual(page.source.text(), "监控来源 · 未知")
        self.assertEqual(page.age.text(), "数据时效未知")
        self.assertEqual(page.age.styleSheet(), f"color: {MUTED}")
        self.assertTrue(page.trend_notice.isHidden())

    def test_tray_and_dashboard_share_shutdown_cancellation_state(self):
        from PySide6.QtCore import QEventLoop, QTimer
        from ecoflow.service import safety

        self.cfg_path.write_text('[safety]\ncancel_command = "qa-cancel"\n', encoding="utf-8")
        run = Mock(side_effect=[
            SimpleNamespace(returncode=1, stdout="", stderr="mock failure"),
            SimpleNamespace(returncode=0, stdout="", stderr=""),
        ])
        # Keep the mock installed until window cleanup has joined every worker.
        self.enterContext(patch.object(safety, "subprocess", SimpleNamespace(run=run)))
        win = self._make_window()
        win.show()
        win.ctx.status.offline = True
        win.ctx.status.grid = "通信超时 (设备离线)"
        win._sync_status()
        normal = win.tray_icon.toolTip()
        self.assertIn("通信超时 (设备离线)", normal)
        cfg = win.ctx.store.load_object()
        safety._save_lease(cfg, time.time() + 60, "qa-simulated", "qa-cancel", 60)
        win.dashboard._tick()
        deadline = win.ctx.shutdown_deadline
        self.assertIsNotNone(deadline)
        countdown = "即将关机\n" + normal
        self.assertEqual(win.tray_icon.toolTip(), countdown)
        self.assertTrue(win.dashboard.alert.isVisible())

        # Observe state in the toast callback itself, with both periodic timers stopped.
        win.dashboard.timer.stop()
        win.ctx._poll_timer.stop()
        observations = []
        win.ctx.toast.connect(lambda level, message: observations.append(
            (level, message, win.ctx.shutdown_deadline, win.dashboard.alert.isVisible(),
             win.tray_icon.toolTip(), safety._lease_path(cfg).exists())
        ))
        loop = QEventLoop()
        timeout = QTimer()
        timeout.setSingleShot(True)
        timeout.timeout.connect(loop.quit)
        win.ctx.toast.connect(loop.quit)
        for expected_count in (1, 2):
            timeout.start(3000)
            win.dashboard.cancel.click()
            loop.exec()
            timeout.stop()
            self.assertEqual(len(observations), expected_count)
        self.assertEqual([call.args for call in run.call_args_list], [("qa-cancel",), ("qa-cancel",)])

        level, message, *state = observations[0]
        self.assertEqual(level, "error")
        self.assertIn("取消关机失败", message)
        self.assertEqual(state, [deadline, True, countdown, True])
        self.assertEqual(observations[1], ("success", "已取消关机", None, False, normal, False))

    def test_tray_shutdown_deadline_expires_while_window_is_hidden(self):
        from PySide6.QtTest import QSignalSpy
        from ecoflow.service import safety

        win = self._make_window()
        win.show()
        normal = win.tray_icon.toolTip()
        cfg = win.ctx.store.load_object()
        safety._save_lease(cfg, time.time() + 0.5, "qa-simulated", "qa-cancel", 60)
        win.ctx.refresh_shutdown_deadline()
        self.assertEqual(win.tray_icon.toolTip(), "即将关机\n" + normal)
        win._tray_tip_shown = True
        win.close()
        self.assertFalse(win.isVisible())
        self.assertFalse(win.dashboard.timer.isActive())
        # Prove expiry uses its own deadline even between background polls.
        win.ctx._poll_timer.stop()
        expiry = QSignalSpy(win.ctx.shutdownDeadlineChanged)
        self.assertTrue(expiry.wait(2000))
        self.assertIsNone(win.ctx.shutdown_deadline)
        self.assertEqual(win.tray_icon.toolTip(), normal)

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
