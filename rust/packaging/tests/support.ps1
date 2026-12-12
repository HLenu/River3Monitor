# Synthetic tasks only. No changes to the Windows Task Scheduler, power or daemon.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot '..\Get-River3Support.ps1')
$count=0
function Test-Equal($got,$want,$name) {
    if ($got -cne $want) { throw "$name expected $want, got $got" }
    $script:count++
    Write-Output "PASS $name"
}
function New-Items($value) {
    $obj=[pscustomobject]@{Count=1; Value=$value}
    $obj | Add-Member -MemberType ScriptMethod -Name Item -Value { param($i) if ($i -ne 1) { throw 'Invalid index' }; $this.Value }
    return $obj
}
function New-Sample([int]$Ms) {
    return [pscustomobject]@{
        pid=42;uptime_secs=[Math]::Floor($Ms/1000.0);config_path='do-not-send'
        primary=[pscustomobject]@{source='ble';source_generation=2;device_id='PRIVATE';offline=$false;fresh=$true;grid='online';observed_grid='online';ts_epoch=1000+$Ms/1000;sample_at_ms=$Ms;device_name='redacted'}
        shutdown=[pscustomobject]@{armed=$false;dry_run=$false}
    }
}
function Push-TestSample([int]$Ms) {
    Update-River3SupportTracker $track (New-Sample $Ms) (1000+$Ms/1000) 10
}
function Get-TestCode([string]$Task='E') { (Format-River3SupportResult $track $Task).code }
$temp=Join-Path ([IO.Path]::GetTempPath()) ('river3-support-fixture-'+[guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($temp)
$cfg=Join-Path $temp 'fixture temp.toml'
$exe=Join-Path $temp 'river3d.exe'
try {
    [IO.File]::WriteAllText($cfg,'')
    [IO.File]::WriteAllText($exe,'')
    $act=[pscustomobject]@{Path=$exe;Type=0;Arguments=('--config "'+$cfg+'"')}
    $trig=[pscustomobject]@{Enabled=$true;Type=9;UserId=$env:USERNAME}
    $owner=[pscustomobject]@{LogonType=3;UserId=$env:USERNAME}
    $task=[pscustomobject]@{Enabled=$true;Definition=[pscustomobject]@{Principal=$owner;Triggers=(New-Items $trig);Actions=(New-Items $act)}}
    Test-Equal (Get-River3SupportTaskState $task $cfg) E 'valid logon action with spaces'
    $other=[IO.Directory]::CreateDirectory((Join-Path $temp 'old'))
    $shadow=Join-Path $other.FullName 'river3d.exe'
    try {
        [IO.File]::WriteAllText($shadow,'')
        $act.Path=$shadow
        Test-Equal (Get-River3SupportTaskState $task $cfg) T 'old installation with same executable name'
        $act.Path=$exe
    } finally {
        if ([IO.File]::Exists($shadow)) {[IO.File]::Delete($shadow)}
        [IO.Directory]::Delete($other.FullName,$false)
    }
    $owner.UserId='other-domain\other-owner'
    Test-Equal (Get-River3SupportTaskState $task $cfg) T 'foreign principal'
    $owner.UserId=$env:USERNAME; $owner.LogonType=5
    Test-Equal (Get-River3SupportTaskState $task $cfg) T 'unexpected logon mode'
    $owner.LogonType=3; $trig.UserId='other-domain\other-owner'
    Test-Equal (Get-River3SupportTaskState $task $cfg) N 'foreign logon trigger'
    $trig.UserId=''
    Test-Equal (Get-River3SupportTaskState $task $cfg) E 'any-user trigger with current owner'
    $task.Enabled=$false
    Test-Equal (Get-River3SupportTaskState $task $cfg) D 'disabled registration'
    $task.Enabled=$true;$trig.Enabled=$false
    Test-Equal (Get-River3SupportTaskState $task $cfg) N 'disabled trigger'
    $trig.Enabled=$true;$trig.Type=2
    Test-Equal (Get-River3SupportTaskState $task $cfg) N 'non-logon trigger'
    $trig.Type=9;$act.Arguments+=' --extra'
    Test-Equal (Get-River3SupportTaskState $task $cfg) T 'mismatched arguments'
    $act.Arguments='--config "X:\fixture-other\config.toml"'
    Test-Equal (Get-River3SupportTaskState $task $cfg) T 'foreign configuration'
    Test-Equal (Get-River3SupportLookupError -2147024894) M 'missing task'
    Test-Equal (Get-River3SupportLookupError -2147024893) M 'missing folder'
    Test-Equal (Get-River3SupportLookupError -2147024891) U 'access denied not missing'
    Test-Equal (Get-River3SupportLookupError -2147467259) U 'unavailable scheduler'
    $track=New-River3SupportTracker
    Test-Equal (Get-TestCode) R3S1-UDE0U 'unreachable daemon'
    Push-TestSample 0;Push-TestSample 0
    Test-Equal (Get-TestCode) R3S1-BRE1O 'repeated tick'
    Push-TestSample 10000;Push-TestSample 20000
    Test-Equal (Get-TestCode) R3S1-BRE3O 'three fresh samples'
    Test-Equal (Get-TestCode M) R3S1-BRM3O 'missing startup with live samples'
    Test-Equal (Get-TestCode U) R3S1-BRU3O 'unknown startup with live samples'
    Test-Equal (Format-River3SupportResult $track 'U').ready $false 'unknown is not healthy'
    $summary=Format-River3SupportResult $track 'E' | ConvertTo-Json -Compress
    Test-Equal ([bool]($summary -match 'PRIVATE|redacted|do-not-send|device_id|path|pid|user|1000')) $false 'allowlisted no personal identifiers'
    $s=New-Sample 20000
    $s.uptime_secs=51;$s.primary.ts_epoch=1051
    Update-River3SupportTracker $track $s 1051 10
    Test-Equal (Get-TestCode) R3S1-BSE0O 'new IPC tick with frozen reading'
    Push-TestSample 52000
    Test-Equal (Get-TestCode) R3S1-BRE1O 'fresh recovery'
    $s=New-Sample 53000;$s.primary.offline=$true
    Update-River3SupportTracker $track $s 1053 10
    Test-Equal (Get-TestCode) R3S1-BOE0O 'device offline'
    $s=New-Sample 54000;$s.primary.grid='unknown'
    Update-River3SupportTracker $track $s 1054 10
    Test-Equal (Get-TestCode) R3S1-BGE0O 'mains unknown'
    $s=New-Sample 55000;$s.primary.sample_at_ms=$null
    Update-River3SupportTracker $track $s 1055 10
    Test-Equal (Get-TestCode) R3S1-BWE0O 'no initial reading'
    $s=New-Sample 56000;$s.primary.ts_epoch=2000
    Update-River3SupportTracker $track $s 1056 10
    Test-Equal (Get-TestCode) R3S1-BSE0O 'future timestamp'
    Push-TestSample 57000;Push-TestSample 58000
    $s=New-Sample 59000;$s.pid=99
    Update-River3SupportTracker $track $s 1059 10
    Test-Equal (Get-TestCode) R3S1-BRE1O 'daemon changed'
    $s=New-Sample 60000;$s.primary.source='nonstandard-private'
    Update-River3SupportTracker $track $s 1060 10
    Test-Equal (Get-TestCode) R3S1-URE1O 'unknown source masked'
    foreach($tick in @(61,62)) {
        $s=New-Sample ($tick*1000);$s.primary.source='nonstandard-private'
        Update-River3SupportTracker $track $s (1000+$tick) 10
    }
    Test-Equal (Format-River3SupportResult $track E).ready $false 'unrecognized source cannot pass'
    $s=New-Sample 63000;$s.primary.source_generation=$null
    Update-River3SupportTracker $track $s 1063 10
    Test-Equal (Get-TestCode) R3S1-UDE0U 'malformed stream'
    foreach($bad in @(-1,0.4,[double]::NaN,[double]::PositiveInfinity,'63000','secret')) {
        $s=New-Sample 63000;$s.primary.sample_at_ms=$bad
        Update-River3SupportTracker $track $s 1063 10
        Test-Equal (Get-TestCode) R3S1-BSE0O 'invalid sample metadata'
    }
    Push-TestSample 64000;Push-TestSample 65000
    $s=New-Sample 66000;$s.primary.source_generation=3
    Update-River3SupportTracker $track $s 1066 10
    Test-Equal (Get-TestCode) R3S1-BRE1O 'source generation changed'
    Push-TestSample 67000;Push-TestSample 68000
    $s=New-Sample 69000;$s.primary.device_id='different'
    Update-River3SupportTracker $track $s 1069 10
    Test-Equal (Get-TestCode) R3S1-BRE1O 'device changed'
    Push-TestSample 70000;Push-TestSample 71000
    Push-TestSample 101000
    Test-Equal (Get-TestCode) R3S1-BRE1O 'long gap resets confirmation'
    Push-TestSample 100000
    Test-Equal (Get-TestCode) R3S1-BSE0O 'clock pushes back'
    Push-TestSample 101000
    Test-Equal (Get-TestCode) R3S1-BSE0O 'replayed watermark remains stale'
    Push-TestSample 102000
    Test-Equal (Get-TestCode) R3S1-BRE1O 'new sample after replay'
    Update-River3SupportTracker $track $null 1103 10
    Test-Equal (Get-TestCode) R3S1-UDE0U 'disconnected drops cached data'
    Write-Output "TOTAL $count"
} finally {
    # Only the three exact names created above in a newly allocated private folder.
    foreach ($file in @($cfg,$exe)) { if ([IO.File]::Exists($file)) { [IO.File]::Delete($file) } }
    [IO.Directory]::Delete($temp,$false)
}
