<#
.SYNOPSIS
    End-to-end Windows Setup overwrite-upgrade verification for River3Monitor V3.
.DESCRIPTION
    Executes the real compiled Inno Setup installer on a clean Windows host/VM over a simulated V2
    installation and verifies:
      1. Same-user Windows DPAPI credentials remain readable and intact after V2 -> V3 migration.
      2. Legacy V2 history.csv rows are imported exactly once and re-running Setup produces 0 duplicates.
      3. Windows Task Scheduler autostart task and river3d daemon start/IPC status work cleanly.
      4. Migration failures (e.g. corrupt DPAPI secret) produce visible, actionable diagnostics in
         both logs\migrate.log and Inno Setup's install log instead of failing silently.
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$SetupExe
)

$ErrorActionPreference = "Stop"

$SetupPath = (Resolve-Path -LiteralPath $SetupExe).Path
Add-Type -AssemblyName System.Security

function Protect-V2Dpapi([string]$Plaintext) {
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Plaintext)
    $enc = [System.Security.Cryptography.ProtectedData]::Protect(
        $bytes,
        $null,
        [System.Security.Cryptography.DataProtectionScope]::CurrentUser
    )
    return "dpapi:" + [Convert]::ToBase64String($enc)
}

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, [System.Text.UTF8Encoding]::new($false))
}

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) {
        throw "ASSERTION FAILED: $Message"
    }
}

function Dump-Diagnostics([string]$TargetDir, [string]$LogFile) {
    if (Test-Path -LiteralPath $LogFile) {
        Write-Host "=== Inno Setup Log ($LogFile) ===" -ForegroundColor Yellow
        Get-Content -LiteralPath $LogFile -Encoding UTF8 -ErrorAction SilentlyContinue
    } else {
        Write-Host "=== Inno Setup Log NOT FOUND at $LogFile ===" -ForegroundColor Yellow
    }
    $mig = Join-Path $TargetDir "logs\migrate.log"
    if (Test-Path -LiteralPath $mig) {
        Write-Host "=== migrate.log ($mig) ===" -ForegroundColor Yellow
        Get-Content -LiteralPath $mig -Encoding UTF8 -ErrorAction SilentlyContinue
    }
    Write-Host "=== Active Related Processes ===" -ForegroundColor Yellow
    Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match 'river3|River3|setup|is-|unins|schtasks' } |
        Select-Object ProcessId, ParentProcessId, Name, CommandLine |
        Format-Table -AutoSize -Wrap | Out-String | Write-Host
}

