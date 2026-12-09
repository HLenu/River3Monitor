<#
.SYNOPSIS
    River3Monitor V3 Windows Task Scheduler & Migration Helper (zero Python required).
.DESCRIPTION
    Replaces V2 install_task.ps1 by delegating directly to river3.exe.
    Examples:
        powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Install
        powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Migrate -Install
        powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Status
        powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Restart
        powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Uninstall
#>

[CmdletBinding()]
param(
    [switch]$Install,
    [switch]$Uninstall,
    [switch]$Status,
    [switch]$Restart,
    [switch]$Migrate,
    [string]$ConfigPath = "",
    [string]$TaskName = "EcoFlow-River3-Monitor"
)

$ErrorActionPreference = "Stop"

function Resolve-River3Exe {
    $candidates = @(
        (Join-Path $PSScriptRoot "river3.exe"),
        (Join-Path (Join-Path (Join-Path (Split-Path -Parent $PSScriptRoot) "target") "release") "river3.exe"),
        (Join-Path (Join-Path (Join-Path (Split-Path -Parent $PSScriptRoot) "target") "debug") "river3.exe")
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    $onPath = Get-Command "river3.exe" -ErrorAction SilentlyContinue
    if ($onPath) {
        return $onPath.Source
    }
    throw "Cannot locate river3.exe next to install-v3.ps1, in rust/target/release, or on PATH."
}

function Resolve-ConfigFile([string]$ExplicitPath) {
    if ($ExplicitPath -and $ExplicitPath.Trim().Length -gt 0) {
        return [System.IO.Path]::GetFullPath($ExplicitPath)
    }
    $localCfg = Join-Path $PSScriptRoot "config.toml"
    if (Test-Path -LiteralPath $localCfg) {
        return $localCfg
    }
    $cwdCfg = Join-Path (Get-Location).Path "config.toml"
    if (Test-Path -LiteralPath $cwdCfg) {
        return $cwdCfg
    }
    return $localCfg
}

function Ensure-ConfigExists([string]$CfgPath) {
    if (Test-Path -LiteralPath $CfgPath) {
        return
    }
    $cfgDir = Split-Path -Parent $CfgPath
    $exampleCandidates = @(
        (Join-Path $cfgDir "config.example.toml"),
        (Join-Path $PSScriptRoot "config.example.toml"),
        (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) "config.example.toml")
    )
    foreach ($example in $exampleCandidates) {
        if (Test-Path -LiteralPath $example) {
            if (-not (Test-Path -LiteralPath $cfgDir)) {
                New-Item -ItemType Directory -Path $cfgDir -Force | Out-Null
            }
            Copy-Item -LiteralPath $example -Destination $CfgPath -Force
            Write-Host "Created starter config from example: $CfgPath" -ForegroundColor Yellow
            Write-Host "Edit $CfgPath to enter EcoFlow credentials and notification channels." -ForegroundColor Yellow
            return
        }
    }
    throw "Configuration file not found: $CfgPath"
}

function Invoke-River3([string]$ExePath, [string[]]$CliArgs) {
    & $ExePath @CliArgs
    if ($LASTEXITCODE -ne 0) {
        throw "river3.exe $($CliArgs -join ' ') failed with exit code $LASTEXITCODE"
    }
}

$actionCount = 0
if ($Install) { $actionCount++ }
if ($Uninstall) { $actionCount++ }
if ($Status) { $actionCount++ }
if ($Restart) { $actionCount++ }

if ($actionCount -gt 1) {
    throw "Specify at most one of -Install, -Uninstall, -Status, or -Restart."
}

if ($actionCount -eq 0 -and -not $Migrate) {
    $Install = $true
}

$river3 = Resolve-River3Exe
$resolvedConfig = Resolve-ConfigFile $ConfigPath

if ($Uninstall) {
    Invoke-River3 $river3 @("--config", $resolvedConfig, "daemon", "uninstall", "--task-name", $TaskName)
    exit 0
}

if ($Status) {
    Invoke-River3 $river3 @("--config", $resolvedConfig, "daemon", "status")
    exit 0
}

if ($Restart) {
    Invoke-River3 $river3 @("--config", $resolvedConfig, "daemon", "restart", "--task-name", $TaskName)
    exit 0
}

if ($Migrate) {
    if (-not (Test-Path -LiteralPath $resolvedConfig)) {
        throw "Cannot migrate missing config file: $resolvedConfig"
    }
    Write-Host "Migrating V2 configuration and CSV history..." -ForegroundColor Cyan
    Invoke-River3 $river3 @("--config", $resolvedConfig, "migrate")
}

if ($Install) {
    Ensure-ConfigExists $resolvedConfig
    $aumidKey = "HKCU:\Software\Classes\AppUserModelId\睿3 供电监控"
    New-Item -Path $aumidKey -Force | Out-Null
    New-ItemProperty -Path $aumidKey -Name "DisplayName" -Value "睿3 供电监控" -PropertyType String -Force | Out-Null
    Write-Host "Registering scheduled task [$TaskName] using $river3..." -ForegroundColor Cyan
    Invoke-River3 $river3 @("--config", $resolvedConfig, "daemon", "install", "--task-name", $TaskName)
}
