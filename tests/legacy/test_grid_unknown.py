import copy
import itertools
import json
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_web as web
import ecoflow_history as history


class UnknownGridTests(unittest.TestCase):
    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", digest_hour=-1)
        data["safety"].update(auto_shutdown=True, shutdown_at_soc=99)
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def ambiguous(self, **overrides):
        values = dict(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80)
        values.update(overrides)
        return monitor.Metrics(**values)

    def verdict(self, metrics, rule="auto"):
        return metrics.grid_on(rule, 100, 5)

    def test_unknown_has_explicit_identity_and_cannot_be_used_as_boolean(self):
        self.assertIsNot(monitor.GridState.UNKNOWN, None)
        with self.assertRaises(TypeError):
            bool(monitor.GridState.UNKNOWN)

    def test_auto_reports_ambiguous_discharge_as_unknown(self):
        for voltage in (None, 0, 224):
            with self.subTest(voltage=voltage):
                self.assertIs(self.verdict(self.ambiguous(ac_in_vol=voltage)), monitor.GridState.UNKNOWN)

    def test_explicit_rules_keep_their_decisions(self):
        self.assertIs(self.verdict(self.ambiguous(), "ac_power"), True)
        self.assertIs(self.verdict(self.ambiguous(ac_in_vol=224), "ac_vol"), True)
        self.assertIs(self.verdict(self.ambiguous(ac_in_vol=0), "ac_vol"), False)
        self.assertIs(self.verdict(self.ambiguous(), "chg_state"), False)

    def test_authoritative_ac_signal_overrides_ambiguity(self):
        for rule in ("auto", "ac_vol", "ac_power", "chg_state"):
            for online in (True, False):
                with self.subTest(rule=rule, online=online):
                    self.assertIs(self.verdict(self.ambiguous(ac_line=online), rule), online)

    def test_normal_online_cases_do_not_regress(self):
        for m in (self.ambiguous(ac_in_w=100), self.ambiguous(chg_state=0),
                  self.ambiguous(chg_state=2), monitor.Metrics(ac_in_vol=224),
                  monitor.Metrics(ac_in_w=0, chg_state=0, soc=100)):
            with self.subTest(metrics=m):
                self.assertIs(self.verdict(m), True)

    def test_regular_outage_and_ceiling_boundary_do_not_regress(self):
        for m in (self.ambiguous(soc=60), self.ambiguous(soc=81),
                  self.ambiguous(max_chg_soc=None)):
            with self.subTest(metrics=m):
                self.assertIs(self.verdict(m), False)
        self.assertIs(self.verdict(self.ambiguous(soc=81.01)), monitor.GridState.UNKNOWN)

    def test_missing_fields_use_unknown_for_all_rules(self):
        for rule in ("auto", "ac_vol", "ac_power", "chg_state"):
            with self.subTest(rule=rule):
                self.assertIs(self.verdict(monitor.Metrics(soc=50), rule), monitor.GridState.UNKNOWN)

    def test_unknown_startup_has_no_transition_or_confirmed_outage(self):
        machine = monitor.Machine(self.config(), Mock())
        self.assertIs(machine.grid_on, monitor.GridState.UNKNOWN)
        self.assertEqual(machine.feed(self.ambiguous(), 100), [])
        self.assertIs(machine.grid_on, monitor.GridState.UNKNOWN)
        self.assertIsNone(machine.outage_started_at)
        self.assertEqual(machine.pending, 0)

    def test_unknown_preserves_confirmed_outage_until_real_recovery(self):
        machine = monitor.Machine(self.config(), Mock())
        online = monitor.Metrics(ac_line=True, soc=95)
        offline = monitor.Metrics(ac_line=False, soc=95)
        machine.feed(online, 100)
        machine.feed(offline, 105)
        notices = machine.feed(offline, 110)
        self.assertIn("outage", [n.kind for n in notices])
        machine.notified_thresholds.add(50)
        loads = list(machine.outage_samples)
        for ts in (115, 120):
            self.assertEqual(machine.feed(self.ambiguous(), ts), [])
            self.assertIs(machine.grid_on, False)
            self.assertEqual(machine.outage_started_at, 110)
            self.assertEqual(machine.notified_thresholds, {50})
            self.assertEqual(machine.outage_samples, loads)
        self.assertEqual(machine.feed(online, 125), [])
        self.assertIs(machine.grid_on, False)
        notices = machine.feed(online, 130)
        self.assertIn("recovery", [n.kind for n in notices])
        self.assertIs(machine.grid_on, True)

    def test_unknown_does_not_replace_confirmed_online(self):
        machine = monitor.Machine(self.config(), Mock())
        machine.feed(monitor.Metrics(ac_line=True, soc=95), 100)
        self.assertEqual(machine.feed(self.ambiguous(), 105), [])
        self.assertIs(machine.grid_on, True)

    def test_unknown_never_runs_shutdown_even_with_confirmed_outage(self):
        for only_on_outage in (True, False):
            for confirmed in (monitor.GridState.UNKNOWN, False, True):
                with self.subTest(only_on_outage=only_on_outage, confirmed=confirmed):
                    cfg = self.config()
                    cfg.data["safety"]["only_on_outage"] = only_on_outage
                    guard = monitor.SafetyGuard(cfg, Mock())
                    with patch.object(guard, "_run") as command:
                        self.assertIsNone(guard.check(self.ambiguous(), confirmed))
                    command.assert_not_called()
                    self.assertFalse(guard.triggered)

    def test_known_outage_still_runs_mocked_shutdown(self):
        guard = monitor.SafetyGuard(self.config(), Mock())
        with patch.object(guard, "_run", return_value=(True, "mock")) as command:
            notice = guard.check(monitor.Metrics(ac_line=False, soc=95), False)
        command.assert_called_once()
        self.assertEqual(notice.kind, "shutdown")

    def test_explicit_power_rule_is_preserved_by_shutdown_guard(self):
        cfg = self.config()
        cfg.data["monitor"]["grid_rule"] = "ac_power"
        guard = monitor.SafetyGuard(cfg, Mock())
        with patch.object(guard, "_run") as command:
            self.assertIsNone(guard.check(self.ambiguous(), True))
        command.assert_not_called()

    def test_probe_reports_unknown_without_truthiness_conversion(self):
        log = Mock()
        monitor._report_metrics(self.config(), log, {"pow_get_ac_in": 0, "bms_chg_dsg_state": 1,
                                                  "bms_batt_soc": 95, "cms_max_chg_soc": 80})
        self.assertTrue(any("无法判断" in call.args[0] for call in log.call_args_list))
        self.assertFalse(any("市电正常（AC 供电中）" in call.args[0] for call in log.call_args_list))

    def test_web_unknown_and_known_states_keep_json_format(self):
        machine = monitor.Machine(self.config(), Mock())
        bus = web.StatusBus(self.config())
        for state, text in ((monitor.GridState.UNKNOWN, "未知"), (True, "市电正常"), (False, "停电中（电池供电）")):
            with self.subTest(state=state):
                machine.grid_on = state
                bus.update(machine, self.ambiguous(), "test", "test")
                snapshot = json.loads(json.dumps(bus.snapshot()))
                self.assertIs(snapshot["grid"], None if state is monitor.GridState.UNKNOWN else state)
                self.assertEqual(snapshot["grid_text"], text)

    def test_monitor_loop_unknown_preserves_state_and_history_wire_format(self):
        cfg = self.config()
        cfg.data["ecoflow"].update(source="public", access_key="test", secret_key="test", device_sn="TEST")
        machine = monitor.Machine(cfg, Mock())
        clock = itertools.count(100, 20)
        mono_clock = itertools.count(0, 20)
        raw = {"pow_get_ac_in": 0, "bms_chg_dsg_state": 1, "bms_batt_soc": 95, "cms_max_chg_soc": 80}
        with patch.object(monitor, "pick_device", return_value={"sn": "TEST"}), \
             patch.object(monitor.EcoFlowClient, "quota_all", return_value=raw), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state") as save, \
             patch.object(monitor, "Machine", return_value=machine), \
             patch.object(monitor.time, "time", side_effect=lambda: next(clock)), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: next(mono_clock)), \
             patch.object(monitor.time, "sleep", side_effect=[None] * 9 + [KeyboardInterrupt]), \
             patch.object(history, "append_sample") as write, \
             patch.object(monitor.Pusher, "send"), \
             patch.object(monitor.SafetyGuard, "_run") as command:
            self.assertEqual(monitor.cmd_run(cfg, Mock(), types.SimpleNamespace(verbose=True)), 0)
        command.assert_not_called()
        self.assertIs(machine.grid_on, monitor.GridState.UNKNOWN)
        self.assertEqual(write.call_count, 10)
        for call in write.call_args_list:
            self.assertIsNone(call.args[4])
        save.assert_called_once()
        self.assertIsNone(save.call_args.args[1]["grid_on"])
        json.dumps(save.call_args.args[1])


if __name__ == "__main__":
    unittest.main()
