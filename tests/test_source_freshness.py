import asyncio
import copy
import itertools
import struct
import sys
import threading
import types
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_ble as ble
import ecoflow_history as history


class SourceFreshnessTests(unittest.TestCase):
    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", digest_hour=-1)
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def app(self):
        source = monitor.AppSource(self.config(), Mock(), "TEST", None)
        source.request_refresh = Mock()
        return source

    def app_message(self, source, fields, received):
        with patch.object(monitor.time, "monotonic", return_value=received), \
             patch.object(monitor, "decode_river3_payload", return_value=fields):
            source._on_message("test", b"test")

    def app_read(self, source, now):
        with patch.object(monitor.time, "monotonic", return_value=now):
            return source.read(wait=0)

    def test_app_returns_none_before_first_message(self):
        self.assertIsNone(self.app_read(self.app(), 100))

    def test_app_cache_expires_without_new_messages(self):
        source = self.app()
        self.app_message(source, {"soc": 80}, 100)
        self.assertEqual(self.app_read(source, 100), {"soc": 80})
        self.assertEqual(self.app_read(source, 130), {"soc": 80})
        self.assertIsNone(self.app_read(source, 130.01))
        self.assertIsNone(self.app_read(source, 200))

    def test_app_partial_update_does_not_refresh_old_soc(self):
        source = self.app()
        self.app_message(source, {"soc": 80, "pow_get_ac_in": 100}, 100)
        self.app_message(source, {"pow_get_ac_in": 0}, 125)
        self.assertEqual(self.app_read(source, 131), {"pow_get_ac_in": 0})

    def test_app_repeated_value_from_real_message_is_fresh(self):
        source = self.app()
        self.app_message(source, {"soc": 80}, 100)
        self.app_message(source, {"soc": 80}, 140)
        self.assertEqual(source.decoded_count, 2)
        self.assertEqual(self.app_read(source, 141), {"soc": 80})

    def test_undecodable_message_does_not_refresh_app_cache(self):
        source = self.app()
        self.app_message(source, {"soc": 80}, 100)
        self.app_message(source, {}, 140)
        self.assertEqual(source.decoded_count, 1)
        self.assertIsNone(self.app_read(source, 141))

    def test_app_recovers_after_expiration(self):
        source = self.app()
        self.app_message(source, {"soc": 80}, 100)
        self.assertIsNone(self.app_read(source, 131))
        self.app_message(source, {"soc": 79}, 140)
        self.assertEqual(self.app_read(source, 141), {"soc": 79})

    def test_app_age_ignores_wall_clock_jumps(self):
        source = self.app()
        self.app_message(source, {"soc": 80}, 100)
        with patch.object(monitor.time, "time", return_value=-10000):
            self.assertIsNone(self.app_read(source, 131))

    def test_ble_wrapper_expires_without_new_updates(self):
        source = monitor.BleSource(self.config(), Mock())
        with patch.object(monitor.time, "monotonic", return_value=100):
            source._on_update({"soc": 80})
        with patch.object(monitor.time, "monotonic", return_value=131):
            self.assertIsNone(source.read())

    def test_ble_wrapper_preserves_real_field_times(self):
        source = monitor.BleSource(self.config(), Mock())
        with patch.object(monitor.time, "monotonic", return_value=125):
            source._on_update({"soc": 80, "pow_get_ac_in": 0}, field_times={"soc": 100, "pow_get_ac_in": 125})
        with patch.object(monitor.time, "monotonic", return_value=131):
            self.assertEqual(source.read(), {"pow_get_ac_in": 0})

    def test_empty_ble_update_does_not_refresh_existing_cache(self):
        source = monitor.BleSource(self.config(), Mock())
        with patch.object(monitor.time, "monotonic", return_value=100):
            source._on_update({"soc": 80})
        with patch.object(monitor.time, "monotonic", return_value=125):
            source._on_update({})
        with patch.object(monitor.time, "monotonic", return_value=131):
            self.assertIsNone(source.read())

    def test_public_read_errors_clear_cached_sample_and_recover(self):
        for error in (monitor.ApiError("offline"), RuntimeError("unexpected")):
            with self.subTest(error=type(error).__name__):
                cfg = self.config()
                cfg.data["ecoflow"].update(source="public", access_key="test", secret_key="test", device_sn="TEST")
                machine = monitor.Machine(cfg, Mock())
                readings = [{"local_battery_percent": 80, "local_ac_line": 1}, error,
                            {"local_battery_percent": 82, "local_ac_line": 1}]
                clock = itertools.count(100, 20)
                mono_clock = itertools.count(0, 20)
                with patch.object(monitor, "pick_device", return_value={"sn": "TEST"}), \
                     patch.object(monitor.EcoFlowClient, "quota_all", side_effect=readings), \
                     patch.object(monitor, "load_state", return_value={}), \
                     patch.object(monitor, "save_state"), \
                     patch.object(monitor, "Machine", return_value=machine), \
                     patch.object(machine, "feed", wraps=machine.feed) as feed, \
                     patch.object(monitor.time, "time", side_effect=lambda: next(clock)), \
                     patch.object(monitor.time, "monotonic", side_effect=lambda: next(mono_clock)), \
                     patch.object(monitor.time, "sleep", side_effect=[None, None, KeyboardInterrupt]), \
                     patch.object(history, "append_sample") as write, \
                     patch.object(monitor.Pusher, "send"), \
                     patch.object(monitor.SafetyGuard, "_run") as command:
                    self.assertEqual(monitor.cmd_run(cfg, Mock(), types.SimpleNamespace(verbose=False)), 0)
                self.assertEqual([call.args[0].soc if call.args[0] else None for call in feed.call_args_list], [80, None, 82])
                self.assertEqual(write.call_count, 2)
                command.assert_not_called()


class BleFreshnessCallbackTests(unittest.IsolatedAsyncioTestCase):
    def packet(self, field, value):
        payload = ble.varint((field << 3) | 5) + struct.pack("<f", value)
        return ble.build_packet(0x02, 0x21, 0xFE, 0x15, payload, seq=7, version=3)

    async def test_callback_occurs_only_for_new_telemetry_and_keeps_snapshot_contract(self):
        device = ble.River3Ble("TEST", "TEST", "TEST", log_fn=Mock())
        stop = threading.Event()
        client = types.SimpleNamespace(is_connected=True, connect=AsyncMock(), start_notify=AsyncMock(), disconnect=AsyncMock())
        ticks = [0]
        received = [100.0]
        seen = []
        async def handshake():
            device.auth_result = 0
            await device._notify(None, bytearray(self.packet(242, 80)))
        async def tick(_):
            ticks[0] += 1
            received[0] += 5
            if ticks[0] == 2:
                await device._notify(None, bytearray(self.packet(4, 100)))
            if ticks[0] == 4:
                stop.set()
        def update(snapshot):
            seen.append(dict(snapshot))
        module = types.SimpleNamespace(BleakClient=Mock(return_value=client))
        with patch.dict(sys.modules, {"bleak": module}), \
             patch.object(device, "_handshake", side_effect=handshake), \
             patch.object(ble.asyncio, "sleep", side_effect=tick), \
             patch.object(ble.time, "monotonic", side_effect=lambda: received[0]):
            await device.run_forever(stop, on_update=update)
        self.assertEqual(len(seen), 2)
        self.assertEqual(seen[0], {"bms_batt_soc": 80})
        self.assertEqual(seen[1], {"bms_batt_soc": 80, "pow_out_sum_w": 100})
        client.disconnect.assert_awaited_once()


if __name__ == "__main__":
    unittest.main()
