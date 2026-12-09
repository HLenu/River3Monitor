<#
.SYNOPSIS
    Long-run stability and resource-leak sampler for River3Monitor V3 (168h soak harness).
.DESCRIPTION
    Periodically records river3d.exe (and optional river3-desktop.exe) Working Set, Private Bytes,
    CPU %, Thread count, Handle count, TCP socket count, IPC telemetry freshness, source generation
    (reconnect counter), and BLE/MQTT reconnect log counts into a CSV file.
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$ConfigPath,

    [string]$River3Bin = (Join-Path $PSScriptRoot "..\target\release\river3.exe"),

    [string]$OutCsv = "soak_metrics.csv",

    [int]$IntervalSeconds = 60,

    [int]$DurationSeconds = 0
)

$ErrorActionPreference = "Stop"
$resolvedCfg = (Resolve-Path $ConfigPath).Path
$resolvedBin = (Resolve-Path $River3Bin).Path
$cores = [Environment]::ProcessorCount

if (-not (Test-Path $OutCsv)) {
    "ts_iso,daemon_pid,uptime_secs,source,generation,fresh,grid,soc,in_w,out_w,temp_c,ws_mb,priv_mb,cpu_sys_pct,cpu_1c_pct,threads,handles,tcp_conns,gui_pid,gui_ws_mb,gui_priv_mb,log_ble_reconnects,log_mqtt_reconnects" |
        Set-Content -Path $OutCsv -Encoding UTF8
}

# Derive log path relative to config directory if monitor.log_file is present
$cfgDir = Split-Path -Parent $resolvedCfg
$logFile = Join-Path $cfgDir "logs\monitor.log"
$cfgRaw = Get-Content $resolvedCfg -Raw
if ($cfgRaw -match '(?m)^\s*log_file\s*=\s*"([^"]+)"') {
    $lf = $Matches[1]
    $logFile = if ([System.IO.Path]::IsPathRooted($lf)) { $lf } else { Join-Path $cfgDir $lf }
}

$startTime = Get-Date
$prevCpu = $null
$prevTime = $null
$prevPid = $null

Write-Host "Soak sampler started: cfg=$resolvedCfg out=$OutCsv interval=${IntervalSeconds}s"

while ($true) {
    $now = Get-Date
    $ts = $now.ToString("yyyy-MM-ddTHH:mm:ssK")
    $statusJson = (& $resolvedBin -c $resolvedCfg status --json 2>$null) -join "`n"
    if ($LASTEXITCODE -eq 0 -and $statusJson) {
        $st = $statusJson | ConvertFrom-Json
        $dpid = [int]$st.pid
        $proc = Get-Process -Id $dpid -ErrorAction SilentlyContinue
        if ($proc) {
            $cpuSec = $proc.TotalProcessorTime.TotalSeconds
            $cpu1c = 0.0
            $cpuSys = 0.0
            if ($null -ne $prevCpu -and $prevPid -eq $dpid) {
                $dt = ($now - $prevTime).TotalSeconds
                if ($dt -gt 0.1) {
                    $cpu1c = (($cpuSec - $prevCpu) / $dt) * 100.0
                    $cpuSys = $cpu1c / $cores
                }
            }
            $prevCpu = $cpuSec
            $prevTime = $now
            $prevPid = $dpid

            $wsMb = [math]::Round($proc.WorkingSet64 / 1MB, 3)
            $privMb = [math]::Round($proc.PrivateMemorySize64 / 1MB, 3)
            $threads = $proc.Threads.Count
            $handles = $proc.HandleCount
            $tcp = (Get-NetTCPConnection -OwningProcess $dpid -ErrorAction SilentlyContinue | Measure-Object).Count

            $guiProc = Get-Process -Name "river3-desktop" -ErrorAction SilentlyContinue | Select-Object -First 1
            $gPid = if ($guiProc) { $guiProc.Id } else { "" }
            $gWs = if ($guiProc) { [math]::Round($guiProc.WorkingSet64 / 1MB, 3) } else { "" }
            $gPriv = if ($guiProc) { [math]::Round($guiProc.PrivateMemorySize64 / 1MB, 3) } else { "" }

            $bleReconn = 0
            $mqttReconn = 0
            if (Test-Path $logFile) {
                $bleReconn = (Select-String -Path $logFile -SimpleMatch "BLE session ended" -ErrorAction SilentlyContinue | Measure-Object).Count
                $mqttReconn = (Select-String -Path $logFile -SimpleMatch "App MQTT disconnected" -ErrorAction SilentlyContinue | Measure-Object).Count
            }

            $row = "{0},{1},{2},{3},{4},{5},{6},{7},{8},{9},{10},{11},{12},{13:N4},{14:N4},{15},{16},{17},{18},{19},{20},{21},{22}" -f `
                $ts, $dpid, $st.uptime_secs, $st.primary.source, $st.primary.source_generation, `
                $st.primary.fresh, $st.primary.grid, $st.primary.soc, $st.primary.in_w, $st.primary.out_w, $st.primary.temp_c, `
                $wsMb, $privMb, $cpuSys, $cpu1c, $threads, $handles, $tcp, $gPid, $gWs, $gPriv, $bleReconn, $mqttReconn
            Add-Content -Path $OutCsv -Value $row -Encoding UTF8
            Write-Host $row
        }
    } else {
        Write-Host "$ts [WARN] river3 status unavailable (daemon stopped or starting)"
    }

    if ($DurationSeconds -gt 0 -and ((Get-Date) - $startTime).TotalSeconds -ge $DurationSeconds) {
        break
    }
    Start-Sleep -Seconds $IntervalSeconds
}
