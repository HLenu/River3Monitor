"""V2 存储层测试：TOML 配置合并、Windows DPAPI 加解密、历史 CSV 与状态持久化。"""

import tempfile
import unittest
from pathlib import Path
from ecoflow.storage import history, secrets, state
from ecoflow.storage.config import DEFAULT_CONFIG, Config


class TestStorage(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory()
        self.base_dir = Path(self.tmpdir.name)

    def tearDown(self):
        self.tmpdir.cleanup()

    def test_config_deep_merge_and_defaults(self):
        cfg_file = self.base_dir / "config.toml"
        cfg_file.write_text('["ecoflow"]\nsource = "ble"\ndevice_sn = "TEST123456"\n', encoding="utf-8")

        cfg = Config.load(cfg_file)
        self.assertEqual(cfg.source, "ble")
        self.assertEqual(cfg.device_sn, "TEST123456")
        self.assertEqual(cfg.get("monitor.confirm_samples"), DEFAULT_CONFIG["monitor"]["confirm_samples"])

    def test_dpapi_secrets_roundtrip(self):
        if not secrets.available():
            self.skipTest("当前环境不支持 Windows DPAPI")
        raw_secret = "MyP@ssw0rd!123"
        encrypted = secrets.encrypt_string(raw_secret)
        self.assertTrue(encrypted.startswith("dpapi:"))
        self.assertNotEqual(encrypted, raw_secret)

        decrypted = secrets.decrypt_string(encrypted)
        self.assertEqual(decrypted, raw_secret)

    def test_history_csv_and_summary(self):
        csv_path = self.base_dir / "logs" / "history.csv"

        # 追加两条测试记录
        history.append_sample(self.base_dir, None, "睿3", "ble", "1", 95.0, 50.0, 60.0, 180.0, 28, path=csv_path)
        history.append_sample(self.base_dir, None, "睿3", "ble", "0", 90.0, 80.0, 0.0, 120.0, 30, path=csv_path)

        rows = history.load_rows(csv_path)
        self.assertEqual(len(rows), 2)
        self.assertEqual(float(rows[0]["soc"]), 95.0)
        self.assertEqual(float(rows[1]["soc"]), 90.0)

        summary = history.summarize(csv_path, hours=24)
        self.assertEqual(summary["rows"], 2)
        self.assertEqual(summary["soc_min"], 90.0)
        self.assertEqual(summary["soc_last"], 90.0)

    def test_state_persistence(self):
        st = {"last_grid": "outage", "last_soc": 82}
        state.save_state(self.base_dir, st)
        loaded = state.load_state(self.base_dir)
        self.assertEqual(loaded.get("last_grid"), "outage")
        self.assertEqual(loaded.get("last_soc"), 82)


if __name__ == "__main__":
    unittest.main()
