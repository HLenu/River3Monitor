"""V2 监控服务协调层与观察者模式测试。"""

import html
import ssl
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, Mock, patch

from ecoflow import cli
from ecoflow.notify import channels
from ecoflow.notify.apprise_adapter import AppriseNotifier
from ecoflow.service import task_scheduler
from ecoflow.storage import history
from ecoflow.models import LiveSnapshot, Metrics, Notice
from ecoflow.service.monitor import MonitorService
from ecoflow.state_machine import MonitorMachine
from ecoflow.storage.config import Config
from ecoflow.web.server import StatusBus, render_page, start_server


class TestMonitorService(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory()
        self.base_dir = Path(self.tmpdir.name)
        cfg_file = self.base_dir / "config.toml"
        cfg_file.write_text('["ecoflow"]\nsource = "heartbeat"\n["heartbeat"]\nenabled = true\n', encoding="utf-8")
        self.cfg = Config.load(cfg_file)

    def tearDown(self):
        self.tmpdir.cleanup()

    def test_observer_pattern(self):
        received_snapshots: list[LiveSnapshot] = []

        service = MonitorService(self.cfg, log_fn=lambda msg, lvl="INFO": None)
        service.add_observer(lambda snap: received_snapshots.append(snap))

        test_snap = LiveSnapshot(
            ts=1700000000.0,
            device="睿3",
            source="heartbeat",
            grid=True,
            grid_text="市电正常",
            soc=98.0,
            in_w=60.0,
            out_w=40.0,
            remain_min=200.0,
            remain_text="3h20m",
        )
        service._notify_observers(test_snap)

        self.assertEqual(len(received_snapshots), 1)
        snap = received_snapshots[0]
        self.assertEqual(snap.soc, 98.0)
        self.assertIs(snap.grid, True)
        self.assertEqual(snap.in_w, 60.0)

    def test_status_bus(self):
        bus = StatusBus(self.cfg)
        sm = MonitorMachine()
        sm.grid_on = True
        metrics = Metrics(soc=95, out_w=45.0, ac_in_w=55.0)

        bus.update(sm, metrics, "heartbeat", "睿3")
        with bus.lock:
            data = dict(bus.data)
        self.assertEqual(data["device"], "睿3")
        self.assertEqual(data["soc"], 95)

    def test_status_bus_offline_keeps_history(self):
        bus = StatusBus(self.cfg)
        metrics = Metrics(soc=95, out_w=45.0)
        machine = SimpleNamespace(grid_on=True)
        bus.update(machine, metrics, "ble", "睿3")
        online_history = bus.snapshot()["history"]
        for sample, offline in ((None, False), (metrics, True)):
            with self.subTest(offline=offline):
                bus.update(machine, sample, "ble", "睿3", offline=offline)
                data = bus.snapshot()
                self.assertEqual(data["grid_text"], "通信中断")
                for field in ("grid", "soc", "out_w", "in_w", "remain_min", "temp"):
                    self.assertIsNone(data[field])
                self.assertEqual(data["history"], online_history)
                self.assertTrue(data["updated"])

    def test_web_exact_token_and_history_cache(self):
        self.cfg.data["web"] = {"token": "abc", "port": 0}
        logs = Mock()
        bus = StatusBus(self.cfg)
        bus.update(None, None, "ble", "<device>")
        server = start_server(bus, self.cfg, log_fn=logs)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.assertEqual(server.server_address[0], "127.0.0.1")
        self.assertNotIn("abc", str(logs.call_args))

        def get(path, headers=None):
            conn = HTTPConnection("127.0.0.1", server.server_port, timeout=2)
            try:
                conn.request("GET", path, headers=headers or {})
                response = conn.getresponse()
                self.assertIsNone(response.getheader("Access-Control-Allow-Origin"))
                return response.status, response.read().decode()
            finally:
                conn.close()

        with patch.object(history, "series", wraps=history.series) as series:
            self.assertEqual(get("/?not_t=abc")[0], 403)
            self.assertEqual(get("/?t=abc123")[0], 403)
            self.assertEqual(get("/", {"Authorization": "Bearer abc123"})[0], 403)
            status, page = get("/?t=abc")
            self.assertEqual(status, 200)
            self.assertIn("&lt;device&gt;", page)
            self.assertEqual(get("/api/status", {"Authorization": "Bearer abc"})[0], 200)
            self.assertEqual(get("/api/status", {"X-Access-Token": "abc"})[0], 200)
            self.assertEqual(series.call_count, 1)
            history.append_sample(self.base_dir, self.cfg, "device", "ble", True, 80, 20, 30, 10, 24)
            self.assertEqual(get("/api/status?t=abc")[0], 200)
            self.assertEqual(series.call_count, 2)

    def test_web_page_escapes_html_and_script_data(self):
        value = '<tag title="quoted">&'
        page = render_page(dict.fromkeys(("device", "source", "grid_text", "updated"), value),
                           {"points": [{"grid": "</script>\u2028\u2029"}]})
        self.assertEqual(page.count(html.escape(value, quote=True)), 4)
        self.assertIn(r"<\/script>\u2028\u2029", page)
        self.assertEqual(page.count("</script>"), 1)

    def test_native_task_scheduler_query(self):
        for status in ("Running", "Ready", "Disabled", "Queued", "MISSING", "ERROR: access denied"):
            with self.subTest(status=status), patch.object(task_scheduler, "get_status", return_value=status):
                self.assertEqual(task_scheduler.is_installed(), status in ("Running", "Ready", "Disabled", "Queued"))

    def test_task_scheduler_initializes_and_releases_worker_com(self):
        fake_com = Mock(COINIT_APARTMENTTHREADED=2)
        service = Mock()
        service.GetFolder.return_value.GetTask.return_value.State = task_scheduler.TASK_STATE_READY
        with patch.dict("sys.modules", {"pythoncom": fake_com}), \
                patch.object(task_scheduler.sys, "platform", "win32"), \
                patch.object(task_scheduler, "_get_service", return_value=service), \
                ThreadPoolExecutor(max_workers=1) as worker:
            self.assertEqual(worker.submit(task_scheduler.get_status).result(timeout=2), "Ready")
        fake_com.CoInitializeEx.assert_called_once_with(2)
        fake_com.CoUninitialize.assert_called_once_with()

    def test_native_windows_toast_dispatch(self):
        with patch.object(channels, "windows_toast", return_value=(True, "ok")) as toast:
            pusher = channels.Pusher(self.cfg, Mock())
            notice = Notice("test", "测试单元测试", "验证 WinRT 通知派发")
            self.assertEqual(pusher._send_one("windows_toast", notice), (True, "ok"))
        toast.assert_called_once_with(notice.title, notice.body)

    def test_smtp_tls_requires_certificate_and_hostname_verification(self):
        smtp_cfg = {"host": "smtp.example.test", "from": "sender@example.test", "to": "to@example.test"}
        pusher = channels.Pusher(Config({"push": {"smtp": smtp_cfg}}, self.base_dir), Mock())
        client = MagicMock()
        client.send_message.return_value = {}
        with patch.object(channels.smtplib, "SMTP_SSL", return_value=client) as smtp_ssl, \
                patch.object(channels.smtplib, "SMTP", return_value=client) as smtp:
            for security in ("ssl", "starttls"):
                with self.subTest(security=security):
                    smtp_cfg["security"] = security
                    self.assertTrue(pusher._send_smtp("subject", "body")[0])
                    call = smtp_ssl.call_args if security == "ssl" else client.starttls.call_args
                    ctx = call.kwargs["context"]
                    self.assertIsInstance(ctx, ssl.SSLContext)
                    self.assertEqual(ctx.verify_mode, ssl.CERT_REQUIRED)
                    self.assertTrue(ctx.check_hostname)

            for security in ("SSL", "", "unsupported"):
                with self.subTest(security=security):
                    smtp_cfg["security"] = security
                    self.assertEqual(pusher._send_smtp("subject", "body"),
                                     (False, f"REJECTED: 不支持的 SMTP security 模式 {security!r}"))
        smtp.assert_called_once()
        smtp_ssl.assert_called_once()

    def test_http_notification_response_reads_are_bounded(self):
        response = MagicMock(status=200)
        response.__enter__.return_value = response
        response.read.return_value = b"ok"
        with patch.object(channels.urllib.request, "urlopen", return_value=response):
            for post in (channels.http_post_json, channels.http_post_form):
                with self.subTest(post=post.__name__):
                    self.assertEqual(post("https://example.test/hook", {}), (True, "ok"))
                    response.read.assert_called_with(262144)

    def test_apprise_rejection_redacts_url_and_exception(self):
        url = "json+https://user:secret@example.test"
        client = Mock()
        client.add.side_effect = ValueError(f"invalid target {url}")
        apprise = SimpleNamespace(Apprise=Mock(return_value=client))
        with patch.dict("sys.modules", {"apprise": apprise}), self.assertLogs("ecoflow.notify.apprise", "WARNING") as logs:
            self.assertFalse(AppriseNotifier().add(url))
        self.assertIn("json+https://***", logs.output[0])
        self.assertNotIn("secret", logs.output[0])

    def test_cli_encrypt_config_leaves_no_plaintext_backup(self):
        path = self.base_dir / "config.toml"
        path.write_text('[web]\ntoken = "token-text"\n', encoding="utf-8")
        with patch.object(cli.secrets, "available", return_value=True), \
                patch.object(cli.secrets, "protect", side_effect=lambda value, strict: f"dpapi:{value}" if value else value), \
                patch.object(cli, "Logger"):
            self.assertEqual(cli.main(["encrypt-config", "-c", str(path)]), 0)
        self.assertIn('token = "dpapi:token-text"', path.read_text(encoding="utf-8"))
        self.assertFalse(path.with_suffix(".toml.bak").exists())

    def test_cli_test_notify_wecom(self):
        path = self.base_dir / "config.toml"
        path.write_text('[push.wecom]\nwebhook = "https://example.test/hook"\n', encoding="utf-8")
        responses = [(True, '{"errcode": 0}'), (False, "REJECTED: HTTP 400")]
        with patch.object(channels, "http_post_json", side_effect=responses) as post, patch.object(cli, "Logger"):
            for expected in (0, 1):
                self.assertEqual(cli.main(["test-notify", "--channel", "wecom", "-c", str(path)]), expected)
        self.assertEqual(post.call_count, 2)
        self.assertEqual(post.call_args.args[0], "https://example.test/hook")

    def test_cli_ble_commands_pass_decoder_and_logger(self):
        path = self.base_dir / "config.toml"
        path.write_text(
            '[ecoflow]\nsource = "ble"\ndevice_sn = "SN"\n[ble]\naddress = "ADDR"\nuser_id = "42"\n',
            encoding="utf-8",
        )
        source = Mock(telemetry={"soc": 82})
        source.read.side_effect = [{}, {"soc": 82}]
        with patch.object(cli, "Logger") as logger, patch.object(cli, "BleSource", return_value=source) as ble, \
                patch.object(cli, "resolve_user_id", return_value="resolved") as resolve, \
                patch.object(cli, "local_power_status"), patch.object(cli, "local_battery_devices", return_value=[]), \
                patch.object(cli, "load_fieldmap") as fieldmap, patch.object(cli, "ProtoDecoder") as decoder:
            self.assertEqual(cli.main(["probe", "--no-notify", "-c", str(path)]), 0)
            self.assertEqual(resolve.call_args.args, ("42",))
            self.assertEqual(resolve.call_args.kwargs["cache_path"], self.base_dir / "state/ble_user_id.txt")
            self.assertEqual(cli.main(["ble-read", "--address", "ADDR", "--seconds", "0", "-c", str(path)]), 0)
        self.assertEqual(ble.call_count, 2)
        self.assertEqual(fieldmap.call_count, 2)
        for call in ble.call_args_list:
            self.assertEqual(call.args, ("ADDR", "SN", "resolved"))
            self.assertIs(call.kwargs["decoder"], decoder.return_value)
            self.assertIs(call.kwargs["log_fn"], logger.return_value)


if __name__ == "__main__":
    unittest.main()
