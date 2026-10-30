import contextlib
import io
import json
import types
import unittest
from unittest.mock import Mock, patch

import ecoflow_monitor as monitor
import ecoflow_history as history
import test_fresh_confirmation as confirmation


class ClockSchedulingTests(unittest.TestCase):
    def run_monitor(self, ticks=4, jump=-300, work=0, heartbeat=None, fallback=False):
        helper = confirmation.FreshConfirmationTests()
        cfg = helper.config("auto" if fallback else "app")
        if heartbeat is not None:
            cfg.data["heartbeat"]["enabled"] = True
        if fallback:
            cfg.data["ble"].update(enabled=True, address="TEST")
        mono, wall, sleeps, reads, attempts = [0.0], [1000.0], [], [], []
        source = types.SimpleNamespace(start=Mock(), stop=Mock(), close=Mock(),
                                       telemetry={"soc": 95}, state="mock", _read_sequence=0)
        def read(*args, **kwargs):
            reads.append(mono[0])
            source._read_sequence += 1
            mono[0] += work
            wall[0] += work
            if work and len(reads) == 1:
                wall[0] += jump
            return None if fallback else {"local_ac_line": 1, "soc": 95}
        source.read = Mock(side_effect=read)
        failed = types.SimpleNamespace(start=Mock(side_effect=monitor.ApiError("mock offline")), close=Mock())
        success = types.SimpleNamespace(start=Mock(), close=Mock(), _read_sequence=1,
                                        read=Mock(return_value={"local_ac_line": 1, "soc": 95}))
        def make_app(*args, **kwargs):
            if not fallback:
                return source
            attempts.append(mono[0])
            return failed if len(attempts) == 1 else success
        def sleep(seconds):
            sleeps.append(seconds)
            if len(sleeps) >= ticks:
                raise KeyboardInterrupt
            mono[0] += seconds
            wall[0] += seconds
            if len(sleeps) == 1 and not work:
                wall[0] += jump
        output = io.StringIO()
        with contextlib.redirect_stdout(output), \
             patch.object(monitor, "AppSource", side_effect=make_app), \
             patch.object(monitor, "BleSource", return_value=source), \
             patch.object(monitor, "HeartbeatListener", return_value=heartbeat), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor, "setup_extra_device", return_value=None), \
             patch.object(monitor.time, "time", side_effect=lambda: wall[0]), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: mono[0]), \
             patch.object(monitor.time, "sleep", side_effect=sleep), \
             patch.object(history, "append_sample"), \
             patch.object(monitor.Pusher, "send"), \
             patch.object(monitor.SafetyGuard, "_run") as command:
            self.assertEqual(monitor.cmd_run(cfg, Mock(), types.SimpleNamespace(verbose=False)), 0)
        command.assert_not_called()
        frames = [json.loads(line) for line in output.getvalue().splitlines() if line.startswith("{")]
        return reads, sleeps, frames, attempts

    def test_rollback_does_not_pause_polling_and_timestamps_remain_calendar_time(self):
        reads, sleeps, frames, _ = self.run_monitor()
        self.assertEqual(reads, [0, 10, 20, 30])
        self.assertEqual(sleeps, [10] * 4)
        self.assertEqual([frame["ts"] for frame in frames], [1000, 710, 720, 730])
        self.assertTrue(all(frame["fresh"] for frame in frames))

    def test_forward_jump_does_not_change_polling_interval(self):
        reads, sleeps, frames, _ = self.run_monitor(jump=300)
        self.assertEqual(reads, [0, 10, 20, 30])
        self.assertEqual(sleeps, [10] * 4)
        self.assertEqual(frames[1]["ts"], 1310)

    def test_rollback_during_work_does_not_extend_sleep(self):
        reads, sleeps, _, _ = self.run_monitor(work=2)
        self.assertEqual(reads, [0, 10, 20, 30])
        self.assertEqual(sleeps, [8] * 4)

    def test_slow_work_never_requests_negative_sleep(self):
        reads, sleeps, _, _ = self.run_monitor(work=12)
        self.assertEqual(reads, [0, 12, 24, 36])
        self.assertEqual(sleeps, [0] * 4)

    def test_one_second_heartbeat_ticks_keep_cloud_poll_interval_after_rollback(self):
        cfg_heartbeat = types.SimpleNamespace(start=Mock(), stop=Mock(), status=Mock(return_value=None), packets=0)
        reads, sleeps, _, _ = self.run_monitor(ticks=22, heartbeat=cfg_heartbeat)
        self.assertEqual(reads, [0, 10, 20])
        self.assertEqual(sleeps, [1] * 22)

    def test_fallback_grace_and_retry_ignore_clock_jumps(self):
        for jump in (-300, 300):
            with self.subTest(jump=jump):
                reads, _, _, attempts = self.run_monitor(ticks=10, jump=jump, fallback=True)
                self.assertEqual(reads, list(range(0, 100, 10)))
                self.assertEqual(attempts, [70, 80])

    def test_quota_refresh_interval_uses_monotonic_time(self):
        cfg = confirmation.FreshConfirmationTests().config()
        source = monitor.AppSource(cfg, Mock(), "TEST", None)
        source.client = types.SimpleNamespace(user_id="TEST")
        source.mqtt = types.SimpleNamespace(connected=True, publish=Mock())
        with patch.object(monitor.time, "monotonic", return_value=5):
            source.request_refresh()
        with patch.object(monitor.time, "time", return_value=-1000), \
             patch.object(monitor.time, "monotonic", return_value=36):
            self.assertIsNone(source.read(wait=0))
        self.assertEqual(source.mqtt.publish.call_count, 2)
        self.assertEqual(source._last_get, 36)

    def test_heartbeat_expires_despite_wall_clock_rollback(self):
        listener = monitor.HeartbeatListener(timeout=3)
        self.assertIsNone(listener.status())
        listener.sock = Mock()
        listener.sock.recvfrom.side_effect = [(b"test", ("127.0.0.1", 1)), OSError("mock closed")]
        with patch.object(monitor.time, "monotonic", return_value=50):
            listener._run()
        with patch.object(monitor.time, "time", return_value=-1000), \
             patch.object(monitor.time, "monotonic", return_value=52):
            self.assertTrue(listener.status())
        with patch.object(monitor.time, "time", return_value=-1000), \
             patch.object(monitor.time, "monotonic", return_value=54):
            self.assertFalse(listener.status())

    def test_heartbeat_sender_duration_is_bounded_after_rollback(self):
        mono, wall = [0.0], [1000.0]
        def sleep(seconds):
            mono[0] += seconds
            wall[0] = 700.0
        sock = Mock()
        with contextlib.redirect_stdout(io.StringIO()), \
             patch.object(monitor.socket, "socket", return_value=sock), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: mono[0]), \
             patch.object(monitor.time, "time", side_effect=lambda: wall[0]), \
             patch.object(monitor.time, "sleep", side_effect=sleep):
            monitor.heartbeat_send("127.0.0.1", 1, 2)
        self.assertEqual(sock.sendto.call_count, 2)
        self.assertEqual(sock.sendto.call_args_list[0].args[0], b"hb 1000.000")
        self.assertEqual(sock.sendto.call_args_list[1].args[0], b"hb 700.000")
        sock.close.assert_called_once()


if __name__ == "__main__":
    unittest.main()
