import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class LoggerIsolationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="river3_logger_test_")
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.clock = patch.object(monitor, "now_str", return_value="TEST")
        self.clock.start()
        self.addCleanup(self.clock.stop)

    def logger(self, filename="monitor.log"):
        cfg = monitor.Config({"monitor": {"log_file": filename}}, self.base)
        return monitor.Logger(cfg)

    def test_normal_output_preserves_format_and_file(self):
        logger = self.logger()
        with patch("builtins.print") as output:
            logger("sample", "WARN")
        output.assert_called_once_with("[TEST] WARN  sample", flush=True)
        self.assertEqual(logger.file.read_text(encoding="utf-8"), "[TEST] WARN  sample\n")

    def test_console_oserror_preserves_file(self):
        logger = self.logger()
        with patch("builtins.print", side_effect=OSError(22, "Invalid argument")) as output:
            logger("sample")
        output.assert_called_once()
        self.assertEqual(logger.file.read_text(encoding="utf-8"), "[TEST] INFO  sample\n")

    def test_broken_pipe_preserves_file(self):
        logger = self.logger()
        with patch("builtins.print", side_effect=BrokenPipeError("closed pipe")):
            logger("sample")
        self.assertIn("sample", logger.file.read_text(encoding="utf-8"))

    def test_closed_console_preserves_file(self):
        logger = self.logger()
        with patch("builtins.print", side_effect=ValueError("I/O operation on closed file")):
            logger("sample")
        self.assertIn("sample", logger.file.read_text(encoding="utf-8"))

    def test_encoding_fallback_preserves_original_file_text(self):
        logger = self.logger()
        error = UnicodeEncodeError("ascii", "中文", 0, 1, "unsupported")
        with patch.object(monitor.sys, "stdout", Mock(encoding="ascii")):
            with patch("builtins.print", side_effect=[error, None]) as output:
                logger("中文")
        self.assertEqual(output.call_count, 2)
        self.assertEqual(output.call_args.args[0], "[TEST] INFO  ??")
        self.assertIn("中文", logger.file.read_text(encoding="utf-8"))

    def test_failed_encoding_fallback_preserves_file(self):
        logger = self.logger()
        error = UnicodeEncodeError("ascii", "中文", 0, 1, "unsupported")
        with patch("builtins.print", side_effect=[error, OSError("fallback failed")]) as output:
            logger("中文")
        self.assertEqual(output.call_count, 2)
        self.assertIn("中文", logger.file.read_text(encoding="utf-8"))

    def test_file_open_failure_preserves_console(self):
        logger = self.logger()
        with patch.object(Path, "open", side_effect=PermissionError("denied")):
            with patch("builtins.print") as output:
                logger("sample")
        output.assert_called_once_with("[TEST] INFO  sample", flush=True)

    def test_file_write_failure_preserves_console(self):
        logger = self.logger()
        handle = Mock()
        handle.write.side_effect = OSError("disk full")
        context = Mock()
        context.__enter__ = Mock(return_value=handle)
        context.__exit__ = Mock(return_value=False)
        with patch.object(Path, "open", return_value=context):
            with patch("builtins.print") as output:
                logger("sample")
        output.assert_called_once()
        context.__exit__.assert_called_once()

    def test_file_encoding_failure_preserves_console(self):
        logger = self.logger()
        handle = Mock()
        handle.write.side_effect = UnicodeEncodeError("utf-8", "x", 0, 1, "invalid text")
        context = Mock()
        context.__enter__ = Mock(return_value=handle)
        context.__exit__ = Mock(return_value=False)
        with patch.object(Path, "open", return_value=context):
            with patch("builtins.print") as output:
                logger("sample")
        output.assert_called_once()

    def test_directory_creation_failure_preserves_console(self):
        with patch.object(Path, "mkdir", side_effect=PermissionError("denied")):
            logger = self.logger("missing/monitor.log")
        with patch("builtins.print") as output:
            logger("sample")
        output.assert_called_once()

    def test_both_outputs_fail_without_recursive_logging(self):
        logger = self.logger()
        with patch.object(Path, "open", side_effect=PermissionError("denied")):
            with patch("builtins.print", side_effect=OSError("stdout failed")) as output:
                logger("sample")
        output.assert_called_once()

    def test_disabled_file_still_contains_console_failure(self):
        logger = self.logger("")
        self.assertIsNone(logger.file)
        with patch("builtins.print", side_effect=OSError("stdout failed")):
            logger("sample")


if __name__ == "__main__":
    unittest.main()
