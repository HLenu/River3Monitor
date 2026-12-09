"""V2 存储层测试：TOML 配置合并、Windows DPAPI 加解密、历史 CSV 与状态持久化。"""

import csv
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch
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

    def test_history_integrates_power_over_two_hours(self):
        csv_path = self.base_dir / "history.csv"
        with csv_path.open("w", encoding="utf-8", newline="") as fh:
            writer = csv.DictWriter(fh, history.CSV_HEADER)
            writer.writeheader()
            for ts in range(1, 7202, 10):
                writer.writerow({"ts": ts, "out_w": 100})
            writer.writerow({"ts": 86400, "out_w": 900})
        self.assertEqual(history.summarize(csv_path, hours=0)["est_wh"], 200.0)

    def test_read_last_row_seeks_past_header_and_expands_for_long_row(self):
        csv_path = self.base_dir / "history.csv"
        self.assertIsNone(history.read_last_row(csv_path))
        device = '睿3, "备用"\n' + 'x' * 9000 + '\n末行'
        with csv_path.open("w", encoding="utf-8", newline="") as fh:
            writer = csv.DictWriter(fh, history.CSV_HEADER)
            writer.writeheader()
            writer.writerow({"ts": 1, "device": "old"})
            writer.writerow({"ts": 2, "device": device, "soc": 85})
            fh.write("\r\n\r\n")
        row = history.read_last_row(csv_path)
        self.assertEqual((row["ts"], row["device"], row["soc"]), ("2", device, "85"))

    def test_web_and_apprise_secrets_roundtrip(self):
        config = {"web": {"token": "secret"}, "push": {"apprise": {"urls": ["ntfy://private", "", "mail://private"]}}}
        with patch.object(secrets, "protect", side_effect=lambda value, strict: f"dpapi:{value}") as protect:
            secrets.encrypt_config_dict(config, strict=True)
        self.assertTrue(all(call.kwargs["strict"] for call in protect.call_args_list))
        self.assertEqual(config["web"]["token"], "dpapi:secret")
        self.assertEqual(config["push"]["apprise"]["urls"], ["dpapi:ntfy://private", "", "dpapi:mail://private"])
        with patch.object(secrets, "unprotect", side_effect=lambda value: value.removeprefix("dpapi:")):
            secrets.decrypt_config_dict(config)
        self.assertEqual(config["web"]["token"], "secret")
        self.assertEqual(config["push"]["apprise"]["urls"], ["ntfy://private", "", "mail://private"])

    def test_config_save_preserves_file_on_dpapi_failure(self):
        cfg_path = self.base_dir / "config.toml"
        cfg_path.write_text('[web]\ntoken = "original"\n', encoding="utf-8")
        cfg = Config.load(cfg_path)
        protect_data = Mock()
        windll = SimpleNamespace(crypt32=SimpleNamespace(CryptProtectData=protect_data))
        with patch.object(secrets, "available", return_value=True), patch.object(secrets.ctypes, "windll", windll, create=True):
            for failure in (False, OSError("DPAPI unavailable")):
                with self.subTest(failure=failure):
                    if isinstance(failure, Exception):
                        protect_data.side_effect = failure
                    else:
                        protect_data.return_value = failure
                    with self.assertRaisesRegex(RuntimeError, "DPAPI 加密失败"):
                        cfg.save(cfg_path)
                    self.assertIn('token = "original"', cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(protect_data.call_count, 2)

    def test_state_persistence(self):
        st = {"last_grid": "outage", "last_soc": 82}
        with patch("ecoflow.storage.config.os.replace", wraps=os.replace) as replace:
            state.save_state(self.base_dir, st)
        source, target = replace.call_args.args
        self.assertEqual(source.parent, target.parent)
        self.assertNotEqual(source, target)
        self.assertFalse(source.exists())
        with patch("ecoflow.storage.config.os.replace", side_effect=OSError("replace failed")), self.assertLogs(state.__name__, "WARNING"):
            state.save_state(self.base_dir, {"last_soc": 0})
        self.assertEqual(list(target.parent.iterdir()), [target])
        loaded = state.load_state(self.base_dir)
        self.assertEqual(loaded.get("last_grid"), "outage")
        self.assertEqual(loaded.get("last_soc"), 82)


if __name__ == "__main__":
    unittest.main()
