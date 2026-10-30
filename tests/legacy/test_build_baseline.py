import ast
import contextlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from build import sanitize

ROOT = Path(__file__).resolve().parents[1]


class BuildBaselineTests(unittest.TestCase):
    def test_required_modules_and_shared_build_resources_exist(self):
        tree = ast.parse((ROOT / "build/River3Monitor.spec").read_text(encoding="utf-8"))
        lists = {}
        for node in tree.body:
            if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
                name = node.targets[0].id
                if name in ("BUSINESS_MODULES", "SHARED_WITH_DATA_DIR"):
                    lists[name] = ast.literal_eval(node.value)
        required = lists["BUSINESS_MODULES"] + lists["SHARED_WITH_DATA_DIR"]
        required += ["app/main.py", "app/window.py", "app/core/runner.py", "app/core/context.py",
                     "app/core/config_store.py", "app/core/autostart.py", "app/resources.py",
                     "app/assets/app.ico", "app/assets/app.png", "build/installer.iss",
                     "build/rthook_pyside.py", "build/requirements.txt", "build/sanitize.py"]
        for name in required:
            with self.subTest(name=name):
                self.assertTrue((ROOT / name).is_file())
        for path in list((ROOT / "app").rglob("*.py")) + list(ROOT.glob("*.py")) + list((ROOT / "build").glob("*.py")):
            compile(path.read_text(encoding="utf-8"), str(path), "exec")

    @unittest.skipUnless(shutil.which("git"), "Git is needed to verify ignore rules")
    def test_private_data_is_ignored_and_build_inputs_are_not(self):
        with tempfile.TemporaryDirectory(prefix="river3-ignore-") as folder:
            base = Path(folder).resolve()
            shutil.copyfile(ROOT / ".gitignore", base / ".gitignore")
            subprocess.run(["git", "init", "-q", str(base)], check=True, capture_output=True)
            private = ["config.toml", "config.toml.bak", "logs/history.csv", "state/ble_user_id.txt",
                       "__pycache__/app.pyc", ".venv/Scripts/python.exe", "dist/River3Monitor.exe",
                       "build/_work/data", "build/innosetup.exe"]
            result = subprocess.run(["git", "-C", str(base), "check-ignore", "-z", "--stdin"],
                                    input="\0".join(private) + "\0", text=True, capture_output=True)
            self.assertEqual(set(filter(None, result.stdout.split("\0"))), set(private))
            public = ["config.example.toml", "app/main.py", "build/build.bat", "build/requirements.txt",
                      "build/River3Monitor.spec", "river3_fieldmap.json", "river3_ble_keydata.b64"]
            result = subprocess.run(["git", "-C", str(base), "check-ignore", "-z", "--stdin"],
                                    input="\0".join(public) + "\0", text=True, capture_output=True)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")

    @unittest.skipUnless(os.name == "nt", "Windows batch gate test")
    def test_failed_unit_tests_or_selftest_stop_before_build(self):
        source = (ROOT / "build/build.bat").read_bytes().decode("gbk").replace("\r\n", "\n")
        section = source.split("rem ---------- 2. 自检 ----------", 1)[1].split("rem ---------- 3. PyInstaller ----------", 1)[0]
        for unit_ok, selftest_code, expected in ((False, 0, 1), (True, 7, 1), (True, 0, 0)):
            with self.subTest(unit_ok=unit_ok, selftest_code=selftest_code), tempfile.TemporaryDirectory(prefix="river3-gate-") as folder:
                base = Path(folder).resolve()
                (base / "tests").mkdir()
                (base / "tests/test_gate.py").write_text(
                    "import unittest\nclass Gate(unittest.TestCase):\n    def test_gate(self):\n        self.assertTrue(" + repr(unit_ok) + ")\n", encoding="utf-8")
                (base / "ecoflow_monitor.py").write_text("raise SystemExit(" + str(selftest_code) + ")\n", encoding="utf-8")
                command = '@echo off\nset "PY=' + sys.executable + '"\n' + section + '\necho BUILD_CONTINUED\nexit /b 0\n'
                batch = base / "gate.cmd"
                batch.write_bytes(command.replace("\n", "\r\n").encode("gbk"))
                result = subprocess.run(["cmd.exe", "/d", "/c", str(batch)], cwd=base,
                                        capture_output=True, text=True, errors="replace", timeout=15)
                self.assertEqual(result.returncode, expected)
                self.assertEqual("BUILD_CONTINUED" in result.stdout, expected == 0)

    @unittest.skipUnless(os.name == "nt", "Windows batch gate test")
    def test_pyinstaller_or_missing_compiler_failure_returns_nonzero(self):
        import re
        source = (ROOT / "build/build.bat").read_bytes().decode("gbk").replace("\r\n", "\n")
        guards = [
            ('set "PYINSTALLER_RC=7"', re.search(r'if not "%PYINSTALLER_RC%"=="0" \(.*?^\)', source, re.S | re.M).group()),
            ('set "ISCC="', re.search(r'if not defined ISCC \(\n  echo\..*?^\)', source, re.S | re.M).group()),
        ]
        for setup, guard in guards:
            with self.subTest(setup=setup), tempfile.TemporaryDirectory(prefix="river3-compiler-gate-") as folder:
                batch = Path(folder).resolve() / "gate.cmd"
                batch.write_bytes(('@echo off\n' + setup + '\n' + guard + '\necho BUILD_CONTINUED\nexit /b 0\n').replace("\n", "\r\n").encode("gbk"))
                result = subprocess.run(["cmd.exe", "/d", "/c", str(batch)], cwd=batch.parent,
                                        capture_output=True, text=True, errors="replace", timeout=15)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("BUILD_CONTINUED", result.stdout)


