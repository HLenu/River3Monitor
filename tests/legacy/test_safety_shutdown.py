import copy
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import ecoflow_monitor as monitor
import test_fresh_confirmation as confirmation


class SafetyShutdownTests(unittest.TestCase):
    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", confirm_samples=2, digest_hour=-1)
        data["safety"].update(auto_shutdown=True, only_on_outage=True, shutdown_at_soc=10)
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def guard(self, cfg=None):
        guard = monitor.SafetyGuard(cfg or self.config(), Mock())
        guard._run = Mock(return_value=(True, "mock only"))
        return guard

    def test_recovery_pending_confirmation_never_runs_shutdown(self):
        cfg = self.config()
        machine = monitor.Machine(cfg, Mock())
        machine.feed(monitor.Metrics(ac_line=False, soc=95), 1000)
        current = monitor.Metrics(ac_line=True, soc=5)
        machine.feed(current, 1010, fresh=True)
        self.assertIs(machine.grid_on, False)
        guard = self.guard(cfg)
        self.assertIsNone(guard.check(current, machine.grid_on, fresh=True))
        guard._run.assert_not_called()
        self.assertFalse(guard.triggered)

    def test_online_never_triggers_even_if_confirmed_outage_requirement_is_disabled(self):
        for only_on_outage in (True, False):
            cfg = self.config()
            cfg.data["safety"]["only_on_outage"] = only_on_outage
            guard = self.guard(cfg)
            self.assertIsNone(guard.check(monitor.Metrics(ac_line=True, soc=5), False, fresh=True))
            guard._run.assert_not_called()

    def test_unknown_sample_or_confirmed_state_never_triggers(self):
        for metrics, confirmed in ((monitor.Metrics(soc=5), False),
                                   (monitor.Metrics(ac_line=False, soc=5), monitor.GridState.UNKNOWN)):
            guard = self.guard()
            self.assertIsNone(guard.check(metrics, confirmed, fresh=True))
            guard._run.assert_not_called()

    def test_stale_offline_sample_never_triggers(self):
        guard = self.guard()
        self.assertIsNone(guard.check(monitor.Metrics(ac_line=False, soc=5), False, fresh=False))
        guard._run.assert_not_called()
        self.assertFalse(guard.triggered)

    def test_missing_soc_high_soc_or_disabled_guard_never_triggers(self):
        for soc, enabled in ((None, True), (11, True), (5, False)):
            cfg = self.config()
            cfg.data["safety"]["auto_shutdown"] = enabled
            guard = self.guard(cfg)
            self.assertIsNone(guard.check(monitor.Metrics(ac_line=False, soc=soc), False, fresh=True))
            guard._run.assert_not_called()

    def test_successful_shutdown_is_reported_and_not_repeated(self):
        guard = self.guard()
        sample = monitor.Metrics(ac_line=False, soc=10)
        notice = guard.check(sample, False, fresh=True)
        self.assertTrue(guard.triggered)
        self.assertEqual(notice.kind, "shutdown")
        self.assertIn("已发出关机命令", notice.body)
        self.assertIsNone(guard.check(sample, False, fresh=True))
        guard._run.assert_called_once()

    def test_failed_shutdown_does_not_claim_countdown_and_can_retry_on_new_sample(self):
        guard = self.guard()
        guard._run.side_effect = [(False, "mock denied"), (True, "mock only")]
        sample = monitor.Metrics(ac_line=False, soc=5)
        failed = guard.check(sample, False, fresh=True)
        self.assertFalse(guard.triggered)
        self.assertIn("执行失败", failed.title)
        self.assertNotIn("已发出关机命令", failed.body)
        self.assertNotIn("秒后自动关机", failed.title)
        self.assertIsNone(guard.check(sample, False, fresh=False))
        self.assertEqual(guard._run.call_count, 1)
        succeeded = guard.check(sample, False, fresh=True)
        self.assertTrue(guard.triggered)
        self.assertIn("已发出关机命令", succeeded.body)
        self.assertEqual(guard._run.call_count, 2)

    def test_unexpected_runner_failure_does_not_latch_triggered(self):
        guard = self.guard()
        guard._run.side_effect = RuntimeError("mock runner failure")
        notice = guard.check(monitor.Metrics(ac_line=False, soc=5), False, fresh=True)
        self.assertFalse(guard.triggered)
        self.assertIn("执行失败", notice.title)

    def test_invalid_command_template_never_executes_or_latches(self):
        cfg = self.config()
        cfg.data["safety"]["command"] = "shutdown {missing}"
        guard = self.guard(cfg)
        notice = guard.check(monitor.Metrics(ac_line=False, soc=5), False, fresh=True)
        guard._run.assert_not_called()
        self.assertFalse(guard.triggered)
        self.assertIn("执行失败", notice.title)

    def test_only_on_outage_retains_confirmed_state_requirement(self):
        sample = monitor.Metrics(ac_line=False, soc=5)
        guard = self.guard()
        self.assertIsNone(guard.check(sample, True, fresh=True))
        guard._run.assert_not_called()
        cfg = self.config()
        cfg.data["safety"]["only_on_outage"] = False
        guard = self.guard(cfg)
        self.assertIsNotNone(guard.check(sample, True, fresh=True))
        guard._run.assert_called_once()

    def test_command_timeout_is_reported_as_failure_without_real_process(self):
        guard = monitor.SafetyGuard(self.config(), Mock())
        import subprocess
        with patch.object(monitor.subprocess, "run", side_effect=subprocess.TimeoutExpired("mock", 20)) as run:
            notice = guard.check(monitor.Metrics(ac_line=False, soc=5), False, fresh=True)
        run.assert_called_once()
        self.assertFalse(guard.triggered)
        self.assertIn("执行失败", notice.title)

    def test_main_loop_passes_explicit_fresh_evidence_to_guard(self):
        helper = confirmation.FreshConfirmationTests()
        cfg = helper.config()
        source = helper.fake_source([({"local_ac_line": 0, "soc": 5}, 1),
                                     ({"local_ac_line": 0, "soc": 5}, 1),
                                     ({"local_ac_line": 0, "soc": 5}, 2)])
        guard = types.SimpleNamespace(enabled=False, check=Mock(return_value=None))
        with patch.object(monitor, "SafetyGuard", return_value=guard):
            helper.run_loop(cfg, source, 3)
        self.assertEqual(guard.check.call_count, 2)
        self.assertTrue(all(call.kwargs == {"fresh": True} for call in guard.check.call_args_list))


if __name__ == "__main__":
    unittest.main()
