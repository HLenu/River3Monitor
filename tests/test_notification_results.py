import copy
import io
import json
import sys
import types
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class NotificationResultsTests(unittest.TestCase):
    def config(self, channels=None):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["push"]["channels"] = channels or ["webhook"]
        for channel in ("wecom", "dingtalk", "feishu"):
            data["push"][channel]["webhook"] = "https://test.invalid/send"
        data["push"]["serverchan"]["sendkey"] = "dummy-key"
        data["push"]["pushplus"]["token"] = "dummy-token"
        data["push"]["bark"]["key"] = "dummy-key"
        data["push"]["ntfy"]["topic"] = "dummy-topic"
        data["push"]["telegram"].update(bot_token="dummy-token", chat_id="dummy-chat")
        data["push"]["webhook"]["url"] = "https://test.invalid/send"
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def response(self, body, status=200):
        response = Mock(status=status)
        response.read.return_value = body.encode()
        response.__enter__ = Mock(return_value=response)
        response.__exit__ = Mock(return_value=False)
        return response

    def send(self, body, channel="webhook", status=200):
        pusher = monitor.Pusher(self.config([channel]), Mock())
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response(body, status)):
            return pusher._send_one(channel, monitor.Notice("outage", "test", "dummy"))

    def test_200_empty_webhook_is_received(self):
        for body in ("", " \n"):
            ok, info = self.send(body)
            self.assertTrue(ok)
            self.assertIn("ACCEPTED", info)
            self.assertIn("业务结果未确认", info)

    def test_200_normal_json_webhook_is_received_without_required_schema(self):
        for body in ({}, {"received": True}, {"code": 200}, {"ok": True}, {"success": True}, {"errcode": 0}):
            with self.subTest(body=body):
                ok, info = self.send(json.dumps(body))
                self.assertTrue(ok)
                self.assertIn("ACCEPTED", info)

    def test_200_business_failure_is_rejected(self):
        for body in ({"errcode": 40001, "errmsg": "denied"}, {"code": 500}, {"ok": False},
                     {"success": False}, {"error": "denied"}, {"errno": 1}, {"status": "failed"}):
            with self.subTest(body=body):
                ok, info = self.send(json.dumps(body))
                self.assertFalse(ok)
                self.assertIn("REJECTED", info)

    def test_non_json_and_abnormal_webhook_are_unknown(self):
        for body in ("not json", "<html>ok</html>", "[]", "null", "true", '{"code":true}',
                     '{"code":"opaque"}', '{"code":NaN}', '{"extra":Infinity}', '{"ok":"true"}'):
            with self.subTest(body=body):
                ok, info = self.send(body)
                self.assertFalse(ok)
                self.assertIn("UNKNOWN", info)

    def test_500_is_rejected_for_both_http_helpers(self):
        for helper in (monitor.http_post_json, monitor.http_post_form):
            error = urllib.error.HTTPError("https://test.invalid/send", 500, "failed", {}, io.BytesIO(b"dummy-secret"))
            with self.subTest(helper=helper.__name__), patch.object(monitor.urllib.request, "urlopen", side_effect=error):
                ok, info = helper("https://test.invalid/send", {})
                self.assertFalse(ok)
                self.assertEqual(info, "REJECTED: HTTP 500")
                self.assertNotIn("dummy-secret", info)
                self.assertTrue(error.fp.closed)

    def test_timeout_is_unknown_for_both_http_helpers(self):
        for helper in (monitor.http_post_json, monitor.http_post_form):
            with self.subTest(helper=helper.__name__), patch.object(monitor.urllib.request, "urlopen", side_effect=TimeoutError("dummy-secret")):
                ok, info = helper("https://test.invalid/send", {})
                self.assertFalse(ok)
                self.assertIn("UNKNOWN", info)
                self.assertIn("TimeoutError", info)
                self.assertNotIn("dummy-secret", info)

    def test_helpers_preserve_complete_response_for_validation(self):
        body = json.dumps({"detail": "x" * 500, "errcode": 40001})
        for helper in (monitor.http_post_json, monitor.http_post_form):
            with self.subTest(helper=helper.__name__), patch.object(monitor.urllib.request, "urlopen", return_value=self.response(body)):
                self.assertEqual(helper("https://test.invalid/send", {}), (True, body))
        self.assertFalse(self.send(body)[0])

    def test_unexpected_http_status_is_not_success(self):
        ok, info = self.send("{}", status=302)
        self.assertFalse(ok)
        self.assertEqual(info, "REJECTED: HTTP 302")

    def test_successful_supported_channels_validate_their_own_receipts(self):
        responses = {"wecom": {"errcode": 0}, "dingtalk": {"errcode": 0},
                     "feishu": {"code": 0, "StatusCode": 0}, "serverchan": {"code": 0, "data": {"errno": 0}},
                     "pushplus": {"code": 200}, "bark": {"code": 200},
                     "telegram": {"ok": True, "result": {"message_id": 123}},
                     "ntfy": {"id": "dummy-id", "event": "message", "topic": "dummy-topic"}}
        for channel, body in responses.items():
            with self.subTest(channel=channel):
                ok, info = self.send(json.dumps(body), channel)
                self.assertTrue(ok)
                self.assertIn("ACCEPTED", info)
                self.assertIn("最终送达未确认", info)

    def test_legacy_feishu_receipt_is_supported(self):
        self.assertTrue(self.send('{"StatusCode":0,"StatusMessage":"success"}', "feishu")[0])

    def test_rejected_supported_channels_are_not_success(self):
        responses = {"wecom": {"errcode": 40001}, "dingtalk": {"errcode": 300001},
                     "feishu": {"code": 9499}, "serverchan": {"code": 40001},
                     "pushplus": {"code": 905}, "bark": {"code": 400},
                     "telegram": {"ok": False, "error_code": 400}, "ntfy": {"error": "denied"}}
        for channel, body in responses.items():
            with self.subTest(channel=channel):
                ok, info = self.send(json.dumps(body), channel)
                self.assertFalse(ok)
                self.assertIn("REJECTED", info)

    def test_known_channels_do_not_accept_empty_or_incomplete_receipts(self):
        for channel in ("wecom", "dingtalk", "feishu", "serverchan", "pushplus", "bark", "telegram", "ntfy"):
            for body in ("", "{}", "not json", '{"code":true}', '{"errcode":"0"}'):
                with self.subTest(channel=channel, body=body):
                    ok, info = self.send(body, channel)
                    self.assertFalse(ok)
                    self.assertIn("UNKNOWN", info)

    def test_explicit_rejection_takes_priority_over_success_fields(self):
        for channel, body in (("webhook", {"code": 200, "ok": False}),
                              ("feishu", {"code": 0, "StatusCode": 1}),
                              ("serverchan", {"code": 0, "data": {"errno": 1}}),
                              ("pushplus", {"code": 200, "error": "denied"})):
            with self.subTest(channel=channel):
                ok, info = self.send(json.dumps(body), channel)
                self.assertFalse(ok)
                self.assertIn("REJECTED", info)

    def test_pusher_preserves_dict_interface_and_reports_received(self):
        logger = Mock()
        pusher = monitor.Pusher(self.config(["pushplus"]), logger)
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response('{"code":200}')):
            result = pusher.send(monitor.Notice("outage", "test", "dummy"))
        self.assertEqual(result, {"pushplus": "ok"})
        line = logger.call_args.args[0]
        self.assertIn("已接收", line)
        self.assertNotIn("成功", line)
        self.assertIn("最终送达未确认", line)

    def test_unknown_and_rejected_results_propagate_and_do_not_log_success(self):
        for body, state in (("not json", "UNKNOWN"), ('{"ok":false}', "REJECTED")):
            with self.subTest(state=state):
                logger = Mock()
                pusher = monitor.Pusher(self.config(), logger)
                with patch.object(monitor.urllib.request, "urlopen", return_value=self.response(body)):
                    result = pusher.send(monitor.Notice("outage", "test", "dummy"))
                self.assertIn(state, result["webhook"])
                self.assertNotEqual(result["webhook"], "ok")
                self.assertNotIn("成功", logger.call_args.args[0])
                self.assertEqual(logger.call_args.args[1], "WARN")

    def test_console_and_windows_toast_interfaces_are_unchanged(self):
        pusher = monitor.Pusher(self.config(["console", "windows_toast"]), Mock())
        with patch.object(monitor, "windows_toast", return_value=(True, "ok")) as toast:
            self.assertEqual(pusher.send(monitor.Notice("outage", "test", "dummy")), {"console": "ok", "windows_toast": "ok"})
        toast.assert_called_once_with("test", "dummy")

    def test_smtp_acceptance_does_not_claim_final_delivery(self):
        cfg = self.config(["smtp"])
        cfg.data["push"]["smtp"].update(host="test.invalid", to="dummy@example.invalid")
        server = Mock()
        server.__enter__ = Mock(return_value=server)
        server.__exit__ = Mock(return_value=False)
        server.send_message.return_value = {}
        logger = Mock()
        with patch("smtplib.SMTP_SSL", return_value=server):
            result = monitor.Pusher(cfg, logger).send(monitor.Notice("outage", "test", "dummy"))
        self.assertEqual(result, {"smtp": "ok"})
        self.assertIn("最终送达未确认", logger.call_args.args[0])

    def test_smtp_partial_rejection_is_not_success(self):
        cfg = self.config(["smtp"])
        cfg.data["push"]["smtp"].update(host="test.invalid", to="dummy@example.invalid,other@example.invalid")
        server = Mock()
        server.__enter__ = Mock(return_value=server)
        server.__exit__ = Mock(return_value=False)
        server.send_message.return_value = {"other@example.invalid": (550, b"denied")}
        with patch("smtplib.SMTP_SSL", return_value=server):
            ok, info = monitor.Pusher(cfg, Mock())._send_one("smtp", monitor.Notice("outage", "test", "dummy"))
        self.assertFalse(ok)
        self.assertIn("REJECTED", info)

    def test_failed_channel_does_not_block_other_channels(self):
        pusher = monitor.Pusher(self.config(["webhook", "console"]), Mock())
        with patch.object(monitor.urllib.request, "urlopen", side_effect=TimeoutError()):
            result = pusher.send(monitor.Notice("outage", "test", "dummy"))
        self.assertIn("UNKNOWN", result["webhook"])
        self.assertEqual(result["console"], "ok")

    def test_test_notify_command_counts_unknown_as_unconfirmed(self):
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response("not json")):
            self.assertEqual(monitor.cmd_test_notify(self.config(), Mock(), types.SimpleNamespace()), 1)


if __name__ == "__main__":
    unittest.main()
