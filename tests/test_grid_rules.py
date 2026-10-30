import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class ExplicitGridRuleTests(unittest.TestCase):
    def verdict(self, metrics, rule):
        return metrics.grid_on(rule, 100, 5)

    def test_voltage_rule_uses_voltage_even_when_power_fields_exist(self):
        for power in ({"ac_in_w": 0}, {"in_sum_w": 0}, {"ac_in_w": 200, "in_sum_w": 200}):
            for voltage, expected in ((0, False), (99.9, False), (100, True), (224, True)):
                with self.subTest(power=power, voltage=voltage):
                    m = monitor.Metrics(ac_in_vol=voltage, chg_state=1, **power)
                    self.assertIs(self.verdict(m, "ac_vol"), expected)

    def test_voltage_rule_without_voltage_does_not_fall_back(self):
        self.assertIs(self.verdict(monitor.Metrics(ac_in_w=200, chg_state=2), "ac_vol"), monitor.GridState.UNKNOWN)

    def test_local_ac_signal_retains_priority_over_explicit_rules(self):
        for rule in ("auto", "ac_vol", "ac_power", "chg_state"):
            for online in (True, False):
                with self.subTest(rule=rule, online=online):
                    m = monitor.Metrics(ac_line=online, ac_in_vol=224, ac_in_w=200, chg_state=2)
                    self.assertIs(self.verdict(m, rule), online)

    def test_power_rule_preserves_existing_idle_and_ceiling_behaviors(self):
        for m in (monitor.Metrics(ac_in_w=0, chg_state=0, soc=100),
                  monitor.Metrics(ac_in_w=0, chg_state=1, soc=95, max_chg_soc=80)):
            with self.subTest(metrics=m):
                self.assertIs(self.verdict(m, "ac_power"), True)
        self.assertIs(self.verdict(monitor.Metrics(ac_in_w=0, chg_state=1), "ac_power"), False)

    def test_charge_rule_preserves_existing_behavior(self):
        for state, expected in ((0, True), (1, False), (2, True)):
            self.assertIs(self.verdict(monitor.Metrics(chg_state=state, ac_in_w=200), "chg_state"), expected)

    def test_auto_retains_power_and_discharge_priority_over_voltage(self):
        m = monitor.Metrics(ac_in_vol=224, ac_in_w=0, chg_state=1, soc=60, max_chg_soc=100)
        self.assertIs(self.verdict(m, "auto"), False)

    def test_outage_with_zero_ac_in_and_active_load(self):
        m = monitor.Metrics(ac_in_w=0, out_w=122, soc=98)
        self.assertIs(self.verdict(m, "auto"), False)

    def test_outage_with_zero_ac_vol(self):
        m = monitor.Metrics(ac_in_vol=0, ac_in_w=0, out_w=122, soc=98)
        self.assertIs(self.verdict(m, "auto"), False)


if __name__ == "__main__":
    unittest.main()
