"""V2 状态机状态转换、防抖、低电量与离线测试。"""

import unittest
from ecoflow.models import GridState, Metrics
from ecoflow.state_machine import MonitorMachine


class TestStateMachine(unittest.TestCase):
    def test_grid_transition_and_debounce(self):
        sm = MonitorMachine(confirm_samples=2, low_battery_thresholds=[50, 20])
        now = 1000.0

        # 初始未确认状态
        self.assertEqual(sm.grid_on, GridState.UNKNOWN)

        # 第 1 次市电正常采样 -> 初始化基线状态为在线
        m_normal = Metrics(ac_in_w=60.0, soc=90)
        notices = sm.feed(m_normal, now, fresh=True)
        self.assertEqual(len(notices), 0)
        self.assertEqual(sm.grid_on, True)

        # 出现 1 次停电采样 -> 处于防抖 pending 中，状态未改变
        m_outage = Metrics(ac_in_w=0.0, in_sum_w=0.0, out_w=40.0, soc=90, chg_state=1)
        notices = sm.feed(m_outage, now + 10, fresh=True)
        self.assertEqual(len(notices), 0)
        self.assertEqual(sm.grid_on, True)
        self.assertEqual(sm.pending, 1)

        # 第 2 次停电采样 -> 达到 confirm_samples=2，确认停电，触发停电通知
        notices = sm.feed(m_outage, now + 20, fresh=True)
        self.assertEqual(sm.grid_on, False)
        outage_notice = next((n for n in notices if n.kind == "outage"), None)
        self.assertIsNotNone(outage_notice)

        # 停电期间电量下降到 50% -> 触发 50% 告警
        m_low50 = Metrics(ac_in_w=0.0, in_sum_w=0.0, out_w=40.0, soc=50, chg_state=1)
        notices = sm.feed(m_low50, now + 60, fresh=True)
        low_notice = next((n for n in notices if n.kind == "low_battery"), None)
        self.assertIsNotNone(low_notice)
        self.assertIn("50%", low_notice.title)

        # 再次送入 50% 不应重复触发告警
        notices = sm.feed(m_low50, now + 70, fresh=True)
        self.assertEqual(len(notices), 0)

        # 市电恢复：第 1 次
        notices = sm.feed(m_normal, now + 100, fresh=True)
        self.assertEqual(len(notices), 0)
        self.assertEqual(sm.grid_on, False)

        # 市电恢复：第 2 次确认恢复，触发恢复通知
        notices = sm.feed(m_normal, now + 110, fresh=True)
        self.assertEqual(sm.grid_on, True)
        recover_notice = next((n for n in notices if n.kind == "recovery"), None)
        self.assertIsNotNone(recover_notice)

    def test_offline_streak(self):
        sm = MonitorMachine(notify_device_offline_after=3)
        now = 1000.0
        # 初始确认正常
        m_normal = Metrics(ac_in_w=60.0, soc=90)
        sm.feed(m_normal, now, fresh=True)

        # 连续 2 次读取失败（metrics=None）
        sm.feed(None, now + 10, fresh=False)
        sm.feed(None, now + 20, fresh=False)
        self.assertEqual(sm.offline_streak, 2)
        self.assertFalse(sm.offline_alerted)

        # 第 3 次失败触发离线告警
        notices = sm.feed(None, now + 30, fresh=False)
        self.assertEqual(sm.offline_streak, 3)
        self.assertTrue(sm.offline_alerted)
        self.assertTrue(any(n.kind == "device_offline" for n in notices))


if __name__ == "__main__":
    unittest.main()
