; River3Monitor V3 (Rust Native) · Inno Setup 6 Installer Script
; Supports clean in-place overwrite upgrades over both V2 (2.x) and prior V3 installs
; while preserving config.toml (DPAPI secrets), logs/, and state/.
;
; Usage:
;   ISCC.exe rust\packaging\river3-v3.iss
;   ISCC.exe /DAppVersion=3.0.0 /DSourceDir=dist\River3Monitor-v3 /DOutputDir=dist rust\packaging\river3-v3.iss

#define AppName "睿3 供电监控"
#ifndef AppVersion
  #define AppVersion "3.0.1"
#endif
#define AppPublisher "River3 Monitor"
#define DesktopExe "river3-desktop.exe"
#define DaemonExe "river3d.exe"
#define CliExe "river3.exe"
#ifndef SourceDir
  #define SourceDir "..\..\dist\River3Monitor-v3"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#define ChineseIsl "languages\ChineseSimplified.isl"
#define HasChinese FileExists(AddBackslash(SourcePath) + ChineseIsl)
#define IconPath "app.ico"

[Setup]
; Same AppId as V2 installer so upgrading from V2 or any earlier V3 automatically
; detects the existing install directory and updates the same Windows Uninstall entry.
AppId={{8F3B1C2E-5A4D-4E77-9C3A-1E0F9A2B4C7D}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} V{#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL=https://github.com/HLenu/River3Monitor
AppSupportURL=https://github.com/HLenu/River3Monitor/issues
DefaultDirName={autopf}\River3Monitor
DefaultGroupName={#AppName}
UsePreviousAppDir=yes
UsePreviousGroup=yes
UsePreviousTasks=yes
DirExistsWarning=no
DisableProgramGroupPage=no
AllowNoIcons=yes
OutputDir={#OutputDir}
OutputBaseFilename=River3Monitor-{#AppVersion}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
#if FileExists(AddBackslash(SourcePath) + IconPath)
SetupIconFile={#IconPath}
UninstallDisplayIcon={app}\app.ico
#else
UninstallDisplayIcon={app}\{#DesktopExe}
#endif
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DisableWelcomePage=no
ShowLanguageDialog=auto
CloseApplications=force
RestartApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} V3 安装程序（支持覆盖安装）
VersionInfoProductName={#AppName}

[Languages]
#if HasChinese
Name: "chinese"; MessagesFile: "{#ChineseIsl}"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "autostart"; Description: "开机自动后台监控（注册 Windows 计划任务运行 river3d）"; GroupDescription: "附加任务："; Flags: checkedonce

[Registry]
; Native WinRT Windows Toast identity (eliminates Windows PowerShell notification badge)
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\睿3 供电监控"; ValueType: string; ValueName: "DisplayName"; ValueData: "睿3 供电监控"; Flags: uninsdeletekey

[Files]
Source: "{#SourceDir}\{#DaemonExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#DesktopExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#CliExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; DestName: "config.toml"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "{#SourceDir}\install-v3.ps1"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\soak_sampler.ps1"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\app.ico"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; IconFilename: "{app}\app.ico"
Name: "{group}\打开安装目录"; Filename: "{app}"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
; Optionally launch native Precision Instrument desktop GUI at wizard finish
Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; WorkingDir: "{app}"; Description: "立即打开 {#AppName} 桌面仪表盘"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonUninstall"
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon stop"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonStop"
Filename: "taskkill.exe"; Parameters: "/F /IM {#DesktopExe}"; Flags: runhidden waituntilterminated; RunOnceId: "River3DesktopKill"
Filename: "taskkill.exe"; Parameters: "/F /IM {#DaemonExe}"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonKill"

[Messages]
#if HasChinese
chinese.WelcomeLabel2=即将在本机安装 [name]（Rust 原生 V3）。[name] 会把睿 3 作为台式机 UPS 监控起来：停电、低电量、恢复都会实时推送通知并支持安全自动关机。%n%n支持直接覆盖安装（自动识别原有 V2/V3 安装目录，先停止旧进程再替换程序，完整保留 config.toml、DPAPI 密钥与历史记录并自动迁移至 SQLite）。
chinese.FinishedLabel=安装完成。[name] 后台守护进程已就绪。
#endif

[Code]
procedure ExecSilent(const FileName, Params: string);
var
  ResultCode: Integer;
begin
  Exec(FileName, Params, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  AppDir, CliPath, CfgPath: string;
begin
  Result := '';
  AppDir := ExpandConstant('{app}');
  CliPath := AddBackslash(AppDir) + '{#CliExe}';
  CfgPath := AddBackslash(AppDir) + 'config.toml';

  // 1. Gracefully stop running V3 daemon via Named Pipe IPC if present
  if FileExists(CliPath) then
  begin
    ExecSilent(CliPath, '--config "' + CfgPath + '" daemon stop');
  end;

  // 2. Stop running scheduled task so Task Scheduler does not immediately respawn V2/V3
  ExecSilent('schtasks.exe', '/End /TN "EcoFlow-River3-Monitor"');

  // 3. Ensure all V3 and legacy V2 executables release file locks & BLE handles before overwrite
  ExecSilent('taskkill.exe', '/F /IM {#DesktopExe}');
  ExecSilent('taskkill.exe', '/F /IM {#DaemonExe}');
  ExecSilent('taskkill.exe', '/F /IM River3Monitor.exe');

  Sleep(800);
end;

function ReadUtf8LogSnippet(const FileName: string): string;
var
  Lines: TArrayOfString;
  I, MaxLines: Integer;
begin
  Result := '';
  if not LoadStringsFromFile(FileName, Lines) then
    Exit;
  MaxLines := GetArrayLength(Lines);
  if MaxLines > 12 then
    MaxLines := 12;
  for I := 0 to MaxLines - 1 do
  begin
    if I > 0 then
      Result := Result + #13#10;
    Result := Result + Lines[I];
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  AppDir, CliPath, CfgPath, MigrateLog, Params, ReasonText: string;
  ResultCode: Integer;
begin
  if CurStep <> ssPostInstall then
    Exit;

  AppDir := ExpandConstant('{app}');
  CliPath := AddBackslash(AppDir) + '{#CliExe}';
  CfgPath := AddBackslash(AppDir) + 'config.toml';
  MigrateLog := AddBackslash(AppDir) + 'logs\migrate.log';
  Params := '--config "' + CfgPath + '" migrate --log-file "' + MigrateLog + '"';

  Log('Running V2/V3 migration: ' + CliPath + ' ' + Params);
  if not Exec(CliPath, Params, AppDir, SW_HIDE, ewWaitUntilTerminated, ResultCode) then
  begin
    ReasonText := '无法启动迁移程序 ' + CliPath + '（系统错误码 ' + IntToStr(ResultCode) + '）。';
    Log('MIGRATION FAILED: ' + ReasonText);
    SuppressibleMsgBox(
      '配置或历史数据迁移失败：' + #13#10 + ReasonText + #13#10 + #13#10 +
      '请安装完成后检查配置并手动运行 river3 migrate。',
      mbError, MB_OK, IDOK
    );
  end
  else if ResultCode <> 0 then
  begin
    ReasonText := ReadUtf8LogSnippet(MigrateLog);
    if Trim(ReasonText) = '' then
      ReasonText := 'river3 migrate 退出码 ' + IntToStr(ResultCode) + '（未生成诊断日志）。';
    Log('MIGRATION FAILED (exit ' + IntToStr(ResultCode) + '): ' + ReasonText);
    SuppressibleMsgBox(
      '配置或历史数据迁移失败，原因如下：' + #13#10 + #13#10 +
      ReasonText + #13#10 + #13#10 +
      '完整诊断日志：' + MigrateLog,
      mbError, MB_OK, IDOK
    );
  end
  else
  begin
    Log('V2/V3 migration succeeded: ' + MigrateLog);
  end;

  // Run autostart registration and daemon start strictly AFTER migration completes
  // so river3d always reads the migrated config.toml and never races with CSV import.
  if WizardIsTaskSelected('autostart') then
  begin
    Params := '--config "' + CfgPath + '" daemon install';
    Log('Registering autostart task: ' + CliPath + ' ' + Params);
    if not Exec(CliPath, Params, AppDir, SW_HIDE, ewWaitUntilTerminated, ResultCode) then
      Log('daemon install spawn failed with code ' + IntToStr(ResultCode))
    else
      Log('daemon install exited with code ' + IntToStr(ResultCode));
  end;

  Params := '--config "' + CfgPath + '" daemon start';
  Log('Starting background daemon: ' + CliPath + ' ' + Params);
  if not Exec(CliPath, Params, AppDir, SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Log('daemon start spawn failed with code ' + IntToStr(ResultCode))
  else
    Log('daemon start exited with code ' + IntToStr(ResultCode));
end;
