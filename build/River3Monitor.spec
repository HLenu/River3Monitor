# -*- mode: python ; coding: utf-8 -*-
"""PyInstaller 打包配置（onedir）。

要点：
  · 业务模块（ecoflow_*.py / ble_tool.py）以「源码目录」形式一并收集，保持 CLI 可用
  · 资源文件（字段表 / 密钥表 / 图标）打进包内，源码与打包两种运行方式都能找到
  · bleak 依赖的 winrt-* 没有官方钩子，这里显式收集
  · 排除 PySide6 Addons（体积大头，本项目不需要）

用法：pyinstaller --clean --noconfirm build/River3Monitor.spec
"""

import sys
import os
import shutil
from pathlib import Path

from PyInstaller.utils.hooks import collect_submodules

PROJECT_DIR = Path(SPECPATH).resolve().parent      # noqa: F821  (SPECPATH 由 PyInstaller 注入)
APP_DIR = PROJECT_DIR / "app"

# ---- 依赖分析 -------------------------------------------------------------
hidden = [
    "PySide6.QtCore", "PySide6.QtGui", "PySide6.QtWidgets", "PySide6.QtSvg", "PySide6.QtSvgWidgets",
    "PySide6.QtNetwork", "PySide6.QtXml",
]
# 只收集真正用到的子模块；跳过 qfluentwidgets.multimedia（要 QtMultimedia）
# 与 qframelesswindow.webengine（要 QtWebEngine，200MB+）。
hidden += [m for m in collect_submodules("qfluentwidgets") if not m.startswith("qfluentwidgets.multimedia")]
hidden += [m for m in collect_submodules("qframelesswindow") if not m.startswith("qframelesswindow.webengine")]
hidden += collect_submodules("winrt")
hidden += collect_submodules("bleak")
hidden += collect_submodules("winrt.windows.devices.bluetooth")
try:
    hidden += collect_submodules("windows_toasts")
except Exception:
    pass
try:
    hidden += collect_submodules("apprise")
except Exception:
    pass
try:
    hidden += collect_submodules("win32com")
    hidden += collect_submodules("win32com.client")
    hidden += ["pythoncom", "pywintypes"]
except Exception:
    pass
hidden += [
    "darkdetect", "cryptography", "cryptography.hazmat.primitives.ciphers",
    "ecoflow", "ecoflow_monitor", "ecoflow_ble", "ecoflow_history", "ecoflow_web",
    "ecoflow_secrets", "ecoflow_doctor", "ble_tool",
    "windows_toasts", "apprise",
]
hidden += collect_submodules("ecoflow")

# 本项目只用 QtCore/QtGui/QtWidgets/QtSvg/QtXml + Windows 原生控件，
# 未使用 QML / Quick / WebEngine / 3D / 多媒体，排除后产物从 600MB+ 降到 200MB 以内。
QT_UNUSED = [
    "PySide6.QtQml", "PySide6.QtQuick", "PySide6.QtQuickWidgets", "PySide6.QtQuickControls2",
    "PySide6.QtQuick3D", "PySide6.QtQuickTest", "PySide6.QtQmlModels", "PySide6.QtQmlCore",
    "PySide6.QtQmlMeta", "PySide6.QtQmlWorkerScript", "PySide6.QtQmlNetwork",
    "PySide6.QtWebEngineCore", "PySide6.QtWebEngineWidgets", "PySide6.QtWebEngineQuick",
    "PySide6.QtWebEngineQuickDelegatesQml", "PySide6.QtWebChannel", "PySide6.QtWebSockets",
    "PySide6.QtWebView", "PySide6.QtWebViewQuick",
    "PySide6.QtMultimedia", "PySide6.QtMultimediaWidgets", "PySide6.QtMultimediaQuick",
    "PySide6.QtSpatialAudio", "PySide6.QtTextToSpeech",
    "PySide6.QtCharts", "PySide6.QtChartsQml", "PySide6.QtDataVisualization",
    "PySide6.QtDataVisualizationQml", "PySide6.QtGraphs",
    "PySide6.QtPdf", "PySide6.QtPdfQuick", "PySide6.QtPdfWidgets",
    "PySide6.Qt3DCore", "PySide6.Qt3DRender", "PySide6.Qt3DInput", "PySide6.Qt3DLogic",
    "PySide6.Qt3DAnimation", "PySide6.Qt3DExtras",
    "PySide6.QtBluetooth", "PySide6.QtNfc", "PySide6.QtSerialPort",
    "PySide6.QtPositioning", "PySide6.QtPositioningQuick", "PySide6.QtLocation",
    "PySide6.QtSensors", "PySide6.QtSensorsQuick", "PySide6.QtRemoteObjects",
    "PySide6.QtScxml", "PySide6.QtStateMachine", "PySide6.QtSql", "PySide6.QtTest",
    "PySide6.QtDesigner", "PySide6.QtHelp", "PySide6.QtUiTools",
    "PySide6.QtVirtualKeyboard", "PySide6.QtVirtualKeyboardQml",
    "PySide6.QtVirtualKeyboardSettings", "PySide6.QtLabsAnimation",
    "PySide6.QtLabsPlatform", "PySide6.QtLabsQmlModels", "PySide6.QtLabsSettings",
    "PySide6.QtLabsStyleKit", "PySide6.QtShaderTools", "PySide6.QtConcurrent",
    "PySide6.QtOpenGL", "PySide6.QtOpenGLWidgets",
]
excludes = QT_UNUSED + [
    "matplotlib", "numpy", "pandas", "tkinter", "PIL", "scipy", "pytest", "IPython",
    "qfluentwidgets.multimedia", "qframelesswindow.webengine",
]

