"""Windows 计划任务原生 COM 接口封装（彻底替代 PowerShell 与 install_task.ps1）。

使用标准 Windows ITaskService COM 接口：
- 无需启动 powershell.exe / pwsh.exe 子进程
- 原生操作秒级完成（通常 < 50ms）
- 支持登录自启（TASK_TRIGGER_LOGON）、电池供电运行、无限期运行与失败重启
"""

from __future__ import annotations

import getpass
import os
import sys
from pathlib import Path
from typing import Callable, TypeVar

T = TypeVar("T")

TASK_NAME = "EcoFlow-River3-Monitor"

# COM 任务调度器常量定义
TASK_TRIGGER_LOGON = 9
TASK_ACTION_EXEC = 0
TASK_CREATE_OR_UPDATE = 6
TASK_LOGON_INTERACTIVE_TOKEN = 3
RPC_E_CHANGED_MODE = -2147417850

TASK_STATE_UNKNOWN = 0
TASK_STATE_DISABLED = 1
TASK_STATE_QUEUED = 2
TASK_STATE_READY = 3
TASK_STATE_RUNNING = 4

STATE_NAMES = {
    0: "UNKNOWN",
    1: "Disabled",
    2: "Queued",
    3: "Ready",
    4: "Running",
}


def _run_in_com(fn: Callable[[], T]) -> T:
    """在独立帧内执行 COM 调用，确保所有 IUnknown 包装在 CoUninitialize 之前释放。"""
    import pythoncom

    initialized = False
    try:
        pythoncom.CoInitializeEx(pythoncom.COINIT_APARTMENTTHREADED)
        initialized = True
    except pythoncom.error as exc:
        if exc.hresult != RPC_E_CHANGED_MODE:
            raise
    try:
        return fn()
    finally:
        if initialized:
            pythoncom.CoUninitialize()


def _get_service():
    import win32com.client

    svc = win32com.client.Dispatch("Schedule.Service")
    svc.Connect()
    return svc


def get_status(task_name: str = TASK_NAME) -> str:
    """返回任务当前状态：Running / Ready / Disabled / MISSING / UNKNOWN"""
    if sys.platform != "win32":
        return "UNSUPPORTED"

    def _query() -> str:
        try:
            svc = _get_service()
            folder = svc.GetFolder("\\")
            try:
                task = folder.GetTask(task_name)
                return STATE_NAMES.get(task.State, f"STATE_{task.State}")
            except Exception:
                return "MISSING"
        except Exception as exc:
            return f"ERROR: {exc}"

    try:
        return _run_in_com(_query)
    except Exception as exc:
        return f"ERROR: {exc}"


def is_installed(task_name: str = TASK_NAME) -> bool:
    return get_status(task_name) in ("Running", "Ready", "Disabled", "Queued")


def is_running(task_name: str = TASK_NAME) -> bool:
    return get_status(task_name) == "Running"


def get_target(task_name: str = TASK_NAME) -> str:
    """获取计划任务实际配置的执行指令"""
    if sys.platform != "win32":
        return ""

    def _query() -> str:
        try:
            svc = _get_service()
            folder = svc.GetFolder("\\")
            task = folder.GetTask(task_name)
            actions = task.Definition.Actions
            if actions.Count > 0:
                act = actions.Item(1)
                exe = getattr(act, "Path", "")
                args = getattr(act, "Arguments", "")
                return f"{exe} {args}".strip()
            return ""
        except Exception:
            return ""

    try:
        return _run_in_com(_query)
    except Exception:
        return ""


