<#
.SYNOPSIS
    Windows maintenance for a single installed River3Monitor folder.
.DESCRIPTION
    By default read one monitor snapshot and the exact logon registration.
    No configuration is created unless -Install is explicitly requested.
    .\install-v3.ps1 -Health -ObserveSeconds 35
    .\install-v3.ps1 -Status
    .\install-v3.ps1 -Migrate -Install
#>
[CmdletBinding()]
param(
    [switch]$Install, [switch]$Uninstall, [switch]$Status, [switch]$Health,
    [switch]$Restart, [switch]$Migrate,
    [string]$ConfigPath = (Join-Path $PSScriptRoot 'config.toml'),
    [string]$TaskName = 'EcoFlow-River3-Monitor',
    [ValidateRange(0,180)][int]$ObserveSeconds = 0,
    [ValidateRange(1,3600)][int]$PollSeconds = 10
)
$ErrorActionPreference = 'Stop'
$actions=@($Install,$Uninstall,$Status,$Health,$Restart | Where-Object { $_ })
if ($actions.Count -gt 1 -or ($Migrate -and $actions.Count -gt 0 -and -not $Install)) {
    throw 'Choose one action. Only -Install may be combined with -Migrate.'
}
if (-not $TaskName.Trim()) { throw 'A task name is required.' }
$resolvedConfig = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ConfigPath)
if ($Health -or ($actions.Count -eq 0 -and -not $Migrate)) {
    & (Join-Path $PSScriptRoot 'Get-River3Support.ps1') -ConfigPath $resolvedConfig -TaskName $TaskName -ObserveSeconds $ObserveSeconds -PollSeconds $PollSeconds -Json
    return
}
$river3 = Join-Path $PSScriptRoot 'river3.exe'
if (-not (Test-Path -LiteralPath $river3 -PathType Leaf)) { throw 'Missing river3.exe in this installation.' }
function Invoke-River3Cli([string[]]$Arguments) {
    & $river3 --config $resolvedConfig @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Command failed with exit code $LASTEXITCODE. Inspect local diagnostics." }
}
if ($Status) { Invoke-River3Cli @('daemon','status'); return }
if ($Uninstall) { Invoke-River3Cli @('daemon','uninstall','--if-owned','--task-name',$TaskName); return }
if ($Restart) {
    $report = & (Join-Path $PSScriptRoot 'Get-River3Support.ps1') -ConfigPath $resolvedConfig -TaskName $TaskName -ObserveSeconds 0 -Json | ConvertFrom-Json
    if ($report.startup -ne 'enabled') { throw 'Task not verified. Nothing was restarted.' }
    Invoke-River3Cli @('setup-check')
    Invoke-River3Cli @('daemon','restart','--task-name',$TaskName)
    return
}
if ($Migrate) {
    if (-not (Test-Path -LiteralPath $resolvedConfig -PathType Leaf)) { throw 'No configuration to migrate.' }
    Invoke-River3Cli @('migrate')
}
if ($Install) {
    if (-not (Test-Path -LiteralPath $resolvedConfig)) {
        [IO.File]::Copy((Join-Path $PSScriptRoot 'config.example.toml'),$resolvedConfig,$false)
        Write-Host '已创建初始配置。请先在桌面端连接设备，收到三次新采样后再启用登录自启。未注册任务，未启动后台。'
        return
    }
    Invoke-River3Cli @('setup-check')
    Invoke-River3Cli @('daemon','install','--register-only','--task-name',$TaskName)
    $key='HKCU:\Software\Classes\AppUserModelId\睿3 供电监控'
    New-Item -Path $key -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DisplayName' -Value '睿3 供电监控' -PropertyType String -Force | Out-Null
    Invoke-River3Cli @('daemon','start')
    Write-Host '后台已响应。请打开系统诊断，确认连续 3 次新采样和登录自启状态。'
}
