import copy
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_history as history


class FreshConfirmationTests(unittest.TestCase):
    def config(self, source="app"):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", digest_hour=-1, confirm_samples=2)
        data["ecoflow"].update(source=source, device_sn="TEST", app_email="test@example.invalid",
                               app_password="dummy", access_key="dummy", secret_key="dummy")
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def test_unknown_resets_pending_but_keeps_confirmed_outage(self):
        machine = monitor.Machine(self.config(), Mock())
        offline = monitor.Metrics(ac_line=False, soc=95)
        online = monitor.Metrics(ac_line=True, soc=95)
        machine.feed(offline, 100)
        machine.feed(online, 105)
        self.assertEqual(machine.pending, 1)
        machine.feed(monitor.Metrics(soc=95), 110)
        self.assertEqual(machine.pending, 0)
        self.assertIs(machine.pending_value, monitor.GridState.UNKNOWN)
        self.assertIs(machine.grid_on, False)
        self.assertNotIn("recovery", [n.kind for n in machine.feed(online, 115)])
        self.assertIs(machine.grid_on, False)
        self.assertIn("recovery", [n.kind for n in machine.feed(online, 120)])

    def test_read_failure_breaks_pending_confirmation(self):
        machine = monitor.Machine(self.config(), Mock())
        machine.feed(monitor.Metrics(ac_line=True, soc=95), 100)
        offline = monitor.Metrics(ac_line=False, soc=95)
        machine.feed(offline, 105)
        machine.feed(None, 110)
        self.assertEqual(machine.pending, 0)
        self.assertIs(machine.grid_on, True)
        self.assertNotIn("outage", [n.kind for n in machine.feed(offline, 115)])
        self.assertIn("outage", [n.kind for n in machine.feed(offline, 120)])

    def test_cached_sample_does_not_advance_confirmation(self):
        machine = monitor.Machine(self.config(), Mock())
        machine.feed(monitor.Metrics(ac_line=True, soc=95), 100)
        offline = monitor.Metrics(ac_line=False, soc=95)
        machine.feed(offline, 105)
        for ts in (106, 107, 108):
            self.assertEqual(machine.feed(offline, ts, fresh=False), [])
            self.assertEqual(machine.pending, 1)
            self.assertIs(machine.grid_on, True)
        self.assertIn("outage", [n.kind for n in machine.feed(offline, 110)])

    def test_app_read_sequence_matches_snapshot_despite_later_messages(self):
        source = monitor.AppSource(self.config(), Mock(), "TEST", None)
        source.request_refresh = Mock()
        with patch.object(monitor, "decode_river3_payload", return_value={"soc": 95}):
            source._on_message("test", b"test")
            self.assertEqual(source.read(wait=0), {"soc": 95})
            self.assertEqual(source._read_sequence, 1)
            source._on_message("test", b"test")
            self.assertEqual(source._read_sequence, 1)
            source.read(wait=0)
            self.assertEqual(source._read_sequence, 2)

    def test_ble_read_sequence_matches_snapshot(self):
        source = monitor.BleSource(self.config(), Mock())
        source._on_update({"soc": 95})
        self.assertEqual(source.read(), {"soc": 95})
        self.assertEqual(source._read_sequence, 1)
        source._on_update({"soc": 95})
        self.assertEqual(source._read_sequence, 1)
        source.read()
        self.assertEqual(source._read_sequence, 2)

    def fake_source(self, readings):
        source = types.SimpleNamespace(_read_sequence=0, telemetry={"soc": 95}, state="mock",
                                       start=Mock(), close=Mock(), stop=Mock())
        values = iter(readings)
        def read(*args, **kwargs):
            value = next(values)
            if isinstance(value, Exception):
                raise value
            raw, sequence = value
            source._read_sequence = sequence
            return raw
        source.read = Mock(side_effect=read)
        return source

    def run_loop(self, cfg, source, ticks, heartbeat=None, public_read=None, extra=None):
        machine = monitor.Machine(cfg, Mock())
        now = [1000.0]
        sleeps = [0]
        def sleep(seconds):
            sleeps[0] += 1
            if sleeps[0] >= ticks:
                raise KeyboardInterrupt
            now[0] += seconds
        with patch.object(monitor, "AppSource", return_value=source), \
             patch.object(monitor, "BleSource", return_value=source), \
             patch.object(monitor, "HeartbeatListener", return_value=heartbeat), \
             patch.object(monitor, "pick_device", return_value={"sn": "TEST"}), \
             patch.object(monitor.EcoFlowClient, "quota_all", side_effect=public_read), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor, "Machine", return_value=machine), \
             patch.object(monitor, "setup_extra_device", return_value=extra), \
             patch.object(monitor.time, "time", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "sleep", side_effect=sleep), \
             patch.object(history, "append_sample") as write, \
             patch.object(monitor.Pusher, "send") as send, \
             patch.object(monitor.SafetyGuard, "_run") as command:
            self.assertEqual(monitor.cmd_run(cfg, Mock(), types.SimpleNamespace(verbose=False)), 0)
        command.assert_not_called()
        return machine, write, send

    def test_app_and_ble_same_snapshot_is_not_counted_twice(self):
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        for kind in ("app", "ble"):
            with self.subTest(source=kind):
                source = self.fake_source([(on, 1), (off, 2), (off, 2)])
                machine, write, send = self.run_loop(self.config(kind), source, 3)
                self.assertIs(machine.grid_on, True)
                self.assertEqual(machine.pending, 1)
                self.assertEqual(write.call_count, 2)
                self.assertFalse(any(call.args[0].kind == "outage" for call in send.call_args_list))

    def test_real_equal_value_new_messages_confirm_outage(self):
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        source = self.fake_source([(on, 1), (off, 2), (off, 3)])
        machine, write, send = self.run_loop(self.config(), source, 3)
        self.assertIs(machine.grid_on, False)
        self.assertEqual(write.call_count, 3)
        self.assertEqual(sum(call.args[0].kind == "outage" for call in send.call_args_list), 1)

    def test_public_successful_polls_with_equal_values_are_distinct(self):
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        machine, write, send = self.run_loop(self.config("public"), None, 3, public_read=[on, off, off])
        self.assertIs(machine.grid_on, False)
        self.assertEqual(write.call_count, 3)
        self.assertEqual(sum(call.args[0].kind == "outage" for call in send.call_args_list), 1)

    def test_cached_cloud_sample_is_not_recounted_at_one_second_ticks(self):
        cfg = self.config("public")
        cfg.data["heartbeat"]["enabled"] = True
        hb = types.SimpleNamespace(start=Mock(), stop=Mock(), status=Mock(return_value=None), packets=0)
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        machine, write, send = self.run_loop(cfg, None, 13, heartbeat=hb, public_read=[on, off])
        self.assertIs(machine.grid_on, True)
        self.assertEqual(machine.pending, 1)
        self.assertEqual(write.call_count, 2)
        self.assertFalse(any(call.args[0].kind == "outage" for call in send.call_args_list))

    def test_heartbeat_current_status_still_confirms_at_one_second_ticks(self):
        cfg = self.config("public")
        cfg.data["heartbeat"]["enabled"] = True
        hb = types.SimpleNamespace(start=Mock(), stop=Mock(), status=Mock(side_effect=[True, False, False]), packets=1)
        machine, write, send = self.run_loop(cfg, None, 3, heartbeat=hb,
                                            public_read=[{"soc": 95, "local_ac_line": 1}])
        self.assertIs(machine.grid_on, False)
        self.assertEqual(write.call_count, 1)
        self.assertEqual(sum(call.args[0].kind == "outage" for call in send.call_args_list), 1)

    def test_invalid_sample_breaks_outage_confirmation_in_main_loop(self):
        for invalid in ({"soc": float("nan")}, monitor.ApiError("mock offline")):
            with self.subTest(invalid=invalid):
                on = {"local_ac_line": 1, "soc": 95}
                off = {"local_ac_line": 0, "soc": 95}
                readings = [(on, 1), (off, 2), invalid if isinstance(invalid, Exception) else (invalid, 3), (off, 4)]
                source = self.fake_source(readings)
                machine, write, send = self.run_loop(self.config(), source, 4)
                self.assertIs(machine.grid_on, True)
                self.assertEqual(machine.pending, 1)
                self.assertFalse(any(call.args[0].kind == "outage" for call in send.call_args_list))

    def test_ble_to_app_fallback_does_not_confuse_equal_sequence_numbers(self):
        cfg = self.config("auto")
        cfg.data["ble"].update(enabled=True, address="TEST")
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        source = self.fake_source([(on, 1)] + [(off, 2)] * 6 + [(None, 2), (off, 2)])
        machine, write, send = self.run_loop(cfg, source, 8)
        self.assertIs(machine.grid_on, False)
        self.assertEqual(write.call_count, 3)
        self.assertEqual(sum(call.args[0].kind == "outage" for call in send.call_args_list), 1)

    def test_returning_to_ble_does_not_recount_its_previous_snapshot(self):
        cfg = self.config("auto")
        cfg.data["ble"].update(enabled=True, address="TEST")
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        source = self.fake_source([(on, 1)] + [(off, 2)] * 6 + [(None, 2), (off, 2), (off, 2)])
        machine, write, send = self.run_loop(cfg, source, 9)
        self.assertIs(machine.grid_on, False)
        self.assertEqual(write.call_count, 3)
        self.assertEqual(sum(call.args[0].kind == "outage" for call in send.call_args_list), 1)

    def test_extra_app_device_repeated_snapshot_does_not_confirm(self):
        cfg = self.config("public")
        cfg.data["device"] = [{"sn": "EXTRA"}]
        on = {"local_ac_line": 1, "soc": 95}
        off = {"local_ac_line": 0, "soc": 95}
        extra_source = self.fake_source([(on, 1), (off, 2), (off, 2)])
        extra_machine = monitor.Machine(cfg, Mock())
        context = {"name": "extra", "sn": "EXTRA", "source": "app", "read": extra_source.read,
                   "machine": extra_machine, "close": extra_source.close,
                   "sequence": lambda: extra_source._read_sequence, "last_sequence": None}
        self.run_loop(cfg, None, 3, public_read=[on, on, on], extra=context)
        self.assertIs(extra_machine.grid_on, True)
        self.assertEqual(extra_machine.pending, 1)


if __name__ == "__main__":
    unittest.main()
