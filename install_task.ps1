<#
睿3 监控 —— 开机自启 / 后台常驻安装脚本（Windows 计划任务）

用法（在 PowerShell 里，建议普通窗口即可，注册任务时会用到当前用户身份）：
    powershell -ExecutionPolicy Bypass -File .\install_task.ps1              # 登录后自动启动
    powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -AtStartup -AllowSystemFromSource   # 开机（不登录）就启动
    powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Status      # 查看运行状态 + 最近日志
    powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Restart     # 重启监控进程
    powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Remove      # 卸载

说明：计划任务已被显式配置为「使用电池时也继续运行、切换到电池时不停止」，
否则当睿3 以 UPS 形式被 Windows 识别时，停电瞬间任务会被系统停掉，恰好错过告警。
#>

[CmdletBinding()]
param(
    [switch]$Remove,
    [switch]$Status,
    [switch]$Restart,
    [switch]$AtStartup,
    [switch]$AllowSystemFromSource,
    [string]$TaskName = "EcoFlow-River3-Monitor"
)

$ErrorActionPreference = "Stop"
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$scriptPath = Join-Path $scriptDir "ecoflow_monitor.py"
$configPath = Join-Path $scriptDir "config.toml"
$logPath = Join-Path $scriptDir "logs\monitor.log"

function Get-PythonExe {
    $candidates = @()
    try {
        $fromLauncher = (& py -3 -c "import sys;print(sys.executable)" 2>$null | Out-String).Trim()
        if ($fromLauncher) { $candidates += $fromLauncher }
    } catch { }
    $cmd = Get-Command python -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source -notlike "*WindowsApps*") { $candidates += $cmd.Source }
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) { return (Resolve-Path $c).Path }
    }
    return $null
}

function Get-PythonwExe([string]$pythonExe) {
    if (-not $pythonExe) { return $null }
    $w = Join-Path (Split-Path -Parent $pythonExe) "pythonw.exe"
    if (Test-Path $w) { return $w }
    return $pythonExe
}

if ($Status) {
    $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if (-not $task) {
        Write-Host "任务 $TaskName 未安装。" -ForegroundColor Yellow
    } else {
        $info = Get-ScheduledTaskInfo -TaskName $TaskName
        Write-Host "任务名   : $($task.TaskName)"
        Write-Host "状态     : $($task.State)"
        Write-Host "上次运行 : $($info.LastRunTime)  结果码: $($info.LastTaskResult)"
        Write-Host "下次运行 : $($info.NextRunTime)"
    }
    if (Test-Path $logPath) {
        Write-Host "`n----- 最近 25 行日志：$logPath -----"
        Get-Content -LiteralPath $logPath -Tail 25 -Encoding UTF8
    } else {
        Write-Host "`n还没有日志文件：$logPath"
    }
    exit 0
}

if ($Restart) {
    if (-not (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)) {
        Write-Host "任务 $TaskName 未安装，无法重启。" -ForegroundColor Yellow
        exit 1
    }
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
    Start-ScheduledTask -TaskName $TaskName
    Write-Host "已重启任务 $TaskName。" -ForegroundColor Green
    exit 0
}

if ($Remove) {
    if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
        Write-Host "已卸载计划任务 $TaskName。" -ForegroundColor Green
    } else {
        Write-Host "任务 $TaskName 本来就不存在。" -ForegroundColor Yellow
    }
    exit 0
}

if ($AtStartup) {
    $systemRisk = "SYSTEM 从普通用户可写的源码目录运行存在提权风险。请确认源码目录与 Python 安装路径仅管理员可写。"
    if (-not $AllowSystemFromSource) {
        throw "$systemRisk 如确认安全，请显式添加 -AllowSystemFromSource。"
    }
    Write-Warning $systemRisk
}

if (-not (Test-Path -LiteralPath $scriptPath)) {
    throw "找不到 $scriptPath，请确保 install_task.ps1 与 ecoflow_monitor.py 在同一目录。"
}
if (-not (Test-Path -LiteralPath $configPath)) {
    Write-Host "警告：还没有 $configPath" -ForegroundColor Yellow
    Write-Host "请先执行：Copy-Item config.example.toml config.toml，并填写密钥与推送渠道。" -ForegroundColor Yellow
}

$pythonExe = Get-PythonExe
if (-not $pythonExe) {
    throw "找不到可用的 Python。请先安装 Python 3.11+（安装时勾选 Add to PATH）。"
}
$pythonwExe = Get-PythonwExe $pythonExe
Write-Host "Python   : $pythonExe"
Write-Host "窗口模式 : $pythonwExe（后台运行，不弹黑框）"

try {
    $parts = (& $pythonExe -c "import sys;print(sys.version_info[0],sys.version_info[1],sys.version_info[2])").Trim() -split '\s+'
    $version = ($parts -join '.')
    Write-Host "版本     : $version"
    if ([version]$version -lt [version]"3.11") {
        Write-Host "警告：读取 TOML 配置需要 Python 3.11+。" -ForegroundColor Yellow
    }
} catch { }

$action = New-ScheduledTaskAction -Execute $pythonwExe -Argument "`"$scriptPath`" run" -WorkingDirectory $scriptDir

$triggers = @()
if ($AtStartup) {
    $triggers += New-ScheduledTaskTrigger -AtStartup
} else {
    $triggers += New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
}

$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -RestartCount 5 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -MultipleInstances IgnoreNew `
    -StartWhenAvailable `
    -Hidden

if ($AtStartup) {
    $principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
} else {
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Highest
}

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $action `
    -Trigger $triggers `
    -Settings $settings `
    -Principal $principal `
    -Description "EcoFlow 睿3（RIVER 3）停电 / 低电量推送监控" `
    -Force | Out-Null

Write-Host "`n已注册计划任务：$TaskName（$($(if ($AtStartup) { '开机启动' } else { '登录后启动' }))）" -ForegroundColor Green
if (Test-Path -LiteralPath $configPath) {
    Start-ScheduledTask -TaskName $TaskName
    Start-Sleep -Seconds 3
    Get-ScheduledTaskInfo -TaskName $TaskName | Select-Object LastRunTime, LastTaskResult | Format-List
} else {
    Write-Host "config.toml 还不存在，暂不启动任务。填好配置后执行：" -ForegroundColor Yellow
    Write-Host "  powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Restart" -ForegroundColor Yellow
}
Write-Host "查看状态：powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Status"
Write-Host "日志文件：$logPath"
