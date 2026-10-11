import contextlib
import copy
import io
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_history as history


class CloudFallbackRetryTests(unittest.TestCase):
    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["ecoflow"].update(source="auto", device_sn="TEST", app_email="test@example.invalid", app_password="dummy")
        data["ble"].update(enabled=True, address="TEST")
        data["monitor"].update(log_file="", state_file="", digest_hour=-1)
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def app(self, error=None, cleanup_error=None):
        return types.SimpleNamespace(start=Mock(side_effect=error), close=Mock(side_effect=cleanup_error),
                                     read=Mock(return_value={"local_ac_line": 1, "soc": 95}), _read_sequence=1)

    def run_loop(self, factory, ticks, cfg=None, recover_at=None):
        cfg = cfg or self.config()
        now = [1000.0]
        count = [0]
        attempts = []
        ble = types.SimpleNamespace(start=Mock(), stop=Mock(), telemetry={"soc": 95}, state="mock", _read_sequence=0)
        def ble_read():
            if recover_at is not None and now[0] - 1000 >= recover_at:
                ble._read_sequence += 1
                return {"local_ac_line": 1, "soc": 95}
            return None
        ble.read = Mock(side_effect=ble_read)
        def make_app(*args, **kwargs):
            attempts.append(now[0] - 1000)
            return factory()
        def sleep(seconds):
            self.assertEqual(seconds, 10)
            count[0] += 1
            if count[0] >= ticks:
                raise KeyboardInterrupt
            now[0] += seconds
        output = io.StringIO()
        with contextlib.redirect_stdout(output), \
             patch.object(monitor, "AppSource", side_effect=make_app) as create, \
             patch.object(monitor, "BleSource", return_value=ble), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor.time, "time", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: now[0] - 1000), \
             patch.object(monitor.time, "sleep", side_effect=sleep), \
             patch.object(history, "append_sample"), \
             patch.object(monitor.Pusher, "send"), \
             patch.object(monitor.SafetyGuard, "_run") as command:
            log = Mock()
            self.assertEqual(monitor.cmd_run(cfg, log, types.SimpleNamespace(verbose=False)), 0)
        command.assert_not_called()
        ble.stop.assert_called_once()
        self.assertEqual(ble.read.call_count, ticks)
        return attempts, create, log

    def test_first_failure_is_closed_then_retried_successfully(self):
        failed = self.app(monitor.ApiError("mock temporary failure"))
        success = self.app()
        apps = iter((failed, success))
        attempts, _, _ = self.run_loop(lambda: next(apps), 10)
        self.assertEqual(attempts, [70, 80])
        failed.close.assert_called_once()
        success.start.assert_called_once()
        success.close.assert_called_once()
        self.assertEqual(success.read.call_count, 2)

    def test_repeated_failures_back_off_without_blocking_ble_polling(self):
        instances = []
        def create():
            app = self.app(monitor.ApiError("mock offline"))
            instances.append(app)
            return app
        attempts, _, _ = self.run_loop(create, 50)
        self.assertEqual(attempts, [70, 80, 90, 110, 150, 230, 350, 470])
        for instance in instances:
            instance.close.assert_called_once()
            instance.read.assert_not_called()

    def test_initial_sixty_second_grace_is_unchanged(self):
        attempts, create, _ = self.run_loop(self.app, 7)
        self.assertEqual(attempts, [])
        create.assert_not_called()

    def test_ble_recovery_remains_preferred_during_retry_delay(self):
        failed = self.app(monitor.ApiError("mock offline"))
        attempts, _, _ = self.run_loop(lambda: failed, 20, recover_at=80)
        self.assertEqual(attempts, [70])
        failed.close.assert_called_once()

    def test_explicit_ble_mode_never_starts_cloud_fallback(self):
        cfg = self.config()
        cfg.data["ecoflow"]["source"] = "ble"
        attempts, create, _ = self.run_loop(self.app, 10, cfg=cfg)
        self.assertEqual(attempts, [])
        create.assert_not_called()

    def test_missing_cloud_credentials_do_not_start_fallback(self):
        cfg = self.config()
        cfg.data["ecoflow"].update(app_email="", app_password="")
        attempts, create, _ = self.run_loop(self.app, 10, cfg=cfg)
        self.assertEqual(attempts, [])
        create.assert_not_called()

    def test_constructor_failure_does_not_disable_future_attempts(self):
        success = self.app()
        calls = [0]
        def create():
            calls[0] += 1
            if calls[0] == 1:
                raise RuntimeError("mock constructor failure")
            return success
        attempts, _, _ = self.run_loop(create, 10)
        self.assertEqual(attempts, [70, 80])
        success.close.assert_called_once()

    def test_cleanup_failure_does_not_disable_future_attempts(self):
        failed = self.app(monitor.ApiError("mock offline"), OSError("mock cleanup failure"))
        success = self.app()
        apps = iter((failed, success))
        attempts, _, log = self.run_loop(lambda: next(apps), 10)
        self.assertEqual(attempts, [70, 80])
        failed.close.assert_called_once()
        success.close.assert_called_once()
        self.assertTrue(any("清理" in call.args[0] for call in log.call_args_list))

    def test_started_cloud_source_is_reused_after_read_error(self):
        success = self.app()
        success.read.side_effect = [monitor.ApiError("mock read failure"), None,
                                    {"local_ac_line": 1, "soc": 95}]
        attempts, _, _ = self.run_loop(lambda: success, 10)
        self.assertEqual(attempts, [70])
        success.start.assert_called_once()
        success.close.assert_called_once()
        self.assertEqual(success.read.call_count, 3)


if __name__ == "__main__":
    unittest.main()