class BuildPrivacyGateTests(unittest.TestCase):
    def test_lists_and_webhook_urls_are_included_in_sensitive_value_matching(self):
        self.assertEqual(sanitize._walk({"device": [{"sn": "DUMMY-SERIAL"}],
                                         "push": {"webhook": {"url": "https://example.invalid/dummy"}}}),
                         ["DUMMY-SERIAL", "https://example.invalid/dummy"])

    def test_malformed_private_config_stops_validation(self):
        with tempfile.TemporaryDirectory(prefix="river3-privacy-") as folder:
            config = Path(folder).resolve() / "config.toml"
            config.write_text("[broken", encoding="utf-8")
            with patch.object(sanitize, "REAL_CONFIG", config):
                with self.assertRaises(ValueError):
                    sanitize.collect_secrets()

    def test_failed_decryption_stops_validation(self):
        with tempfile.TemporaryDirectory(prefix="river3-privacy-") as folder:
            config = Path(folder).resolve() / "config.toml"
            config.write_text('[ecoflow]\napp_password="dpapi:dummy"\n', encoding="utf-8")
            with patch.object(sanitize, "REAL_CONFIG", config), patch("ecoflow_secrets.unprotect", return_value=""):
                with self.assertRaises(ValueError):
                    sanitize.collect_secrets()

    def test_missing_distribution_does_not_pass_even_without_private_config(self):
        with tempfile.TemporaryDirectory(prefix="river3-privacy-") as folder:
            with patch.object(sanitize, "DIST", Path(folder).resolve() / "missing"):
                with self.assertRaises(ValueError):
                    sanitize.verify([])

    def test_forbidden_residue_is_detected_without_known_secrets(self):
        with tempfile.TemporaryDirectory(prefix="river3-privacy-") as folder:
            dist = Path(folder).resolve()
            (dist / "config.toml").write_text("dummy", encoding="utf-8")
            with patch.object(sanitize, "DIST", dist):
                self.assertTrue(sanitize.verify([]))

    def test_sensitive_hit_does_not_echo_value_in_diagnostics(self):
        with tempfile.TemporaryDirectory(prefix="river3-privacy-") as folder:
            dist = Path(folder).resolve()
            (dist / "module.py").write_text("DUMMY-PRIVATE-TOKEN", encoding="utf-8")
            with patch.object(sanitize, "DIST", dist):
                hits = sanitize.verify(["DUMMY-PRIVATE-TOKEN"])
            self.assertEqual(len(hits), 1)
            self.assertNotIn("DUMMY-PRIVATE-TOKEN", hits[0])

    def test_gate_failure_returns_nonzero(self):
        with contextlib.redirect_stdout(io.StringIO()), patch.object(sanitize, "clean", return_value=[]), \
             patch.object(sanitize, "collect_secrets", side_effect=ValueError("dummy error")):
            self.assertEqual(sanitize.main(), 1)

    def test_no_known_secrets_is_reported_as_skipped_matching(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output), patch.object(sanitize, "clean", return_value=[]), \
             patch.object(sanitize, "collect_secrets", return_value=[]), patch.object(sanitize, "verify", return_value=[]):
            self.assertEqual(sanitize.main(), 0)
        self.assertIn("未执行敏感值文本匹配", output.getvalue())


if __name__ == "__main__":
    unittest.main()
