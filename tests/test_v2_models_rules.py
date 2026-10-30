"""V2 核心数据模型与电网规则测试。"""

import unittest
from ecoflow.models import GridState, LiveSnapshot, Metrics, Notice, grid_wire_value
from ecoflow.rules import (
    estimate_runtime_minutes,
    evaluate_grid,
    extract_metrics,
    format_duration,
    format_minutes,
)


class TestModelsAndRules(unittest.TestCase):
    def test_grid_wire_value(self):
        self.assertIs(grid_wire_value(GridState.ONLINE), True)
        self.assertIs(grid_wire_value(True), True)
        self.assertIs(grid_wire_value(GridState.OFFLINE), False)
        self.assertIs(grid_wire_value(False), False)
        self.assertIsNone(grid_wire_value(GridState.UNKNOWN))
        self.assertIsNone(grid_wire_value(None))

    def test_metrics_extraction_candidates(self):
        raw = {
            "pd.soc": 85,
            "pd.wattsOutSum": 65.5,
            "pd.wattsInSum": 0.0,
            "pd.remainTime": 180,
            "inv.acInVol": 220.0,
        }
        m = extract_metrics(raw)
        self.assertEqual(m.soc, 85)
        self.assertEqual(m.out_w, 65.5)
        self.assertEqual(m.in_sum_w, 0.0)
        self.assertEqual(m.remain_min, 180)
        self.assertEqual(m.ac_in_vol, 220.0)

    def test_evaluate_grid_auto_rule(self):
        # 1. 正常输入功率
        m_normal = Metrics(ac_in_w=50.0, out_w=40.0, soc=80)
        self.assertIs(evaluate_grid(m_normal, rule="auto"), True)

        # 2. 停电（输入为0且正在放电）
        m_outage = Metrics(ac_in_w=0.0, in_sum_w=0.0, out_w=50.0, soc=75, chg_state=1)
        self.assertIs(evaluate_grid(m_outage, rule="auto"), False)

        # 3. 满电无输入且无负载
        m_ceiling = Metrics(ac_in_w=0.0, in_sum_w=0.0, out_w=0.0, soc=100, chg_state=0)
        self.assertIs(evaluate_grid(m_ceiling, rule="auto"), True)

    def test_evaluate_grid_voltage_rule(self):
        m_hi = Metrics(ac_in_vol=225.0)
        m_lo = Metrics(ac_in_vol=40.0)
        self.assertIs(evaluate_grid(m_hi, rule="ac_vol", ac_vol_threshold=100.0), True)
        self.assertIs(evaluate_grid(m_lo, rule="ac_vol", ac_vol_threshold=100.0), False)

    def test_estimate_runtime_minutes(self):
        # 245Wh 电池，75% 电量，扣除 5% 下限底线 -> (245 * 0.70 / 50) * 60 = 205.8 分钟
        m = Metrics(soc=75, out_w=50.0, ac_in_w=0.0)
        est = estimate_runtime_minutes(m, capacity_wh=245.0)
        self.assertIsNotNone(est)
        self.assertAlmostEqual(est, 205.8, delta=1.0)

        # 若设置 fallback_floor=0.0 -> (245 * 0.75 / 50) * 60 = 220.5 分钟
        est_zero_floor = estimate_runtime_minutes(m, capacity_wh=245.0, fallback_floor=0.0)
        self.assertAlmostEqual(est_zero_floor, 220.5, delta=1.0)

        # 正在充电时，放电续航返回 None
        m_charging = Metrics(soc=50, out_w=30.0, ac_in_w=100.0)
        self.assertIsNone(estimate_runtime_minutes(m_charging, capacity_wh=245.0))

        # 零负载返回 None
        m_idle = Metrics(soc=50, out_w=0.0, ac_in_w=0.0)
        self.assertIsNone(estimate_runtime_minutes(m_idle, capacity_wh=245.0))

    def test_formatting_helpers(self):
        self.assertEqual(format_minutes(150), "2 小时 30 分钟")
        self.assertEqual(format_minutes(45), "45 分钟")
        self.assertEqual(format_duration(50), "50 秒")


if __name__ == "__main__":
    unittest.main()