def install(
    exe_path: str | Path | None = None,
    args: str = "run",
    workdir: str | Path | None = None,
    task_name: str = TASK_NAME,
    start_immediately: bool = True,
) -> tuple[bool, str]:
    """通过 COM 原生接口注册登录后自启动计划任务"""
    if sys.platform != "win32":
        return False, "非 Windows 系统，不支持计划任务"

    def _install() -> tuple[bool, str]:
        try:
            resolved_exe = exe_path
            if resolved_exe is None:
                if getattr(sys, "frozen", False):
                    resolved_exe = sys.executable
                else:
                    resolved_exe = Path(sys.executable).with_name("pythonw.exe")
                    if not resolved_exe.exists():
                        resolved_exe = Path(sys.executable)
            resolved_exe_str = str(Path(resolved_exe).resolve())

            if workdir is None:
                resolved_workdir = str(Path(resolved_exe_str).parent)
            else:
                resolved_workdir = str(Path(workdir).resolve())

            username = getpass.getuser()
            domain = os.environ.get("USERDOMAIN", "")
            full_user = f"{domain}\\{username}" if domain else username

            svc = _get_service()
            folder = svc.GetFolder("\\")

            task_def = svc.NewTask(0)
            task_def.RegistrationInfo.Description = "EcoFlow RIVER 3 UPS Monitor Service (Native V2)"
            task_def.RegistrationInfo.Author = username

            # 核心设置：电池运行、不自动超时、失败重启、并发忽略
            settings = task_def.Settings
            settings.Enabled = True
            settings.AllowDemandStart = True
            settings.StartWhenAvailable = True
            settings.ExecutionTimeLimit = "PT0S"  # 永不超时
            settings.DisallowStartIfOnBatteries = False  # 电池供电时也允许运行
            settings.StopIfGoingOnBatteries = False      # 切换电池不中断
            settings.MultipleInstances = 2              # IgnoreNew = 2
            settings.RestartCount = 5
            settings.RestartInterval = "PT1M"           # 1分钟后重启

            # 触发器：用户登录时
            triggers = task_def.Triggers
            trigger = triggers.Create(TASK_TRIGGER_LOGON)
            trigger.Id = "LogonTrigger"
            trigger.Enabled = True
            trigger.UserId = full_user

            # 执行动作：调用目标 EXE
            actions = task_def.Actions
            action = actions.Create(TASK_ACTION_EXEC)
            action.Path = resolved_exe_str
            action.Arguments = args
            action.WorkingDirectory = resolved_workdir

            # 使用交互式 Token 注册（无需输入密码）
            folder.RegisterTaskDefinition(
                task_name,
                task_def,
                TASK_CREATE_OR_UPDATE,
                None,
                None,
                TASK_LOGON_INTERACTIVE_TOKEN,
            )

            if start_immediately:
                try:
                    task = folder.GetTask(task_name)
                    task.Run(None)
                except Exception:
                    pass

            try:
                task = folder.GetTask(task_name)
                current_st = STATE_NAMES.get(task.State, f"STATE_{task.State}")
            except Exception:
                current_st = "UNKNOWN"
            return True, f"已通过 Windows 原生 COM 接口注册任务 [{task_name}]（状态: {current_st}）"
        except Exception as exc:
            return False, f"原生计划任务注册失败: {exc}"

    try:
        return _run_in_com(_install)
    except Exception as exc:
        return False, f"原生计划任务注册失败: {exc}"


def uninstall(task_name: str = TASK_NAME) -> tuple[bool, str]:
    """通过 COM 原生接口删除任务"""
    if sys.platform != "win32":
        return False, "非 Windows 系统"

    def _uninstall() -> tuple[bool, str]:
        try:
            svc = _get_service()
            folder = svc.GetFolder("\\")
            try:
                task = folder.GetTask(task_name)
                try:
                    task.Stop(0)
                except Exception:
                    pass
            except Exception:
                pass

            folder.DeleteTask(task_name, 0)
            return True, f"已注销计划任务 [{task_name}]"
        except Exception as exc:
            return False, f"注销计划任务失败: {exc}"

    try:
        return _run_in_com(_uninstall)
    except Exception as exc:
        return False, f"注销计划任务失败: {exc}"


def restart(task_name: str = TASK_NAME) -> tuple[bool, str]:
    """重启计划任务"""
    if sys.platform != "win32":
        return False, "非 Windows 系统"

    def _restart() -> tuple[bool, str]:
        try:
            svc = _get_service()
            folder = svc.GetFolder("\\")
            task = folder.GetTask(task_name)
            try:
                task.Stop(0)
            except Exception:
                pass
            task.Run(None)
            return True, f"已触发计划任务重启 [{task_name}]"
        except Exception as exc:
            return False, f"重启计划任务失败: {exc}"

    try:
        return _run_in_com(_restart)
    except Exception as exc:
        return False, f"重启计划任务失败: {exc}"
