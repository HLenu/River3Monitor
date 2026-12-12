# River3Monitor V3 | read-only support for an existing Windows installation.
# No config parsing, file writes, elevation, launch, registration or remote calls.
[CmdletBinding()]
param(
    [string]$ConfigPath = (Join-Path $PSScriptRoot 'config.toml'),
    [string]$TaskName = 'EcoFlow-River3-Monitor',
    [ValidateRange(1,3600)][int]$PollSeconds = 10,
    [ValidateRange(0,180)][int]$ObserveSeconds = 35,
    [switch]$Json
)

function Test-River3SupportOwner {
    param([string]$Name)
    if ([string]::IsNullOrWhiteSpace($Name)) { return $false }
    if ($Name -eq $env:USERNAME -or $Name -eq "$env:USERDOMAIN\$env:USERNAME") { return $true }
    if ($Name.StartsWith('S-1-')) {
        $identity=[System.Security.Principal.WindowsIdentity]::GetCurrent()
        try { return ($identity.User.Value -eq $Name) } finally { $identity.Dispose() }
    }
    return $false
}

function Get-River3SupportTaskState {
    param([object]$Task,[string]$ExpectedConfig)
    try {
        if ($null -eq $Task) { return 'U' }
        if (-not $Task.Enabled) { return 'D' }
        $principal=$Task.Definition.Principal
        if ([string]::IsNullOrWhiteSpace($principal.UserId)) { return 'U' }
        if ($principal.LogonType -ne 3 -or -not (Test-River3SupportOwner $principal.UserId)) { return 'T' }
        $triggers=$Task.Definition.Triggers
        $login=$false
        for ($i=1; $i -le $triggers.Count; $i++) {
            $trigger=$triggers.Item($i)
            if ($trigger.Type -eq 9 -and $trigger.Enabled -and
                ([string]::IsNullOrEmpty($trigger.UserId) -or (Test-River3SupportOwner $trigger.UserId))) { $login=$true }
        }
        if (-not $login) { return 'N' }
        $actions=$Task.Definition.Actions
        if ($actions.Count -ne 1) { return 'T' }
        $action=$actions.Item(1)
        if ($action.Type -ne 0) { return 'T' }
        $exe=([string]$action.Path).Trim().Trim('"')
        $line=([string]$action.Arguments).Trim()
        $file=[IO.Path]::GetFileName($exe)
        if ($file -eq 'river3.exe') {
            if (-not $line.StartsWith('run ')) { return 'T' }
            $line=$line.Substring(4).TrimStart()
        } elseif ($file -ne 'river3d.exe') { return 'T' }
        if ($line -cnotmatch '^--config\s+(?:"([^"]+)"|([^"\s]+))$') { return 'T' }
        $cfg=if ($Matches[1]) { $Matches[1] } else { $Matches[2] }
        if ($cfg -notmatch '^[A-Za-z]:\\' -or $exe -notmatch '^[A-Za-z]:\\') { return 'T' }
        if ([IO.Path]::GetFullPath($cfg) -ne $ExpectedConfig) { return 'T' }
        # For the standard folder, a stale copy with the correct file name is not the installed image.
        # Keep supporting external configuration directories without an adjacent image.
        $adjacent=Join-Path ([IO.Path]::GetDirectoryName($ExpectedConfig)) $file
        if ((Test-Path -LiteralPath $adjacent -PathType Leaf -ErrorAction Stop) -and
            [IO.Path]::GetFullPath($exe) -ne [IO.Path]::GetFullPath($adjacent)) { return 'T' }
        foreach ($item in @($cfg,$exe)) {
            if (-not (Test-Path -LiteralPath $item -PathType Leaf -ErrorAction Stop)) { return 'T' }
        }
        return 'E'
    } catch { return 'U' }
}

function Get-River3SupportLookupError {
    param([int]$Code)
    # Only an exact GetTask lookup can establish absence.
    if ($Code -in @(-2147024894,-2147024893)) { return 'M' }
    return 'U'
}

