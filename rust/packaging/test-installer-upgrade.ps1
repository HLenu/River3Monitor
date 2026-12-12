<#
.SYNOPSIS
    End-to-end Windows Setup overwrite-upgrade verification for River3Monitor V3.
.DESCRIPTION
    Executes the real compiled Inno Setup installer on a clean Windows host/VM over a simulated V2
    installation and verifies:
      1. Same-user Windows DPAPI credentials remain readable and intact after V2 -> V3 migration.
      2. Legacy V2 history.csv rows are imported exactly once and re-running Setup produces 0 duplicates.
      3. Windows Task Scheduler autostart task and river3d daemon start/IPC status work cleanly.
      4. An invalid account stops before replacement. A post-copy database error stops
         before task registration and leaves a redacted local diagnostic.
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$SetupExe,
    [switch]$DisposableVm
)

$ErrorActionPreference = "Stop"

if (-not $DisposableVm) { throw 'This suite is for a disposable Windows VM only.' }
if (Get-Process -Name river3d,river3-desktop,River3Monitor -ErrorAction SilentlyContinue) {
    throw 'Existing monitor found. Do not run setup tests on this computer.'
}
function Test-River3FixtureTask {
    $scheduler=New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder=$scheduler.GetFolder('\')
    try { $null=$folder.GetTask('EcoFlow-River3-Monitor'); return $true }
    catch {
        if ($_.Exception.GetBaseException().HResult -in @(-2147024894,-2147024893)) { return $false }
        throw
    }
}
if (Test-River3FixtureTask) { throw 'Existing scheduled task found. Aborting.' }
foreach ($hive in @('HKCU:','HKLM:')) {
    if (Test-Path -LiteralPath (Join-Path $hive 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F3B1C2E-5A4D-4E77-9C3A-1E0F9A2B4C7D}_is1')) {
        throw 'Existing installation found. Aborting.'
    }
}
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

function Invoke-Installer([string]$TargetDir, [string]$TasksArg, [string]$LogFile, [int]$ExpectedExit = 0) {
    $args = @(
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CURRENTUSER",
        ('/DIR="' + $TargetDir + '"'),
        "/TASKS=$TasksArg",
        ('/LOG="' + $LogFile + '"')
    )
    Write-Host "Running Setup: $SetupPath $($args -join ' ')" -ForegroundColor Cyan
    $proc = Start-Process -FilePath $SetupPath -ArgumentList $args -WindowStyle Hidden -PassThru
    $exited = $proc.WaitForExit(90000)
    if (-not $exited) {
        Write-Host "Setup timed out after 90s (PID $($proc.Id))!" -ForegroundColor Red
        Dump-Diagnostics -TargetDir $TargetDir -LogFile $LogFile
        try { $proc.Kill($true) } catch { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        throw "Setup timed out after 90s"
    }
    $proc.Refresh()
    if ($proc.ExitCode -ne $ExpectedExit) {
        Dump-Diagnostics -TargetDir $TargetDir -LogFile $LogFile
        throw "Setup exited with code $($proc.ExitCode)"
    }
}

function Assert-FixtureDir([string]$TargetDir) {
    $base=[IO.Path]::GetFullPath($tempBase).TrimEnd('\')
    $path=(Resolve-Path -LiteralPath $TargetDir).Path.TrimEnd('\')
    $root=(Resolve-Path -LiteralPath $workRoot).Path.TrimEnd('\')
    if ((Split-Path -Parent $root) -ne $base -or
        (Split-Path -Leaf $root) -cne ('river3-setup-e2e-'+$nonce) -or
        ($path -ne $root -and $path -notin @($v2Dir,$failDir,$cleanDir)) -or
        ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing to operate outside this VM fixture.'
    }
}

function Cleanup-InstallDir([string]$TargetDir, [switch]$VerifyPreserved) {
    if (-not (Test-Path -LiteralPath $TargetDir)) { return }
    Assert-FixtureDir $TargetDir
    $cli = Join-Path $TargetDir "river3.exe"
    $cfg = Join-Path $TargetDir "config.toml"
    if (Test-Path -LiteralPath $cli) {
        & $cli --config $cfg daemon stop *> $null
        Start-Sleep -Milliseconds 750
    }
    $unins = Join-Path $TargetDir "unins000.exe"
    if ($VerifyPreserved) {
        Assert-True (Test-Path -LiteralPath $unins -PathType Leaf) 'Missing uninstaller'
        $sentinel = Join-Path $TargetDir 'state\qa-retain.txt'
        [void][IO.Directory]::CreateDirectory((Split-Path -Parent $sentinel))
        Write-Utf8NoBom $sentinel ('owned-by-fixture-'+$nonce)
        $protectedFiles = @($cfg,$sentinel)
        if ($TargetDir -eq $v2Dir) { $protectedFiles += Join-Path $TargetDir 'logs\history.csv' }
        $snapshots = @{}
        foreach ($file in $protectedFiles) { $snapshots[$file] = (Get-FileHash -LiteralPath $file).Hash }
    }
    if (Test-Path -LiteralPath $unins) {
        $p = Start-Process -FilePath $unins -ArgumentList @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART") -WindowStyle Hidden -Wait -PassThru
        Assert-True ($p.ExitCode -eq 0) 'Uninstaller failed'
        Write-Host "Uninstaller exited with code $($p.ExitCode) for $TargetDir" -ForegroundColor DarkGray
    }
    Start-Sleep -Milliseconds 500
    if ($VerifyPreserved) {
        foreach ($file in $protectedFiles) {
            Assert-True (Test-Path -LiteralPath $file -PathType Leaf) 'User data was removed by uninstall'
            Assert-True ((Get-FileHash -LiteralPath $file).Hash -eq $snapshots[$file]) 'User data changed during uninstall'
        }
        if ($TargetDir -eq $v2Dir) {
            Assert-True (Test-Path -LiteralPath (Join-Path $TargetDir 'state\river3.db') -PathType Leaf) 'History database removed'
        }
        foreach ($app in @('river3.exe','river3d.exe','river3-desktop.exe')) {
            Assert-True (-not (Test-Path -LiteralPath (Join-Path $TargetDir $app))) 'Application still installed'
        }
        Assert-True (-not (Test-River3FixtureTask)) 'Unexpected startup registration after uninstall'
    }
    if (Test-Path -LiteralPath $TargetDir) {
        Assert-FixtureDir $TargetDir
        Remove-Item -LiteralPath $TargetDir -Recurse -Force
    }
}

$nonce = [Guid]::NewGuid().ToString("N").Substring(0, 8)
$tempBase = if ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA "Temp" } else { $env:TEMP }
$workRoot = Join-Path $tempBase "river3-setup-e2e-$nonce"
$v2Dir = Join-Path $workRoot "v2-upgrade"
$failDir = Join-Path $workRoot "migrate-failure"
$cleanDir = Join-Path $workRoot "first run"
$logsDir = Join-Path $workRoot "setup-logs"
New-Item -ItemType Directory -Path $v2Dir, (Join-Path $v2Dir "logs"), $failDir, (Join-Path $failDir "logs"), $logsDir -Force | Out-Null

try {
    # =========================================================================
    # Clean install must not start a daemon, even if the installer task was supplied.
    $cleanLog = Join-Path $logsDir 'clean.log'
    Invoke-Installer -TargetDir $cleanDir -TasksArg 'autostart' -LogFile $cleanLog
    $firstExe=Join-Path $cleanDir 'river3.exe'
    $firstCfg=Join-Path $cleanDir 'config.toml'
    Assert-True (Test-Path (Join-Path $cleanDir 'River3-Toolkit.html')) 'Offline toolkit absent'
    Assert-True (Test-Path (Join-Path $cleanDir 'Get-River3Support.ps1')) 'Read-only support absent'
    & $firstExe --config $firstCfg setup-check
    Assert-True ($LASTEXITCODE -eq 20) 'Expected unconfigured first run'
    Assert-True (-not (Test-River3FixtureTask)) 'No automatic registration for a blank source'
    Assert-True (-not (Get-Process -Name river3d -ErrorAction SilentlyContinue)) 'Unexpected first-run process'
    Cleanup-InstallDir -TargetDir $cleanDir -VerifyPreserved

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
    # Real V2 exports may contain gaps before otherwise complete timestamps.
    $csvLines[2] = ([string][char]0 * 96) + $csvLines[2]
    $csvLines[4] = ([string][char]0 * 95) + $csvLines[4]
    $legacyCsv = Join-Path $v2Dir "logs\history.csv"
    Write-Utf8NoBom $legacyCsv (($csvLines -join "`n") + "`n")
    $legacyCsvHash = (Get-FileHash -LiteralPath $legacyCsv).Hash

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

    Assert-True ($migrateText1 -match 'Padded V2 timestamps\s+2') 'Expected two recoverable V2 timestamps'
    Assert-True ((Get-FileHash -LiteralPath $legacyCsv).Hash -eq $legacyCsvHash) 'Original V2 data rewritten'
    Assert-True ((Get-Content -LiteralPath $setupLog1 -Raw).Contains('MIGRATION PREFLIGHT OK')) 'Preflight did not run'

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
    Assert-True ($autostartCheck.status -eq "OK") "doctor autostart task not registered/ready: $($autostartCheck | ConvertTo-Json -Compress)"
    $instanceCheck = $doctor.checks | Where-Object { $_.name -eq "instance" }
    Assert-True ($instanceCheck.status -eq "OK") "doctor instance check expected running daemon: $($instanceCheck | ConvertTo-Json -Compress)"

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

    # This installer never kills same-named processes. Close this fixture explicitly.
    & $cliExe --config $cfgPath daemon stop
    Assert-True ($LASTEXITCODE -eq 0) 'Fixture stop failed'
    Start-Sleep -Milliseconds 900
    $setupLog2 = Join-Path $logsDir "upgrade-pass2.log"
    Invoke-Installer -TargetDir $v2Dir -TasksArg "autostart" -LogFile $setupLog2

    $migrateText2 = Get-Content -LiteralPath $migrateLog -Raw -Encoding UTF8
    Write-Host "Pass 2 migrate.log:`n$migrateText2"
    Assert-True ($migrateText2 -match "status=OK") "Pass 2 migrate.log missing status=OK"
    Assert-True ($migrateText2 -match "History rows imported\s+0") "Pass 2 should import 0 duplicate rows"

    $hist2 = ((& $cliExe --config $cfgPath history --hours 0 --json) -join "`n") | ConvertFrom-Json
    Assert-True ($hist2.rows -eq 5) "Expected exactly 5 history rows after idempotent re-upgrade, got $($hist2.rows)"

    Assert-True ((Get-FileHash -LiteralPath $legacyCsv).Hash -eq $legacyCsvHash) 'V2 CSV changed on retry'

    # Clean up Scenario 1 before Scenario 2 so registry/task state starts clean
    Cleanup-InstallDir -TargetDir $v2Dir -VerifyPreserved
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

    $setupLogFail = Join-Path $logsDir "upgrade-precheck.log"
    $failConfig = Join-Path $failDir 'config.toml'
    $failHash = (Get-FileHash -LiteralPath $failConfig).Hash
    $failMigrateLog = Join-Path $failDir "logs\migrate.log"
    Invoke-Installer -TargetDir $failDir -TasksArg "autostart" -LogFile $setupLogFail -ExpectedExit 7
    Assert-True (-not (Test-River3FixtureTask)) 'No registration after preflight failure'
    Assert-True (-not (Get-Process -Name river3d -ErrorAction SilentlyContinue)) 'No daemon after preflight failure'
    Assert-True (-not (Test-Path -LiteralPath $failMigrateLog)) 'Preflight must not create a migration log'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $failDir 'river3.exe'))) 'Unexpected file replacement'
    Assert-True ((Get-FileHash -LiteralPath $failConfig).Hash -eq $failHash) 'Config changed during preflight'
    $setupLogFailText = Get-Content -LiteralPath $setupLogFail -Raw
    Assert-True ($setupLogFailText.Contains("MIGRATION PREFLIGHT FAILED [R3-I40]")) 'Missing preflight diagnostic'
    Assert-True ($setupLogFailText -notmatch '!!!corrupt|ecoflow.app_password') 'Inno log leaked fields'

    # A damaged database is beyond the scope of the read-only input check.
    # Installation stops with 40 after copying and must never register or start.
    Write-Utf8NoBom $failConfig $v2Config
    $failHash = (Get-FileHash -LiteralPath $failConfig).Hash
    $db = Join-Path $failDir 'state\river3.db'
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $db))
    Write-Utf8NoBom $db 'INVALID DATABASE FIXTURE'
    $dbHash = (Get-FileHash -LiteralPath $db).Hash
    $setupLogFail = Join-Path $logsDir "upgrade-fail-case.log"
    Invoke-Installer -TargetDir $failDir -TasksArg "autostart" -LogFile $setupLogFail -ExpectedExit 40
    Assert-True (-not (Test-River3FixtureTask)) 'No registration after migration failure'
    Assert-True (-not (Get-Process -Name river3d -ErrorAction SilentlyContinue)) 'No daemon after migration failure'
    Assert-True ((Get-FileHash -LiteralPath $failConfig).Hash -eq $failHash) 'Original config changed'
    Assert-True ((Get-FileHash -LiteralPath $db).Hash -eq $dbHash) 'Broken database overwritten'
    $failMigrateText = Get-Content -LiteralPath $failMigrateLog -Raw -Encoding UTF8
    Assert-True ($failMigrateText.Contains('status=FAILED') -and $failMigrateText.Contains('R3-I40')) 'Missing migration failure'
    $setupLogFailText = Get-Content -LiteralPath $setupLogFail -Raw
    Assert-True ($setupLogFailText.Contains('MIGRATION FAILED [R3-I40]')) 'Missing installer diagnostic'
    Assert-True (($setupLogFailText + $failMigrateText) -notmatch '!!!corrupt|ecoflow.app_password|INVALID DATABASE FIXTURE') 'Unexpected raw diagnostic'

    Write-Host "ALL V2->V3 SETUP OVERWRITE-UPGRADE E2E CHECKS PASSED!" -ForegroundColor Green
} finally {
    Cleanup-InstallDir -TargetDir $failDir
    Cleanup-InstallDir -TargetDir $v2Dir
    Cleanup-InstallDir -TargetDir $cleanDir
    if (Test-Path -LiteralPath $workRoot) {
        Assert-FixtureDir $workRoot
        Remove-Item -LiteralPath $workRoot -Recurse -Force
    }
}
