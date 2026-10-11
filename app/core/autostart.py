"""开机自启：注册计划任务（与既有 doctor 检查的任务名保持一致）。

打包后：任务命令 = <安装目录>\\River3Monitor.exe run
源码运行：命令 = pythonw.exe ecoflow_monitor.py run
"""

from __future__ import annotations

import base64
import subprocess

from app import resources

TASK_NAME = "EcoFlow-River3-Monitor"


def _powershell(script: str, timeout: int = 60) -> tuple[int, str]:
    # 强制 UTF-8 输出，避免中文提示在 GBK 控制台上解码失败（曾导致状态读取异常）
    script = (
        "$ProgressPreference='SilentlyContinue';"
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;" + script
    )
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    try:
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout,
        )
    except Exception as exc:      # 无 powershell / 超时：不让界面崩
        return 1, f"{exc!r}"
    text = ((proc.stdout or "") + (proc.stderr or "")).strip()
    # 输出被重定向时 PowerShell 会把进度记录序列化成 CLIXML 混进 stdout，丢掉这些行
    if "<Objs" in text:
        text = "\n".join(
            line for line in text.splitlines() if not line.lstrip().startswith("<")
        ).strip()
    return proc.returncode, text


def _command_line() -> tuple[str, str, str]:
    """返回 (可执行文件, 参数, 工作目录)。"""
    if resources.is_frozen():
        exe = resources.exe_python()
        return exe, "run", str(resources.app_dir())
    import sys
    from pathlib import Path

    pythonw = Path(sys.executable).with_name("pythonw.exe")
    exe = str(pythonw if pythonw.exists() else Path(sys.executable))
    return exe, f'"{resources.app_dir() / "ecoflow_monitor.py"}" run', str(resources.app_dir())


def status() -> str:
    code, out = _powershell(
        f"$t=Get-ScheduledTask -TaskName '{TASK_NAME}' -ErrorAction SilentlyContinue;"
        "if($t){$t.State}else{'MISSING'}"
    )
    return out.splitlines()[-1].strip() if out else "UNKNOWN"


def target() -> str:
    """返回当前计划任务实际指向的命令行（空=任务不存在）。只读。"""
    code, out = _powershell(
        f"$t=Get-ScheduledTask -TaskName '{TASK_NAME}' -ErrorAction SilentlyContinue;"
        "if($t){$a=$t.Actions|Select-Object -First 1;"
        "$(($a.Execute)+' '+($a.Arguments)).Trim()}else{''}"
    )
    return out.splitlines()[-1].strip() if out else ""


def is_installed() -> bool:
    state = status()
    return bool(state) and state.upper() != "MISSING"


def install() -> tuple[bool, str]:
    exe, args, workdir = _command_line()
    script = (
        f"$action = New-ScheduledTaskAction -Execute '{exe}' -Argument '{args}' -WorkingDirectory '{workdir}';"
        "$trigger = New-ScheduledTaskTrigger -AtLogOn;"
        "$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries "
        "-RestartCount 5 -RestartInterval (New-TimeSpan -Minutes 1) "
        "-ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -StartWhenAvailable -Hidden;"
        '$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\\$env:USERNAME" '
        "-LogonType Interactive -RunLevel Limited;"
        f"Register-ScheduledTask -TaskName '{TASK_NAME}' -Action $action -Trigger $trigger "
        "-Settings $settings -Principal $principal -Force | Out-Null;"
        # 注册完立刻 Start 有可能被忽略（任务还在就绪/停止的过渡状态），
        # 这里轮询确认真的跑起来了，避免「装完要等下次登录才生效」。
        "Start-Sleep -Milliseconds 800;"
        f"$ok=$false; for($i=0;$i -lt 6;$i++){{ Start-ScheduledTask -TaskName '{TASK_NAME}' -ErrorAction SilentlyContinue;"
        " Start-Sleep -Milliseconds 700;"
        f" $s=\"$((Get-ScheduledTask -TaskName '{TASK_NAME}' -ErrorAction SilentlyContinue).State)\";"
        " if($s -eq 'Running'){$ok=$true;break} };"
        "if($ok){'OK'}else{'OK-NOT-STARTED'}"
    )
    code, out = _powershell(script, timeout=120)
    last = out.splitlines()[-1].strip() if out else "no output"
    started = last == "OK"
    return (code == 0 and started), (
        "已注册计划任务并启动监控" if started
        else f"计划任务已注册，但监控没有立即启动（{last}）——登录后仍会自动运行"
    )


def remove() -> tuple[bool, str]:
    """删除开机自启任务。

    只删「指向当前这个程序」的任务：如果任务还指向别处的可执行文件
    （例如先前用源码版本 `pythonw ecoflow_monitor.py` 建的），就原样保留，
    避免卸载安装版时把用户正在用的监控一起删掉。
    """
    exe, _args, _workdir = _command_line()
    script = (
        f"$t=Get-ScheduledTask -TaskName '{TASK_NAME}' -ErrorAction SilentlyContinue;"
        "if($t){"
        "  $a=$t.Actions|Select-Object -First 1;"
        f"  if($a -and ($a.Execute -ne '{exe}')){{ 'SKIP: '+$a.Execute; exit 0 }}"
        "  Stop-ScheduledTask -TaskName '" + TASK_NAME + "' -ErrorAction SilentlyContinue;"
        f"  Unregister-ScheduledTask -TaskName '{TASK_NAME}' -Confirm:$false -ErrorAction SilentlyContinue;"
        "  'OK'"
        "}else{'MISSING'}"
    )
    code, out = _powershell(script, timeout=90)
    last = out.splitlines()[-1] if out else "no output"
    if last.startswith("SKIP"):
        return False, "该计划任务属于源码版/其它安装，已保留不动：" + last[5:].strip()
    return code == 0, last