function Get-River3SupportRegistration {
    param([string]$Name,[string]$Path)
    try {
        $scheduler=New-Object -ComObject Schedule.Service -ErrorAction Stop
        $scheduler.Connect()
        $folder=$scheduler.GetFolder('\')
        try { $task=$folder.GetTask($Name) }
        catch { return Get-River3SupportLookupError ($_.Exception.GetBaseException().HResult) }
        return Get-River3SupportTaskState $task $Path
    } catch { return 'U' }
}

function Read-River3SupportSnapshot {
    param([string]$Path)
    $hashTool=[Security.Cryptography.SHA256]::Create()
    try { $hash=$hashTool.ComputeHash([Text.Encoding]::UTF8.GetBytes($Path.ToLowerInvariant())) }
    finally { $hashTool.Dispose() }
    $suffix=[BitConverter]::ToString($hash,0,6).Replace('-','').ToLowerInvariant()
    $pipe=[IO.Pipes.NamedPipeClientStream]::new('.',('river3-monitor-v3-'+$suffix),[IO.Pipes.PipeDirection]::InOut,[IO.Pipes.PipeOptions]::Asynchronous)
    try {
        $pipe.Connect(1800)
        $writer=[IO.StreamWriter]::new($pipe,[Text.UTF8Encoding]::new($false))
        $writer.AutoFlush=$true
        $writer.WriteLine('{"id":1,"request":{"type":"get_status"}}')
        $reader=[IO.StreamReader]::new($pipe)
        $replyLine=$reader.ReadLineAsync()
        if (-not $replyLine.Wait(2500)) { return $null }
        $reply=$replyLine.Result | ConvertFrom-Json -ErrorAction Stop
        if ($reply.ok -ne $true -or $reply.id -ne 1) { return $null }
        $status=$reply.payload.data
        if (-not $status.primary -or -not $status.shutdown -or [string]::IsNullOrEmpty($status.config_path)) { return $null }
        $reported=([string]$status.config_path) -replace '^\\\\\?\\',''
        if ([IO.Path]::GetFullPath($reported) -ne $Path) { return $null }
        return $status
    } catch { return $null }
    finally { $pipe.Dispose() }
}

function New-River3SupportTracker {
    return @{ Last=$null; Stream=$null; Count=0; Seen=$null; Source='U'; State='D'; Safety='U' }
}

function Test-River3SupportNumber {
    param($Value,[switch]$Integral)
    if ($Value -isnot [int] -and $Value -isnot [long] -and $Value -isnot [double] -and $Value -isnot [decimal]) {return $false}
    $v=[double]$Value
    if ([double]::IsNaN($v) -or [double]::IsInfinity($v) -or $v -lt 0 -or $v -gt 9007199254740991) {return $false}
    return (-not $Integral -or [Math]::Truncate($v) -eq $v)
}

function Update-River3SupportTracker {
    param([hashtable]$Tracker,[object]$Status,[double]$Epoch,[int]$Interval)
    $limit=[Math]::Max(15,3*$Interval)
    $Tracker.State='D';$Tracker.Safety='U';$Tracker.Source='U'
    if (-not $Status -or $Status.shutdown.dry_run -isnot [bool] -or $Status.shutdown.armed -isnot [bool]) {
        $Tracker.Count=0
        return
    }
    $s=$Status.primary
    if ($null -eq $s -or $s.device_id -isnot [string] -or $s.source -isnot [string] -or
        -not (Test-River3SupportNumber $Status.pid -Integral) -or $Status.pid -le 0 -or
        -not (Test-River3SupportNumber $Status.uptime_secs -Integral) -or
        -not (Test-River3SupportNumber $s.source_generation -Integral)) {
        $Tracker.Count=0
        return
    }
    $Tracker.Source=switch ([string]$s.source) {
        'ble' {'B'} 'local' {'L'} 'public' {'P'} 'app' {'A'} 'heartbeat' {'H'} default {'U'}
    }
    $Tracker.Safety=if ($Status.shutdown.dry_run) {'D'} elseif ($Status.shutdown.armed) {'A'} else {'O'}
    $stream=@([string]$Status.pid,[string]$s.source_generation,[string]$s.source,[string]$s.device_id) -join [char]0
    if ($Tracker.Stream -cne $stream) {
        $Tracker.Stream=$stream;$Tracker.Last=$null;$Tracker.Count=0;$Tracker.Seen=$null
    }
    if ($null -ne $Tracker.Seen -and ($Epoch-$Tracker.Seen -ge $limit -or $Epoch -lt $Tracker.Seen-5)) { $Tracker.Count=0 }
    $Tracker.State='S'
    if ($s.offline -eq $true) { $Tracker.State='O' }
    elseif ($null -eq $s.sample_at_ms) { $Tracker.State='W' }
    elseif ($s.fresh -is [bool] -and $s.fresh -and $s.offline -is [bool] -and
            (Test-River3SupportNumber $s.sample_at_ms -Integral) -and
            (Test-River3SupportNumber $s.ts_epoch) -and $s.ts_epoch -gt 0) {
        $age=$Epoch-[double]$s.ts_epoch
        $delta=[double]$Status.uptime_secs-([double]$s.sample_at_ms/1000.0)
        $elapsed=[Math]::Max(0.0,$age)+[Math]::Max(0.0,$delta)
        $ms=[long]$s.sample_at_ms
        if ($age -ge -5.0 -and $delta -gt -1.0 -and $elapsed -lt $limit -and $ms -ge 0 -and
            ($null -eq $Tracker.Last -or $ms -ge $Tracker.Last)) {
            $new=$null -eq $Tracker.Last -or $ms -gt $Tracker.Last
            if ($new) { $Tracker.Seen=$Epoch-$elapsed; $Tracker.Last=$ms }
            if ($s.grid -notin @('online','offline') -or $s.grid -ne $s.observed_grid) { $Tracker.State='G' }
            elseif ($new -or $Tracker.Count -gt 0) {
                $Tracker.State='R'
                if ($new) { $Tracker.Count=[Math]::Min(3,1+[int]$Tracker.Count) }
            }
        }
    }
    if ($Tracker.State -ne 'R') { $Tracker.Count=0 }
}

function Format-River3SupportResult {
    param([hashtable]$Tracker,[string]$Registration)
    if ($Registration -cnotmatch '^[EMDNTUQ]$') { $Registration='U' }
    $code='R3S1-'+$Tracker.Source+$Tracker.State+$Registration+$Tracker.Count+$Tracker.Safety
    if ($code -cnotmatch '^R3S1-[BLAPHU][FCDWSOGR][EMDNTUQ][0-3][OADU]$') { throw 'Invalid support state' }
    [pscustomobject][ordered]@{
        schema='river3.support.v1'
        code=$code
        sampling=(@{D='unavailable';W='waiting';S='stale';O='offline';G='mains_pending';R='receiving'})[$Tracker.State]
        samples=[int]$Tracker.Count
        startup=(@{E='enabled';M='missing';D='disabled';N='no_trigger';T='wrong_target';U='unknown';Q='unchecked'})[$Registration]
        shutdown=(@{A='enabled';D='dry_run';O='off';U='unknown'})[$Tracker.Safety]
        ready=($Tracker.Source -ne 'U' -and $Tracker.State -eq 'R' -and $Tracker.Count -eq 3 -and $Registration -eq 'E')
    }
}

# Dot-source only to exercise the same pure classification functions on synthetic data.
if ($MyInvocation.InvocationName -eq '.') { return }
$ErrorActionPreference='Stop'
$resolved=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ConfigPath)
$resolved=[IO.Path]::GetFullPath($resolved)
if ($resolved -notmatch '^[A-Za-z]:\\') { throw 'Use a local Windows drive path.' }
$registration=Get-River3SupportRegistration $TaskName $resolved
$tracker=New-River3SupportTracker
$watch=[Diagnostics.Stopwatch]::StartNew()
do {
    $snapshot=Read-River3SupportSnapshot $resolved
    $epoch=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()/1000.0
    Update-River3SupportTracker $tracker $snapshot $epoch $PollSeconds
    if ($tracker.Count -eq 3 -or $tracker.State -eq 'D' -or $watch.Elapsed.TotalSeconds -ge $ObserveSeconds) { break }
    Start-Sleep -Milliseconds ([Math]::Min(2000,[Math]::Max(250,500*$PollSeconds)))
} while ($true)
if ($ObserveSeconds -gt 0 -and $tracker.Count -gt 0) { $registration=Get-River3SupportRegistration $TaskName $resolved }
$result=Format-River3SupportResult $tracker $registration
if ($Json) { $result | ConvertTo-Json -Compress } else { $result.code }
