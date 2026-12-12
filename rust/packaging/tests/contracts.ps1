# Source-level invariants. No installer, daemon, task or power action is invoked.
$ErrorActionPreference='Stop'
$pkg=(Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$repo=Split-Path -Parent (Split-Path -Parent $pkg)
function Get-ContentExact([string]$Name){[IO.File]::ReadAllText((Join-Path $repo $Name))}
$count=0
function Assert-Contract([bool]$ok,[string]$name){
    if (-not $ok) {throw "FAIL $name"}
    $script:count++
    Write-Output "PASS $name"
}
foreach ($file in (Get-ChildItem $pkg -Recurse -Filter '*.ps1' -File)) {
    $tokens=$null;$errors=$null
    $null=[Management.Automation.Language.Parser]::ParseFile($file.FullName,[ref]$tokens,[ref]$errors)
    Assert-Contract ($errors.Count -eq 0) ('PowerShell parse '+$file.Name)
}
$iss=Get-ContentExact 'rust/packaging/river3-v3.iss'
$build=Get-ContentExact 'rust/packaging/build-release.ps1'
$conf=Get-ContentExact 'config.example.toml'
$installer=Get-ContentExact 'rust/packaging/install-v3.ps1'
$probe=Get-ContentExact 'rust/packaging/Get-River3Support.ps1'
$ui=Get-ContentExact 'rust/crates/river3-desktop/src/pages/settings.rs'
$worker=Get-ContentExact 'rust/crates/river3-desktop/src/ipc_client.rs'
$ci=Get-ContentExact '.github/workflows/v3-rust.yml'
$csv=Get-ContentExact 'rust/crates/river3-storage/src/sqlite.rs'
$html=Get-ContentExact 'rust/packaging/River3-Toolkit.html'
$manifest=Get-ContentExact 'rust/Cargo.toml'
$version=[regex]::Match($manifest,'(?m)^version = "([^"]+)"').Groups[1].Value
Assert-Contract ($version -and $iss.Contains($version) -and $build.Contains($version)) 'version alignment'
Assert-Contract ($conf -match '(?m)^auto_shutdown\s*=\s*false' -and $conf -match '(?m)^channels\s*=\s*\["console"\]') 'monitor-only local defaults'
Assert-Contract ($conf -notmatch '(?m)^(?:app_email|app_password|device_sn|access_key|secret_key|user_id|address|token|webhook)\s*=\s*"[^"]+') 'empty template identity'
Assert-Contract ($iss -notmatch 'taskkill|schtasks|CloseApplications=force|ReadUtf8LogSnippet') 'no broad process kill or raw log copy'
Assert-Contract ($iss -match 'CloseApplications=no' -and $iss.Contains('fmOpenReadWrite or fmShareExclusive')) 'check exact file availability'
Assert-Contract ($iss.Contains('onlyifdoesntexist uninsneveruninstall')) 'existing config kept'
Assert-Contract ($iss.Contains('daemon uninstall --if-owned') -and $iss.Contains('daemon install --register-only')) 'scoped task maintenance'
foreach ($legacy in @('River3DaemonStop','River3DesktopKill','River3DaemonKill')) {
    Assert-Contract ($iss -match ('(?m)^Filename: .*Parameters: "--version".*RunOnceId: "'+$legacy+'"')) ('legacy uninstall action superseded '+$legacy)
}
$flow=$iss.Substring($iss.IndexOf('procedure CurStepChanged'))
$pos=-1
foreach ($event in @("RunCli('migrate","RunCli('setup-check","if Status = 20","if Status = 22","WizardIsTaskSelected('autostart')","RunCli('daemon install --register-only","RunCli('daemon start")) {
    $at=$flow.IndexOf($event)
    Assert-Contract ($at -gt $pos) ('ordered installer step '+$event)
    $pos=$at
}
foreach ($item in @(40,41,42,43)) {
    Assert-Contract ($flow -match ("MarkFailure\("+$item+",[^\r\n]+;\s+Exit;") -and $html.Contains("R3-I$item")) ('installer issue map '+$item)
}
foreach ($status in @(20,22)) {
    $branch=[regex]::Match($flow,("(?s)if Status = "+$status+" then\s+begin(.*?)end;")).Groups[1].Value
    Assert-Contract ($branch -match 'Exit;\s*$' -and $branch -notmatch 'RunCli\(') ('no registration for status '+$status)
}
foreach ($entry in @('River3-Toolkit.html','Get-River3Support.ps1','START-HERE.txt')) {
    Assert-Contract ($iss.Contains($entry) -and $build.Contains($entry)) ('staged and installed '+$entry)
}
Assert-Contract ($build -notmatch 'Remove-Item' -and $build.Contains("'/O-'")) 'non-destructive staging, no-output compilation'
Assert-Contract ($installer -notmatch 'ExecutionPolicy|Get-Command|Set-MpPreference' -and $installer.Contains('if ($Health -or')) 'maintenance defaults to local health'
Assert-Contract ($probe.Contains('"type":"get_status"') -and $probe -notmatch 'Start-Process|Stop-Process|RegisterTask|\.Run\(|Set-Content|Out-File|\.DeleteTask|Invoke-WebRequest') 'read-only installed support'
Assert-Contract ($ui.Contains('app.client.scan_local()') -and $worker.Contains('Command::LocalScan') -and $worker.Contains('warnings.is_empty()')) 'cold-start scan reachable before daemon'
Assert-Contract ($ui.Contains('check.count == 3') -and $ui.Contains('!s.shutdown.armed') -and $worker.Contains('register_for_setup')) 'fresh data and owner gesture before signup'
$header=[regex]::Match($csv,'const CSV_HEADER: &str = "([^"]+)"').Groups[1].Value
Assert-Contract ($header -and $html.Contains('const header = "'+$header+'"')) 'CSV contract'
Assert-Contract ($html -match "connect-src 'none'" -and $html -notmatch 'localStorage|indexedDB|\.innerHTML|fetch\(|XMLHttpRequest|WebSocket|sendBeacon\(') 'local toolbox privacy'
Assert-Contract ($ci -notmatch 'contents: write|gh release|--clobber|upload-artifact' -and $ci.Contains('RIVER3_WINDOWS_QA_APPROVED_SHA')) 'no tag overwrite or automatic publishing'
$diagnostic=Get-ContentExact 'rust/crates/river3-desktop/src/health_window.rs'
$main=Get-ContentExact 'rust/crates/river3-desktop/src/main.rs'
$isolation=$worker.Substring($worker.IndexOf('pub(super) async fn inspect_status('))
$isolation=$isolation.Substring(0,$isolation.IndexOf('pub(super) async fn rpc('))
Assert-Contract ($main.Contains('return health_window::run(') -and $main.IndexOf('return health_window::run(') -lt $main.IndexOf('Desktop::new(')) 'health branch precedes full desktop'
Assert-Contract ($diagnostic -notmatch 'IpcClient::|Config::load|\.save\(|start_daemon\(|register_logon\(|\.rpc\(|\.subscribe\(') 'no side-effect desktop client in health view'
Assert-Contract ($isolation.Contains('IpcRequest::GetStatus') -and [regex]::Matches($isolation,'IpcRequest::').Count -eq 1) 'health IPC requests only GetStatus'
Assert-Contract ($isolation.Contains('ERROR_FILE_NOT_FOUND') -and $isolation.Contains('HealthError::{Missing, Unavailable}')) 'missing and unavailable are distinct'
Assert-Contract ($worker.Contains('loaded.config.safety.auto_shutdown != expected_armed') -and $main.Contains('fn can_start(') -and $ui.Contains('let can_start = app.can_start();')) 'saved source and policy reviewed before desktop launch'
Assert-Contract ($iss.Contains('Parameters: "--health --config ""{app}\config.toml"""') -and $iss.Contains('UsePreviousTasks=no')) 'read-only Start menu and opt-in choices'
Assert-Contract ($iss.Contains('SUPPORT.txt') -and $iss.Contains('PRIVACY.txt') -and $build.Contains('SUPPORT.txt') -and $build.Contains('PRIVACY.txt')) 'local help documents installed'
Assert-Contract ($build -notmatch 'soak_sampler|target\\release\\deps' -and $iss -notmatch 'soak_sampler|target\\release\\deps') 'no test harness or development sampler in payload'
$review=Get-ContentExact 'rust/packaging/commercial-review.json'
Assert-Contract ($review.Contains('freeAccessAndRedownload') -and $review.Contains('supportTerms') -and $review -notmatch 'receiptAndRedelivery|buyerTerms') 'free access and support evidence only'
$migrate=Get-ContentExact 'rust/crates/river3-cli/src/storage.rs'
$strict=Get-ContentExact 'rust/crates/river3-storage/src/sqlite.rs'
$vm=Get-ContentExact 'rust/packaging/test-installer-upgrade.ps1'
$smoke=Get-ContentExact 'rust/packaging/tests/desktop_dashboard.py'
$at=$migrate.IndexOf('let imported = import_history(&store, loaded, true)?')
Assert-Contract ($at -gt 0 -and $migrate.IndexOf('Config::save_atomic(') -gt $at -and $migrate.Contains('fs::read_to_string(path)? == original')) 'history completes before replacing the original configuration'
Assert-Contract ($strict.Contains('pub fn import_v2_csv_for_upgrade(') -and $migrate.Contains('store.import_v2_csv_for_upgrade(&csv)')) 'checked installer import'
Assert-Contract ($ci.Contains('setup_cli.py --binary') -and $ci.Contains('migrate_cli.py --binary') -and $ci.IndexOf('migrate_cli.py --binary') -lt $ci.IndexOf('test-installer-upgrade.ps1 -DisposableVm')) 'configuration regressions before approved VM upgrade'
Assert-Contract ($vm.Contains('cleanDir -VerifyPreserved') -and $vm.Contains('v2Dir -VerifyPreserved') -and $vm.Contains('User data changed during uninstall')) 'assert data retention after uninstall in disposable VM'
Assert-Contract ($main.Contains('root_hwnd: hwnd') -and $worker.Contains('crate::tray::wake_root(&self.ctx, self.root_hwnd)') -and $main.Contains('self.client.wake_after(delay)')) 'hidden parent handles pushes and silent expiry'
Assert-Contract ($smoke.Contains('panel-silent') -and $smoke.Contains('mini-silent') -and $smoke.Contains('tray_only_silent_expiry') -and -not $smoke.Contains('WM_PAINT')) 'no artificial repaint in surface regressions'
$beforeCopy=$iss.Substring($iss.IndexOf('function CheckUpgradeInputs'),$iss.IndexOf('function InitializeUninstall')-$iss.IndexOf('function CheckUpgradeInputs'))
Assert-Contract ($beforeCopy.Contains("ExtractTemporaryFile('{#CliExe}')") -and $beforeCopy.Contains('migrate --check-only') -and $beforeCopy -notmatch 'daemon (install|start|stop|uninstall)|--log-file') 'upgrade preflight uses bundled CLI in read-only mode'
Assert-Contract ($beforeCopy.Contains('CheckUpgradeInputs(WizardDirValue()') -and $beforeCopy.Contains("CheckUpgradeInputs(ExpandConstant('{app}')")) 'wizard preview and before-copy guard share one check'
Assert-Contract ($beforeCopy.Contains('MIGRATION PREFLIGHT FAILED [R3-I40]') -and $vm.Contains('-ExpectedExit 7') -and $vm.Contains('-ExpectedExit 40')) 'before and after copy failures have distinct exits'
Assert-Contract ($strict.Contains("trim_start_matches('\0')") -and $strict.Contains('canonical_v2') -and $strict.Contains('padded_timestamps')) 'narrow V2 padding recovery with counts'
Assert-Contract ($migrate.Contains('HistoryStore::open_in_memory()') -and $migrate.Contains('import_history(&scratch, &loaded, true)')) 'isolated checker shares strict importer'
Write-Output "TOTAL $count"
