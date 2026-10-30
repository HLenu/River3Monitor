"""V2 CLI 入口与 GUI 无头环境实例化测试。"""

import os
import unittest
from ecoflow.cli import run_cli


class TestGuiHeadless(unittest.TestCase):
    def test_gui_headless_initialization(self):
        # 设置 Qt 为离屏无头模式，避免在 CI/控制台抛出 display 错误
        os.environ["QT_QPA_PLATFORM"] = "offscreen"
        from PySide6.QtWidgets import QApplication
        from app.window import MainWindow

        app = QApplication.instance() or QApplication([])
        win = MainWindow()
        self.assertIsNotNone(win)
        self.assertEqual(win.dashboard.events.count(), 0)
        # 模拟关闭窗口释放资源
        win.close()


class TestCliCommands(unittest.TestCase):
    def test_cli_selftest(self):
        # 运行 selftest 确保核心逻辑自检通过
        code = run_cli(["selftest"])
        self.assertEqual(code, 0)

    def test_cli_doctor_and_fix(self):
        # 验证一键体检与自动修复不抛异常、不导致程序闪退
        code = run_cli(["doctor", "--no-notify"])
        self.assertIn(code, (0, 1))
        code_fix = run_cli(["doctor", "--fix", "--no-notify"])
        self.assertIn(code_fix, (0, 1))

    def test_cli_probe_trailing_config(self):
        # 验证带有尾随 --config 的 probe 子命令正常解析执行
        code = run_cli(["probe", "--no-notify", "--config", "config.toml"])
        self.assertIn(code, (0, 1, 2))


if __name__ == "__main__":
    unittest.main()
