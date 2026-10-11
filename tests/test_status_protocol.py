import contextlib
import dataclasses
import io
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
from app.core import status as ui
import test_fresh_confirmation as confirmation


class StatusProtocolTests(unittest.TestCase):
    def frame(self, **changes):
        data = dict(type="river3_status", version=1, ts=1000, source="ble", grid="online",
                    fresh=True, soc=95, out_w=100, in_w=0)
        data.update(changes)
        return json.dumps(data)

    def test_producer_has_exact_minimal_schema_and_no_history(self):
        metrics = monitor.Metrics(soc=95, out_w=100, ac_in_w=0, in_sum_w=200, remain_min=60,
                                  raw={"history": [1, 2], "secret": "not-for-output"})
        data = json.loads(monitor.status_line(metrics, True, ts=1000, source="ble", fresh=True))
        self.assertEqual(data, json.loads(self.frame()))

    def test_producer_rejects_nonstandard_json_numbers(self):
        for value in (float("nan"), float("inf")):
            with self.subTest(value=value), self.assertRaises(ValueError):
                monitor.status_line(monitor.Metrics(soc=value), True, ts=1000, source="ble", fresh=True)

    def test_producer_maps_source_names_to_approved_values(self):
        for source, expected in (("ble", "ble"), ("app", "cloud"), ("public", "cloud"),
                                 ("local", "local"), ("heartbeat", "local")):
            with self.subTest(source=source):
                data = json.loads(monitor.status_line(None, monitor.GridState.UNKNOWN,
                                                     ts=1000, source=source, fresh=False))
                self.assertEqual(data["source"], expected)

    def test_producer_preserves_unknown_and_missing_numbers(self):
        data = json.loads(monitor.status_line(None, monitor.GridState.UNKNOWN,
                                             ts=1000, source="app", fresh=False))
        self.assertEqual(data["grid"], "unknown")
        self.assertIs(data["fresh"], False)
        for key in ("soc", "out_w", "in_w"):
            self.assertIsNone(data[key])

    def test_producer_does_not_replace_zero_with_other_power(self):
        metrics = monitor.Metrics(soc=0, out_w=0, ac_in_w=0, in_sum_w=200)
        data = json.loads(monitor.status_line(metrics, False, ts=1000, source="local", fresh=True))
        self.assertEqual((data["soc"], data["out_w"], data["in_w"]), (0, 0, 0))
        self.assertEqual(data["grid"], "offline")

    def test_producer_falls_back_to_total_input_only_if_ac_power_is_missing(self):
        metrics = monitor.Metrics(in_sum_w=200)
        data = json.loads(monitor.status_line(metrics, True, ts=1000, source="public", fresh=True))
        self.assertEqual(data["in_w"], 200)
        self.assertIsNone(data["out_w"])

    def test_protocol_output_is_plain_json_and_flushes(self):
        frame = self.frame()
        with patch("builtins.print") as output:
            monitor.emit_status_line(frame)
        output.assert_called_once_with(frame, flush=True)

    def test_protocol_output_failures_do_not_escape(self):
        for error in (BrokenPipeError("closed"), OSError("failure"), ValueError("closed")):
            with self.subTest(error=type(error).__name__), patch("builtins.print", side_effect=error):
                monitor.emit_status_line(self.frame())

    def test_gui_accepts_all_grid_values_and_updates_current_fields(self):
        for grid, text, online in (("online", "市电正常", True), ("offline", "停电中", False),
                                   ("unknown", "未知", None)):
            with self.subTest(grid=grid):
                status = ui.LiveStatus()
                self.assertTrue(ui.parse_line(status, self.frame(grid=grid)))
                self.assertEqual(status.grid, text)
                self.assertIs(status.grid_ok, online)
                self.assertEqual((status.soc, status.out_w, status.in_w), (95, 100, 0))
                self.assertEqual(status.source, "蓝牙直读")
                self.assertTrue(status.updated)

    def test_gui_accepts_missing_values_as_null_and_clears_old_numbers(self):
        status = ui.LiveStatus(soc=95, out_w=100, in_w=200)
        self.assertTrue(ui.parse_line(status, self.frame(grid="unknown", fresh=False, soc=None, out_w=None, in_w=None)))
        self.assertEqual(status.grid, "未知")
        self.assertEqual((status.soc, status.out_w, status.in_w), (None, None, None))

    def test_gui_rejects_invalid_envelopes_atomically(self):
        invalid = ["{", "{}", '["river3_status"]', self.frame(type="other"), self.frame(version=2),
                   self.frame(version=True), self.frame(source="usb"), self.frame(grid="ONLINE"),
                   self.frame(fresh=1), self.frame(ts="1000"), self.frame(ts=float("inf")),
                   self.frame(ts=-1), self.frame(ts=1e100), self.frame(soc=True), self.frame(soc=-1),
                   self.frame(soc=101), self.frame(soc="95"), self.frame(soc=float("nan")),
                   self.frame(out_w=-1), self.frame(in_w=float("inf")), self.frame(history=[1])]
        missing = json.loads(self.frame())
        del missing["in_w"]
        invalid.append(json.dumps(missing))
        for line in invalid:
            with self.subTest(line=line):
                status = ui.LiveStatus(soc=80, out_w=50, in_w=100, grid="市电正常", source="old")
                before = dataclasses.asdict(status)
                self.assertFalse(ui.parse_line(status, line))
                self.assertEqual(dataclasses.asdict(status), before)
                self.assertFalse(getattr(status, "_json_status_active", False))

    def test_gui_prefers_json_over_legacy_state_and_numeric_fields(self):
        status = ui.LiveStatus()
        ui.parse_line(status, self.frame(grid="online"))
        for line in ("[old] INFO 遥测：电量 10% · 输出 200 W · 输入 300 W · 放电中",
                     "[old] INFO 采样：市电=中断 电量=10 AC功率=300 状态=1",
                     "[old] WARN 检测到停电", "[old] WARN 市电已恢复"):
            with self.subTest(line=line):
                ui.parse_line(status, line)
                self.assertEqual((status.soc, status.out_w, status.in_w), (95, 100, 0))
                self.assertEqual(status.grid, "市电正常")
        self.assertEqual(len(status.events), 2)

    def test_legacy_details_and_diagnostic_events_still_work_with_json(self):
        status = ui.LiveStatus()
        ui.parse_line(status, self.frame(grid="unknown"))
        ui.parse_line(status, "[old] INFO 遥测：电量 10% · 放电中 · 剩余 1 小时 · 电芯 33℃")
        ui.parse_line(status, "[old] WARN 低电量提醒")
        self.assertEqual(status.grid, "未知")
        self.assertEqual(status.soc, 95)
        self.assertEqual(status.remain, "1 小时")
        self.assertEqual(status.temp, 33)
        self.assertEqual(len(status.events), 1)

    def test_legacy_only_stream_retains_previous_behavior(self):
        status = ui.LiveStatus()
        self.assertTrue(ui.parse_line(status, "[old] INFO 遥测：电量 80% · 输出 100 W · 输入 0 W · 放电中"))
        self.assertEqual((status.soc, status.out_w, status.in_w, status.grid), (80, 100, 0, "停电中"))
        self.assertTrue(ui.parse_line(status, "[old] INFO 采样：市电=正常 电量=90 AC功率=200 状态=2"))
        self.assertEqual((status.soc, status.in_w, status.grid), (90, 200, "市电正常"))

    def test_invalid_json_does_not_prevent_legacy_fallback(self):
        status = ui.LiveStatus()
        self.assertFalse(ui.parse_line(status, self.frame(version=2)))
        ui.parse_line(status, "[old] WARN 检测到停电")
        self.assertEqual(status.grid, "停电中")

    def test_monitor_restart_restores_legacy_fallback_until_next_json(self):
        status = ui.LiveStatus()
        ui.parse_line(status, self.frame())
        ui.parse_line(status, "[new] INFO 开始监控：设备，取数通道 app")
        ui.parse_line(status, "[new] INFO 遥测：电量 80% · 放电中")
        self.assertEqual((status.soc, status.grid), (80, "停电中"))
        ui.parse_line(status, self.frame(grid="unknown", soc=90))
        self.assertEqual((status.soc, status.grid), (90, "未知"))

    def test_fresh_false_keeps_core_reported_grid_without_inference(self):
        status = ui.LiveStatus()
        ui.parse_line(status, self.frame(grid="online", fresh=False, out_w=0))
        self.assertEqual(status.grid, "市电正常")
        self.assertEqual(status.out_w, 0)

    def test_new_json_replaces_previous_json_in_stream_order(self):
        status = ui.LiveStatus()
        ui.parse_line(status, self.frame(ts=1001))
        ui.parse_line(status, self.frame(ts=1000, grid="offline", soc=94))
        self.assertEqual((status.grid, status.soc), ("停电中", 94))

    def capture_loop(self, cfg, source, ticks, **kwargs):
        helper = confirmation.FreshConfirmationTests()
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            result = helper.run_loop(cfg, source, ticks, **kwargs)
        frames = [json.loads(line) for line in output.getvalue().splitlines() if line.startswith('{')]
        return result, frames

    def test_monitor_adds_json_without_removing_legacy_log_output(self):
        helper = confirmation.FreshConfirmationTests()
        cfg = helper.config("public")
        output = io.StringIO()
        with contextlib.redirect_stdout(output), \
             patch.object(monitor, "pick_device", return_value={"sn": "TEST"}), \
             patch.object(monitor.EcoFlowClient, "quota_all", return_value={"local_ac_line": 1, "soc": 95}), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor.time, "time", return_value=1000), \
             patch.object(monitor.time, "sleep", side_effect=KeyboardInterrupt), \
             patch.object(confirmation.history, "append_sample"), \
             patch.object(monitor.Pusher, "send"), \
             patch.object(monitor.SafetyGuard, "_run") as command:
            import types
            self.assertEqual(monitor.cmd_run(cfg, monitor.Logger(cfg), types.SimpleNamespace(verbose=True)), 0)
        command.assert_not_called()
        text = output.getvalue()
        self.assertIn("开始监控：", text)
        self.assertIn("遥测：", text)
        self.assertIn("采样：市电=正常", text)
        self.assertIn("收到中断信号", text)
        frames = [json.loads(line) for line in text.splitlines() if line.startswith('{')]
        self.assertEqual(len(frames), 1)
        self.assertEqual(frames[0]["grid"], "online")

    def test_monitor_json_matches_existing_debounced_core_state(self):
        helper = confirmation.FreshConfirmationTests()
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        (machine, _, _), frames = self.capture_loop(helper.config("public"), None, 3, public_read=[on, off, off])
        self.assertIs(machine.grid_on, False)
        self.assertEqual([f["grid"] for f in frames], ["online", "online", "offline"])
        self.assertEqual([f["source"] for f in frames], ["cloud"] * 3)
        self.assertEqual([f["fresh"] for f in frames], [True] * 3)

    def test_monitor_unknown_and_failure_are_reported_without_clearing_confirmed_state(self):
        helper = confirmation.FreshConfirmationTests()
        on = {"local_ac_line": 1, "soc": 95}
        unknown = {"pow_get_ac_in": 0, "bms_chg_dsg_state": 1, "bms_batt_soc": 95, "cms_max_chg_soc": 80}
        source = helper.fake_source([(on, 1), (unknown, 2), monitor.ApiError("mock offline")])
        (machine, _, _), frames = self.capture_loop(helper.config(), source, 3)
        self.assertIs(machine.grid_on, True)
        self.assertEqual([f["grid"] for f in frames], ["online", "unknown", "unknown"])
        self.assertEqual([f["fresh"] for f in frames], [True, True, False])
        self.assertIsNone(frames[-1]["soc"])

    def test_monitor_duplicate_snapshot_reports_fresh_false(self):
        helper = confirmation.FreshConfirmationTests()
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        source = helper.fake_source([(on, 1), (off, 2), (off, 2)])
        (machine, _, _), frames = self.capture_loop(helper.config("ble"), source, 3)
        self.assertIs(machine.grid_on, True)
        self.assertEqual([f["fresh"] for f in frames], [True, True, False])
        self.assertEqual([f["grid"] for f in frames], ["online"] * 3)

    def test_monitor_fallback_json_reports_actual_cloud_source(self):
        helper = confirmation.FreshConfirmationTests()
        cfg = helper.config("auto")
        cfg.data["ble"].update(enabled=True, address="TEST")
        raw = {"local_ac_line": 1, "soc": 95}
        source = helper.fake_source([(raw, 1)] * 7 + [(None, 1), (raw, 1)])
        _, frames = self.capture_loop(cfg, source, 8)
        self.assertEqual([f["source"] for f in frames], ["ble"] * 7 + ["cloud"])


if __name__ == "__main__":
    unittest.main()
