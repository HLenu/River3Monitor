"""V2 安全关机逻辑与演练测试（杜绝执行真实关机）。"""

import unittest
from unittest.mock import Mock, patch
from ecoflow.models import Metrics
from ecoflow.service.safety import SafetyGuard, cancel_shutdown


class TestSafetyShutdown(unittest.TestCase):
    def test_shutdown_trigger_conditions(self):
        log_records = []
        cfg = {
            "safety": {
                "auto_shutdown": True,
                "shutdown_at_soc": 15.0,
                "only_on_outage": True,
                "grace_seconds": 60,
            },
            "monitor": {
                "grid_rule": "auto",
            },
        }

        guard = SafetyGuard(
            cfg,
            log_fn=lambda msg, lvl="INFO": log_records.append((lvl, msg)),
            dry_run=True,
        )

        # 1. 市电正常时，电量低不应触发自动关机
        m_normal_low = Metrics(soc=10, ac_in_w=100.0)
        notice = guard.check(m_normal_low, grid_on=True, fresh=True)
        self.assertIsNone(notice)
        self.assertFalse(guard.triggered)

        # 2. 停电状态且电量跌破阈值 (10% <= 15%) -> 触发关机演练
        m_outage_low = Metrics(soc=10, ac_in_w=0.0, in_sum_w=0.0, out_w=50.0, chg_state=1)
        self.assertIsNone(guard.check(m_outage_low, grid_on=False, fresh=True))
        notice = guard.check(m_outage_low, grid_on=False, fresh=True)
        self.assertIsNotNone(notice)
        self.assertTrue(guard.triggered)
        self.assertIn("关机", notice.title)
        # 验证 Dry-Run 被记录在日志中
        self.assertTrue(any("DRY-RUN" in msg or "模拟执行" in msg for _, msg in log_records))

        # 3. 再次检查不应重复触发
        notice_again = guard.check(m_outage_low, grid_on=False, fresh=True)
        self.assertIsNone(notice_again)

    @patch("subprocess.run")
    def test_cancel_shutdown(self, mock_run):
        mock_proc = Mock()
        mock_proc.returncode = 0
        mock_proc.stdout = "A system shutdown has been cancelled."
        mock_proc.stderr = ""
        mock_run.return_value = mock_proc

        ret = cancel_shutdown(log_fn=lambda msg, lvl="INFO": None)
        self.assertEqual(ret, 0)
        self.assertTrue(mock_run.called)
        cmd_called = mock_run.call_args[0][0]
        self.assertIn("shutdown /a", cmd_called)


if __name__ == "__main__":
    unittest.main()
