"""V2 监控服务协调层与观察者模式测试。"""

import tempfile
import unittest
from pathlib import Path
from ecoflow.models import GridState, LiveSnapshot, Metrics
from ecoflow.service.monitor import MonitorService
from ecoflow.state_machine import MonitorMachine
from ecoflow.storage.config import Config
from ecoflow.web.server import StatusBus


class TestMonitorService(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory()
        self.base_dir = Path(self.tmpdir.name)
        cfg_file = self.base_dir / "config.toml"
        cfg_file.write_text('["ecoflow"]\nsource = "heartbeat"\n["heartbeat"]\nenabled = true\n', encoding="utf-8")
        self.cfg = Config.load(cfg_file)

    def tearDown(self):
        self.tmpdir.cleanup()

    def test_observer_pattern(self):
        received_snapshots: list[LiveSnapshot] = []

        service = MonitorService(self.cfg, log_fn=lambda msg, lvl="INFO": None)
        service.add_observer(lambda snap: received_snapshots.append(snap))

        test_snap = LiveSnapshot(
            ts=1700000000.0,
            device="睿3",
            source="heartbeat",
            grid=True,
            grid_text="市电正常",
            soc=98.0,
            in_w=60.0,
            out_w=40.0,
            remain_min=200.0,
            remain_text="3h20m",
        )
        service._notify_observers(test_snap)

        self.assertEqual(len(received_snapshots), 1)
        snap = received_snapshots[0]
        self.assertEqual(snap.soc, 98.0)
        self.assertIs(snap.grid, True)
        self.assertEqual(snap.in_w, 60.0)

    def test_status_bus(self):
        bus = StatusBus(self.cfg)
        sm = MonitorMachine()
        sm.grid_on = True
        metrics = Metrics(soc=95, out_w=45.0, ac_in_w=55.0)

        bus.update(sm, metrics, "heartbeat", "睿3")
        with bus.lock:
            data = dict(bus.data)
        self.assertEqual(data["device"], "睿3")
        self.assertEqual(data["soc"], 95)

    def test_native_task_scheduler_query(self):
        import sys
        if sys.platform != "win32":
            return
        from ecoflow.service import task_scheduler
        status = task_scheduler.get_status()
        self.assertIsInstance(status, str)
        self.assertIn(status, ["Running", "Ready", "Disabled", "NotInstalled", "Unknown"])

    def test_native_windows_toast_dispatch(self):
        import sys
        if sys.platform != "win32":
            return
        from ecoflow.notify.windows_toast import show_toast
        ok, msg = show_toast("测试单元测试", "验证 WinRT 通知派发")
        self.assertIsInstance(ok, bool)
        self.assertIsInstance(msg, str)


if __name__ == "__main__":
    unittest.main()
