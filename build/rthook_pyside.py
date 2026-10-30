"""PyInstaller 运行时钩子：在导入 PySide6 之前把 Qt 相关 DLL 目录加入搜索路径。

Python 3.14 + PySide6 6.11 打包后曾出现
`ImportError: DLL load failed while importing QtCore: 找不到指定的程序`，
原因是 Qt6*.dll / shiboken6 所在目录没有进入 DLL 搜索路径。
"""

import os
import sys

try:
    base = sys._MEIPASS  # type: ignore[attr-defined]
except Exception:
    base = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

for relative in ("PySide6", "shiboken6", "PySide6/plugins", "PySide6/plugins/platforms"):
    path = os.path.join(base, *relative.split("/"))
    if os.path.isdir(path):
        try:
            os.add_dll_directory(path)
        except Exception:
            pass
        os.environ["PATH"] = path + os.pathsep + os.environ.get("PATH", "")
