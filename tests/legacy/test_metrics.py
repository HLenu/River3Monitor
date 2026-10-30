import copy
import itertools
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_history as history


class MetricsValidationTests(unittest.TestCase):
    def test_percentage_boundaries_keep_their_units(self):
        keys = ("local_battery_percent", "f32_show_soc", "bms_batt_soc", "cms_batt_soc",
                "bms_bmsStatus.soc", "pd.soc", "ems_batt_soc", "act_soc", "soc",
                "msg32_2_1_cms_batt_soc")
        for key in keys:
            for value in (0, 0.5, 1, 1.5, 10, 100):
                with self.subTest(key=key, value=value):
                    metrics = monitor.extract_metrics({key: value})
                    self.assertEqual(metrics.soc, value)
                    self.assertEqual(metrics.used_keys["soc"], key)

    def test_numeric_string_is_supported(self):
        self.assertEqual(monitor.extract_metrics({"f32_show_soc": "1.5"}).soc, 1.5)

    def test_invalid_soc_is_unavailable(self):
        for value in (-1, 100.1, None, True, "invalid", [], {}, float("nan"),
                      float("inf"), -float("inf"), 10 ** 1000):
            with self.subTest(value=repr(value)[:30]):
                metrics = monitor.extract_metrics({"soc": value})
                self.assertIsNone(metrics.soc)
                self.assertNotIn("soc", metrics.used_keys)

    def test_invalid_preferred_soc_falls_back_to_valid_candidate(self):
        for value in (float("nan"), 101):
            with self.subTest(value=value):
                metrics = monitor.extract_metrics({"f32_show_soc": value, "bms_batt_soc": 1})
                self.assertEqual(metrics.soc, 1)
                self.assertEqual(metrics.used_keys["soc"], "bms_batt_soc")

    def test_charge_state_accepts_only_supported_enumeration(self):
        for value in (0, 1, 2, "1", 2.0):
            with self.subTest(value=value):
                self.assertEqual(monitor.extract_metrics({"bms_chg_dsg_state": value}).chg_state, int(value))
        for value in (-1, 3, 1.5, True, float("nan"), float("inf"), "invalid"):
            with self.subTest(value=value):
                metrics = monitor.extract_metrics({"bms_chg_dsg_state": value})
                self.assertIsNone(metrics.chg_state)
                self.assertNotIn("chg_state", metrics.used_keys)

    def test_local_ac_state_accepts_only_zero_or_one(self):
        for value in (0, 1, "1", 0.0):
            with self.subTest(value=value):
                self.assertEqual(monitor.extract_metrics({"local_ac_line": value}).ac_line, bool(int(value)))
        for value in (-1, 2, 255, 0.5, float("nan"), float("inf")):
            with self.subTest(value=value):
                self.assertIsNone(monitor.extract_metrics({"local_ac_line": value}).ac_line)

    def test_charge_and_discharge_limits_are_percentages(self):
        for key, attr in (("cms_max_chg_soc", "max_chg_soc"), ("cms_min_dsg_soc", "min_dsg_soc")):
            for value in (0, 1, 100):
                with self.subTest(key=key, value=value):
                    self.assertEqual(getattr(monitor.extract_metrics({key: value}), attr), value)
            for value in (-1, 101, float("nan"), float("inf")):
                with self.subTest(key=key, value=value):
                    self.assertIsNone(getattr(monitor.extract_metrics({key: value}), attr))

    def test_nonfinite_measurements_are_unavailable(self):
        fields = {"plug_in_info_ac_in_vol": "ac_in_vol", "pow_get_ac_in": "ac_in_w",
                  "pow_in_sum_w": "in_sum_w", "pow_get_pv": "pv_w",
                  "pow_out_sum_w": "out_w", "bms_dsg_rem_time": "remain_min",
                  "local_battery_minutes": "remain_min"}
        for key, attr in fields.items():
            for value in (float("nan"), float("inf"), -float("inf")):
                with self.subTest(key=key, value=value):
                    self.assertIsNone(getattr(monitor.extract_metrics({key: value}), attr))

    def test_negative_unsigned_measurements_are_unavailable(self):
        fields = {"plug_in_info_ac_in_vol": "ac_in_vol", "pow_get_ac_in": "ac_in_w",
                  "pow_in_sum_w": "in_sum_w", "pow_get_pv": "pv_w", "bms_dsg_rem_time": "remain_min"}
        for key, attr in fields.items():
            with self.subTest(key=key):
                self.assertIsNone(getattr(monitor.extract_metrics({key: -1}), attr))

    def test_signed_output_power_is_still_normalized(self):
        self.assertEqual(monitor.extract_metrics({"pow_get_ac_out": -119.27}).out_w, 119.27)

    def test_zero_power_and_local_duration_remain_supported(self):
        metrics = monitor.extract_metrics({"pow_get_ac_in": 0, "local_battery_minutes": 900})
        self.assertEqual(metrics.ac_in_w, 0)
        self.assertEqual(metrics.remain_min, 900)

    def test_nonstring_keys_do_not_break_extraction(self):
        metrics = monitor.extract_metrics({123: 80, "soc": 10})
        self.assertEqual(metrics.soc, 10)

    def test_existing_device_sample_preserves_field_priority(self):
        raw = {"f32_show_soc": 93.39, "soc": 93, "act_soc": 93.0,
               "chg_dsg_state": 0, "pow_get_ac_in": 119.27,
               "pow_in_sum_w": 119.0, "pow_out_sum_w": 119.0,
               "pow_get_ac_out": -119.27, "msg32_2_1_cms_max_chg_soc": 95,
               "msg32_2_1_cms_min_dsg_soc": 1}
        metrics = monitor.extract_metrics(raw)
        self.assertEqual(metrics.soc, 93.39)
        self.assertEqual(metrics.used_keys["soc"], "f32_show_soc")
        self.assertEqual(metrics.chg_state, 0)
        self.assertEqual(metrics.out_w, 119.0)
        self.assertEqual(metrics.min_dsg_soc, 1)
        self.assertTrue(metrics.grid_on("auto", 100, 5))
        raw.update(pow_get_ac_in=0, pow_in_sum_w=0, chg_dsg_state=1)
        self.assertFalse(monitor.extract_metrics(raw).grid_on("auto", 100, 5))

    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", digest_hour=-1, notify_device_offline_after=1)
        data["safety"]["auto_shutdown"] = True
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def test_low_percentage_triggers_alert_and_mocked_shutdown(self):
        for value in (0, 1, 1.5, 10):
            with self.subTest(value=value):
                cfg = self.config()
                metrics = monitor.extract_metrics({"local_battery_percent": value, "local_ac_line": 0})
                machine = monitor.Machine(cfg, Mock())
                notices = machine.feed(metrics, 100)
                self.assertIn("low_battery", [n.kind for n in notices])
                guard = monitor.SafetyGuard(cfg, Mock())
                with patch.object(guard, "_run", return_value=(True, "mock")) as command:
                    self.assertEqual(guard.check(metrics, machine.grid_on).kind, "shutdown")
                command.assert_called_once()

    def test_invalid_soc_never_triggers_shutdown(self):
        metrics = monitor.extract_metrics({"soc": float("nan"), "local_ac_line": 0})
        guard = monitor.SafetyGuard(self.config(), Mock())
        with patch.object(guard, "_run") as command:
            self.assertIsNone(guard.check(metrics, False))
        command.assert_not_called()

    def run_monitor_sample(self, raw, conversion_error=False):
        cfg = self.config()
        cfg.data["ecoflow"].update(source="public", access_key="test", secret_key="test", device_sn="TEST")
        instances = []
        original_machine = monitor.Machine
        def create_machine(*args):
            instance = original_machine(*args)
            instances.append(instance)
            return instance
        clock = itertools.count(100, 20)
        with patch.object(monitor, "pick_device", return_value={"sn": "TEST"}), \
             patch.object(monitor.EcoFlowClient, "quota_all", return_value=raw), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor, "Machine", side_effect=create_machine), \
             patch.object(monitor.time, "time", side_effect=lambda: next(clock)), \
             patch.object(monitor.time, "sleep", side_effect=KeyboardInterrupt), \
             patch.object(history, "append_sample") as history_write, \
             patch.object(monitor.Pusher, "send") as send, \
             patch.object(monitor.SafetyGuard, "_run") as command:
            if conversion_error:
                with patch.object(monitor, "extract_metrics", side_effect=ValueError("invalid sample")):
                    self.assertEqual(monitor.cmd_run(cfg, Mock(), SimpleNamespace(verbose=False)), 0)
            else:
                self.assertEqual(monitor.cmd_run(cfg, Mock(), SimpleNamespace(verbose=False)), 0)
        return instances[0], history_write, send, command

    def test_fully_invalid_sample_is_counted_as_read_failure(self):
        machine, history_write, send, command = self.run_monitor_sample({"soc": float("nan"), "local_ac_line": 255})
        self.assertEqual(machine.offline_streak, 1)
        history_write.assert_not_called()
        command.assert_not_called()
        self.assertEqual(send.call_args.args[0].kind, "device_offline")

    def test_conversion_error_is_contained_by_monitor_loop(self):
        machine, history_write, send, command = self.run_monitor_sample({"soc": 80}, conversion_error=True)
        self.assertEqual(machine.offline_streak, 1)
        history_write.assert_not_called()
        command.assert_not_called()


if __name__ == "__main__":
    unittest.main()