# ---- 打包内容 -------------------------------------------------------------
# 业务模块随包分发（保证 `River3Monitor.exe run/doctor/...` 与蓝牙工具可用）
BUSINESS_MODULES = [
    "ecoflow_monitor.py", "ecoflow_ble.py", "ecoflow_history.py", "ecoflow_web.py",
    "ecoflow_secrets.py", "ecoflow_doctor.py", "ble_tool.py", "tools_build_fieldmap.py",
]

datas = [
    (str(PROJECT_DIR / "river3_fieldmap.json"), "."),
    (str(PROJECT_DIR / "river3_ble_keydata.b64"), "."),
    (str(PROJECT_DIR / "config.example.toml"), "."),
    (str(PROJECT_DIR / "README.md"), "."),
    (str(PROJECT_DIR / "ecoflow"), "ecoflow"),
    (str(PROJECT_DIR / "app" / "assets"), "app/assets"),
    (str(PROJECT_DIR / "esp8266_heartbeat.ino"), "."),
    (str(PROJECT_DIR / "hb_sender.py"), "."),
    (str(PROJECT_DIR / "hb_sender.ps1"), "."),
    (str(PROJECT_DIR / "install_task.ps1"), "."),
] + [(str(PROJECT_DIR / name), ".") for name in BUSINESS_MODULES]

hiddenimports = sorted(set(hidden))

block_cipher = None

a = Analysis(  # noqa: F821
    [str(APP_DIR / "main.py")],
    pathex=[str(PROJECT_DIR)],
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[str(PROJECT_DIR / "build" / "rthook_pyside.py")],
    excludes=excludes,
    win_no_prefer_redirects=False,
    win_private_assemblies=False,
    cipher=block_cipher,
    noarchive=False,
)

pyz = PYZ(a.pure, a.zipped_data, cipher=block_cipher)  # noqa: F821

exe = EXE(  # noqa: F821
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name="River3Monitor",
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=False,
    disable_windowed_traceback=False,
    icon=str(APP_DIR / "assets" / "app.ico"),
)

coll = COLLECT(  # noqa: F821
    exe,
    a.binaries,
    a.zipfiles,
    a.datas,
    strip=False,
    upx=False,
    upx_exclude=[],
    name="River3Monitor",
)


# ---- 依赖污染守卫 ---------------------------------------------------------
# 教训：构建机的 PATH 里若存在第三方运行时目录（Codex 内置 poppler、PyCharm、node 等），
# PyInstaller 会按文件名把它们的 DLL 当作依赖收进产物，放到 _internal 后**遮蔽 System32**，
# 造成「ImportError: DLL load failed while importing QtCore: 找不到指定的程序(127)」。
# 这里显式检查：命中即中止打包，绝不产出坏包。
_POLLUTION_MARKERS = ("poppler", "codex-runtimes", "pycharm", "nodejs", "node_modules")
_NEVER_BUNDLE = {"icuuc.dll", "icuin.dll", "icuio.dll", "icutu.dll", "icudt78.dll",
                 "ucrtbase.dll", "concrt140.dll"}

_polluted = []
for _name, _src, _dest in a.binaries:  # noqa: F821  (Analysis 的依赖清单)
    _low_src = str(_src).lower()
    if any(_marker in _low_src for _marker in _POLLUTION_MARKERS) or Path(_name).name.lower() in _NEVER_BUNDLE:
        _polluted.append(f"{Path(_name).name}  <-  {_src}")

if _polluted:
    print("!! 检测到来自第三方运行时的 DLL 污染，已中止打包：")
    for _line in _polluted:
        print("   -", _line)
    print("   解决：用干净的 PATH 调用 PyInstaller（build.bat 已处理），")
    print("        或执行 $env:PATH='%SystemRoot%\\System32;%SystemRoot%' 后重试。")
    raise SystemExit(3)


if sys.platform == "win32":
    # 生成 version_info 供安装包读取（可选）
    pass


# ---- 业务资源同步到「数据目录」（exe 同级）--------------------------------
# 业务层按 config.toml 所在目录找 river3_fieldmap.json、install_task.ps1 等，
# 而 PyInstaller 的 datas 只会落到 _internal。这里补一份到 dist 根目录，
# 安装后 <安装目录>\river3_fieldmap.json 与 config.toml 同级，CLI 与后台监控都能读到。
SHARED_WITH_DATA_DIR = [
    "river3_fieldmap.json",
    "river3_ble_keydata.b64",
    "config.example.toml",
    "README.md",
    "install_task.ps1",
    "hb_sender.py",
    "hb_sender.ps1",
    "esp8266_heartbeat.ino",
]

_dest_root = Path(DISTPATH) / "River3Monitor"          # noqa: F821
for _rel in SHARED_WITH_DATA_DIR:
    _src = PROJECT_DIR / _rel
    if _src.is_file() and _dest_root.is_dir():
        shutil.copy2(_src, _dest_root / _rel)
        print("已同步到数据目录:", _rel)