function Invoke-Installer([string]$TargetDir, [string]$TasksArg, [string]$LogFile) {
    $args = @(
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CURRENTUSER",
        "/DIR=$TargetDir",
        "/TASKS=$TasksArg",
        "/LOG=$LogFile"
    )
    Write-Host "Running Setup: $SetupPath $($args -join ' ')" -ForegroundColor Cyan
    $proc = Start-Process -FilePath $SetupPath -ArgumentList $args -PassThru
    $exited = $proc.WaitForExit(90000)
    if (-not $exited) {
        Write-Host "Setup timed out after 90s (PID $($proc.Id))!" -ForegroundColor Red
        Dump-Diagnostics -TargetDir $TargetDir -LogFile $LogFile
        try { $proc.Kill($true) } catch { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        throw "Setup timed out after 90s"
    }
    $proc.Refresh()
    if ($proc.ExitCode -ne 0) {
        Dump-Diagnostics -TargetDir $TargetDir -LogFile $LogFile
        throw "Setup exited with code $($proc.ExitCode)"
    }
}

function Cleanup-InstallDir([string]$TargetDir) {
    $cli = Join-Path $TargetDir "river3.exe"
    $cfg = Join-Path $TargetDir "config.toml"
    if (Test-Path -LiteralPath $cli) {
        & $cli --config $cfg daemon stop *> $null
        & $cli --config $cfg daemon uninstall *> $null
    }
    $unins = Join-Path $TargetDir "unins000.exe"
    if (Test-Path -LiteralPath $unins) {
        $p = Start-Process -FilePath $unins -ArgumentList @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART") -Wait -PassThru
        Write-Host "Uninstaller exited with code $($p.ExitCode) for $TargetDir" -ForegroundColor DarkGray
    }
    Start-Sleep -Milliseconds 500
    if (Test-Path -LiteralPath $TargetDir) {
        Remove-Item -LiteralPath $TargetDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$nonce = [Guid]::NewGuid().ToString("N").Substring(0, 8)
$tempBase = if ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA "Temp" } else { $env:TEMP }
$workRoot = Join-Path $tempBase "river3-setup-e2e-$nonce"
$v2Dir = Join-Path $workRoot "v2-upgrade"
$failDir = Join-Path $workRoot "migrate-failure"
$logsDir = Join-Path $workRoot "setup-logs"
New-Item -ItemType Directory -Path $v2Dir, (Join-Path $v2Dir "logs"), $failDir, (Join-Path $failDir "logs"), $logsDir -Force | Out-Null

try {
    # =========================================================================
    # Scenario 1: V2 -> V3 Overwrite Upgrade (DPAPI + CSV Idempotency + Autostart)
    # =========================================================================
    Write-Host "=== Scenario 1: V2 -> V3 Overwrite Upgrade ===" -ForegroundColor Green

    $secretAppPass = "V2-App-Pass!@#2026-中文"
    $secretWebToken = "v2-web-token-987654"
    $secretHbToken = "v2-heartbeat-secret-42"

    $dpapiAppPass = Protect-V2Dpapi $secretAppPass
    $dpapiWebToken = Protect-V2Dpapi $secretWebToken
    $dpapiHbToken = Protect-V2Dpapi $secretHbToken

    # Simulate existing V2 binary + legacy config.toml + V2 history.csv
    Set-Content -Path (Join-Path $v2Dir "River3Monitor.exe") -Value "legacy-v2-placeholder" -Encoding ASCII
    $v2Config = @"
# Simulated V2 config.toml
[ecoflow]
source = "heartbeat"
device_name = "RIVER3-V2-UPGRADE"
app_email = "ci@example.com"
app_password = "$dpapiAppPass"

[heartbeat]
port = 19999
token = "$dpapiHbToken"

[monitor]
battery_wh = 288
history_file = "logs/history.csv"
notify_on_start = false

[quiet_hours]
time_range = "23:00-07:00"
min_soc = 15

[web]
enabled = false
token = "$dpapiWebToken"

[safety]
auto_shutdown = false
dry_run = true
"@
    Write-Utf8NoBom (Join-Path $v2Dir "config.toml") $v2Config

    $nowEpoch = [int][DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $csvLines = @(
        "ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp",
        "$($nowEpoch - 300),2026-12-09 10:00:00,RIVER3-V2-UPGRADE,ble,1,95.0,120,120,110,31",
        "$($nowEpoch - 240),2026-12-09 10:01:00,RIVER3-V2-UPGRADE,ble,1,96.0,122,122,112,31",
        "$($nowEpoch - 180),2026-12-09 10:02:00,RIVER3-V2-UPGRADE,ble,0,94.0,130,0,104,32",
        "$($nowEpoch - 120),2026-12-09 10:03:00,RIVER3-V2-UPGRADE,ble,1,95.0,125,135,108,32",
        "$($nowEpoch - 60),2026-12-09 10:04:00,RIVER3-V2-UPGRADE,ble,1,97.0,118,125,115,31"
    )
    Write-Utf8NoBom (Join-Path $v2Dir "logs\history.csv") (($csvLines -join "`n") + "`n")

    $setupLog1 = Join-Path $logsDir "upgrade-pass1.log"
    Invoke-Installer -TargetDir $v2Dir -TasksArg "autostart" -LogFile $setupLog1

    $cliExe = Join-Path $v2Dir "river3.exe"
    $daemonExe = Join-Path $v2Dir "river3d.exe"
    $desktopExe = Join-Path $v2Dir "river3-desktop.exe"
    $cfgPath = Join-Path $v2Dir "config.toml"
    $migrateLog = Join-Path $v2Dir "logs\migrate.log"

    foreach ($bin in @($cliExe, $daemonExe, $desktopExe, $migrateLog)) {
        Assert-True (Test-Path -LiteralPath $bin) "Expected installed file missing: $bin"
    }

    $migrateText1 = Get-Content -LiteralPath $migrateLog -Raw -Encoding UTF8
    Write-Host "Pass 1 migrate.log:`n$migrateText1"
    Assert-True ($migrateText1 -match "status=OK") "Pass 1 migrate.log missing status=OK"
    Assert-True ($migrateText1 -match "History rows imported\s+5") "Expected 5 imported V2 CSV rows"

    # 1a. Verify same-user Windows DPAPI credentials remain readable and preserved
    $cfgAfter = Get-Content -LiteralPath $cfgPath -Raw -Encoding UTF8
    Assert-True ($cfgAfter -match 'app_password\s*=\s*"dpapi:') "app_password must remain DPAPI-encrypted on disk"
    Assert-True ($cfgAfter -match 'token\s*=\s*"dpapi:') "tokens must remain DPAPI-encrypted on disk"
    Assert-True ($cfgAfter -match 'device_name_match\s*=\s*"RIVER3-V2-UPGRADE"') "Legacy device_name must migrate to device_name_match"

    $doctorJsonRaw = (& $cliExe --config $cfgPath doctor --no-notify --json) -join "`n"
    $doctorExit = $LASTEXITCODE
    Write-Host "Doctor output (exit=$doctorExit):`n$doctorJsonRaw"
    $doctor = $doctorJsonRaw | ConvertFrom-Json
    $cfgCheck = $doctor.checks | Where-Object { $_.name -eq "config" }
    $storageCheck = $doctor.checks | Where-Object { $_.name -eq "storage" }
    $autostartCheck = $doctor.checks | Where-Object { $_.name -eq "autostart" }
    Assert-True ($doctor.failed -eq 0) "doctor reported failures: $doctorJsonRaw"
    Assert-True ($cfgCheck.status -eq "OK") "doctor config check failed: $($cfgCheck | ConvertTo-Json -Compress)"
    Assert-True ($storageCheck.status -eq "OK") "doctor storage check failed: $($storageCheck | ConvertTo-Json -Compress)"
    Assert-True ($autostartCheck.detail -match "Ready|正在运行|Running") "doctor autostart task not registered/ready: $($autostartCheck | ConvertTo-Json -Compress)"
    $instanceCheck = $doctor.checks | Where-Object { $_.name -eq "instance" }
    Assert-True ($instanceCheck.status -eq "OK" -and $instanceCheck.detail.Contains("运行中")) "doctor instance check expected running daemon: $($instanceCheck | ConvertTo-Json -Compress)"

    # Decrypt a temporary copy via river3 encrypt-config --decrypt to prove exact plaintext fidelity
    $decryptCopy = Join-Path $workRoot "config-decrypt-check.toml"
    Copy-Item -LiteralPath $cfgPath -Destination $decryptCopy -Force
    & $cliExe --config $decryptCopy encrypt-config --decrypt
    Assert-True ($LASTEXITCODE -eq 0) "encrypt-config --decrypt failed"
    $decryptedText = Get-Content -LiteralPath $decryptCopy -Raw -Encoding UTF8
    Assert-True ($decryptedText.Contains($secretAppPass)) "Decrypted app_password mismatch"
    Assert-True ($decryptedText.Contains($secretWebToken)) "Decrypted web.token mismatch"
    Assert-True ($decryptedText.Contains($secretHbToken)) "Decrypted heartbeat.token mismatch"

    # 1b. Verify autostart scheduled task and live daemon IPC status
    $schOut = (schtasks.exe /Query /TN "EcoFlow-River3-Monitor" /V /FO LIST 2>&1) -join "`n"
    Assert-True ($LASTEXITCODE -eq 0) "Scheduled task EcoFlow-River3-Monitor not registered: $schOut"
    Assert-True ($schOut -imatch [regex]::Escape("v2-upgrade\river3d.exe")) "Scheduled task does not point to v2-upgrade\river3d.exe`n$schOut"

    $statusRaw = (& $cliExe --config $cfgPath status --json) -join "`n"
    Assert-True ($LASTEXITCODE -eq 0) "river3 status --json failed: $statusRaw"
    Write-Host "Live daemon status:`n$statusRaw"
    $statusObj = $statusRaw | ConvertFrom-Json
    Assert-True ($null -ne $statusObj.primary) "Expected live daemon IPC status payload (primary field missing)"

    # 1c. Verify history import count AND idempotency across a second overwrite Setup run
    $hist1 = ((& $cliExe --config $cfgPath history --hours 0 --json) -join "`n") | ConvertFrom-Json
    Assert-True ($hist1.rows -eq 5) "Expected 5 history rows after Pass 1, got $($hist1.rows)"

    $setupLog2 = Join-Path $logsDir "upgrade-pass2.log"
    Invoke-Installer -TargetDir $v2Dir -TasksArg "autostart" -LogFile $setupLog2

    $migrateText2 = Get-Content -LiteralPath $migrateLog -Raw -Encoding UTF8
    Write-Host "Pass 2 migrate.log:`n$migrateText2"
    Assert-True ($migrateText2 -match "status=OK") "Pass 2 migrate.log missing status=OK"
    Assert-True ($migrateText2 -match "History rows imported\s+0") "Pass 2 should import 0 duplicate rows"

    $hist2 = ((& $cliExe --config $cfgPath history --hours 0 --json) -join "`n") | ConvertFrom-Json
    Assert-True ($hist2.rows -eq 5) "Expected exactly 5 history rows after idempotent re-upgrade, got $($hist2.rows)"

    # Clean up Scenario 1 before Scenario 2 so registry/task state starts clean
    Cleanup-InstallDir -TargetDir $v2Dir
    schtasks.exe /Query /TN "EcoFlow-River3-Monitor" *> $null
    Assert-True ($LASTEXITCODE -ne 0) "Expected scheduled task to be removed after cleanup"

    # =========================================================================
    # Scenario 2: Migration Failure Observability (corrupt DPAPI secret)
    # =========================================================================
    Write-Host "=== Scenario 2: Migration Failure Observability ===" -ForegroundColor Green

    $badConfig = @"
[ecoflow]
source = "heartbeat"
app_password = "dpapi:!!!corrupt-unreadable-v2-blob!!!"

[monitor]
notify_on_start = false

[web]
enabled = false
"@
    Write-Utf8NoBom (Join-Path $failDir "config.toml") $badConfig

    $setupLogFail = Join-Path $logsDir "upgrade-fail-case.log"
    Invoke-Installer -TargetDir $failDir -TasksArg "" -LogFile $setupLogFail

    $failMigrateLog = Join-Path $failDir "logs\migrate.log"
    Assert-True (Test-Path -LiteralPath $failMigrateLog) "Expected failure migrate.log at $failMigrateLog"
    $failMigrateText = Get-Content -LiteralPath $failMigrateLog -Raw -Encoding UTF8
    Write-Host "Failure scenario migrate.log:`n$failMigrateText"
    Assert-True ($failMigrateText -match "status=FAILED") "Expected status=FAILED in migrate.log"
    Assert-True ($failMigrateText.Contains("ecoflow.app_password")) "Expected failing secret key ecoflow.app_password in migrate.log"

    $setupLogFailText = Get-Content -LiteralPath $setupLogFail -Raw
    Assert-True ($setupLogFailText.Contains("MIGRATION FAILED")) "Expected MIGRATION FAILED recorded in Inno Setup log"
    Assert-True ($setupLogFailText.Contains("ecoflow.app_password")) "Expected concrete failure reason ecoflow.app_password in Inno Setup log"

    Write-Host "ALL V2->V3 SETUP OVERWRITE-UPGRADE E2E CHECKS PASSED!" -ForegroundColor Green
} finally {
    Cleanup-InstallDir -TargetDir $failDir
    Cleanup-InstallDir -TargetDir $v2Dir
    if (Test-Path -LiteralPath $workRoot) {
        Remove-Item -LiteralPath $workRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
