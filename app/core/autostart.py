"""开机自启适配：使用 Windows 计划任务原生 COM 接口（彻底替代 PowerShell）。

打包后：任务命令 = <安装目录>\\River3Monitor.exe run
源码运行：命令 = pythonw.exe ecoflow_monitor.py run
"""

from __future__ import annotations

import sys
from pathlib import Path

from app import resources
from ecoflow.service import task_scheduler

TASK_NAME = task_scheduler.TASK_NAME


def status() -> str:
    return task_scheduler.get_status(TASK_NAME)


def target() -> str:
    return task_scheduler.get_target(TASK_NAME)


def is_installed() -> bool:
    return task_scheduler.is_installed(TASK_NAME)


def install() -> tuple[bool, str]:
    if resources.is_frozen():
        exe = sys.executable
        args = "run"
        workdir = str(resources.app_dir())
    else:
        pythonw = Path(sys.executable).with_name("pythonw.exe")
        exe = str(pythonw if pythonw.exists() else Path(sys.executable))
        script_path = resources.app_dir() / "ecoflow_monitor.py"
        args = f'"{script_path}" run'
        workdir = str(resources.app_dir())

    return task_scheduler.install(
        exe_path=exe,
        args=args,
        workdir=workdir,
        task_name=TASK_NAME,
        start_immediately=True,
    )


def uninstall() -> tuple[bool, str]:
    return task_scheduler.uninstall(TASK_NAME)


remove = uninstall


def restart() -> tuple[bool, str]:
    return task_scheduler.restart(TASK_NAME)
