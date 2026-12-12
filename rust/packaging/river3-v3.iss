; River3Monitor V3 (Rust Native) · Inno Setup 6 Installer Script
; Supports clean in-place overwrite upgrades over both V2 (2.x) and prior V3 installs
; while preserving config.toml (DPAPI secrets), logs/, and state/.
;
; Usage:
;   ISCC.exe rust\packaging\river3-v3.iss
;   ISCC.exe /DAppVersion=3.0.0 /DSourceDir=dist\River3Monitor-v3 /DOutputDir=dist rust\packaging\river3-v3.iss

#define AppName "睿3 供电监控"
#ifndef AppVersion
  #define AppVersion "3.1.0-rc.5"
#endif
#ifndef FileVersion
  #define FileVersion "3.1.0.5"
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
#if Pos("-rc.", AppVersion) > 0
AppVerName={#AppName} V{#AppVersion}（预发布版）
#else
AppVerName={#AppName} V{#AppVersion}
#endif
AppPublisher={#AppPublisher}
AppPublisherURL=https://github.com/HLenu/River3Monitor
AppSupportURL=https://github.com/HLenu/River3Monitor/issues
DefaultDirName={autopf}\River3Monitor
DefaultGroupName={#AppName}
UsePreviousAppDir=yes
UsePreviousGroup=yes
UsePreviousTasks=no
DirExistsWarning=no
DisableDirPage=no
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
PrivilegesRequiredOverridesAllowed=commandline
DisableWelcomePage=no
ShowLanguageDialog=auto
CloseApplications=no
RestartApplications=no
VersionInfoVersion={#FileVersion}
VersionInfoDescription={#AppName} V3 安装程序（支持覆盖安装）
VersionInfoProductName={#AppName}

[Languages]
#if HasChinese
Name: "chinese"; MessagesFile: "{#ChineseIsl}"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "autostart"; Description: "已有监控配置时注册登录自启并启动后台（首次设置后可在系统诊断中启用）"; GroupDescription: "附加任务："; Flags: unchecked

[Registry]
; Native WinRT Windows Toast identity (eliminates Windows PowerShell notification badge)
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\睿3 供电监控"; ValueType: string; ValueName: "DisplayName"; ValueData: "睿3 供电监控"; Flags: uninsdeletekey

[Files]
; The same CLI is used by the read-only preflight and the final installation.
Source: "{#SourceDir}\{#CliExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#DaemonExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#DesktopExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; DestName: "config.toml"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "{#SourceDir}\install-v3.ps1"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\app.ico"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

Source: "{#SourceDir}\River3-Toolkit.html"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Get-River3Support.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\START-HERE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\MiSans-License.pdf"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\SUPPORT.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\PRIVACY.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\免费工具箱 · 自助排查与供电报告"; Filename: "{app}\River3-Toolkit.html"
Name: "{group}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; IconFilename: "{app}\app.ico"
Name: "{group}\只读检查监控"; Filename: "{app}\{#DesktopExe}"; Parameters: "--health --config ""{app}\config.toml"""; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Comment: "查看登录自启与实时采样，不启动后台"
Name: "{group}\帮助与反馈"; Filename: "{app}\SUPPORT.txt"
Name: "{group}\打开安装目录"; Filename: "{app}"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; WorkingDir: "{app}"; Description: "打开桌面端，配置设备并核对新采样"; Flags: nowait postinstall skipifsilent; Check: CanOpenDesktop
Filename: "{app}\River3-Toolkit.html"; Description: "打开免费工具箱（离线指南与自助排查）"; Flags: shellexec nowait postinstall skipifsilent unchecked

[UninstallRun]
; Keep legacy RunOnceIds so a previous installation's appended force-kill
; entries cannot take effect. The last entry for each ID wins in Inno Setup.
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon uninstall --if-owned"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonUninstall"
Filename: "{app}\{#CliExe}"; Parameters: "--version"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonStop"
Filename: "{app}\{#CliExe}"; Parameters: "--version"; Flags: runhidden waituntilterminated; RunOnceId: "River3DesktopKill"
Filename: "{app}\{#CliExe}"; Parameters: "--version"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonKill"

[Messages]
#if HasChinese
chinese.WelcomeLabel2=即将安装 [name]。首次安装后请连接设备并核对实时数据。新安装默认关闭自动关机，通知与登录自启可按需配置。%n%n升级可先在下一页选择原目录，点击「只读检查升级兼容性」，检查时无需退出监控。%n%n正式安装前请先备份，确认供电稳定且没有关机倒计时，再退出原程序和后台。
chinese.FinishedLabel=程序文件已安装。请查看下一步提示，并在桌面端核对监控状态。
#endif
english.FinishedLabel=The application files were installed. Verify your setup and fresh readings in the desktop app.

[Code]
var
  OpenDesktop: Boolean;
  Outcome: Integer;
  NextStep: string;

function AvailableForUpdate(const Path: string): Boolean;
var
  Stream: TFileStream;
begin
  Result := True;
  if not FileExists(Path) then Exit;
  try
    Stream := TFileStream.Create(Path, fmOpenReadWrite or fmShareExclusive);
    Stream.Free;
  except
    Result := False;
  end;
end;

function InstallFilesAvailable(): Boolean;
var
  Root: string;
begin
  Root := AddBackslash(ExpandConstant('{app}'));
  Result := AvailableForUpdate(Root + '{#DaemonExe}') and
            AvailableForUpdate(Root + '{#DesktopExe}') and
            AvailableForUpdate(Root + '{#CliExe}') and
            AvailableForUpdate(Root + 'River3Monitor.exe');
end;

function BusyMessage(): string;
begin
  Result := '当前安装目录中的程序仍在使用或无法访问。为避免中断保护，请先确认供电稳定且没有关机倒计时，再从原程序退出桌面端与后台，然后重试。';
end;

function CheckUpgradeInputs(const Dir: string; var HasConfig: Boolean): string;
var
  Root, ConfigFile, Tool, Detail: string;
  Status: Integer;
begin
  Root := AddBackslash(Dir);
  ConfigFile := Root + 'config.toml';
  HasConfig := FileExists(ConfigFile);
  Result := '';
  Detail := '';
  if not HasConfig then
  begin
    if not (DirExists(ConfigFile) or FileExists(Root + 'logs\history.csv') or
            FileExists(Root + 'state\river3.db')) then Exit;
    Detail := '发现历史数据或配置目录，但未找到可读的 config.toml。请核对原安装目录并保留备份。';
  end else begin
    Tool := ExpandConstant('{tmp}\{#CliExe}');
    Status := -1;
    try
      if not FileExists(Tool) then ExtractTemporaryFile('{#CliExe}');
      if not Exec(Tool, '--config "' + ConfigFile + '" migrate --check-only',
                  ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Status) then
        Status := -1;
    except
      Status := -1;
    end;
    case Status of
      0: begin
        Log('MIGRATION PREFLIGHT OK');
        Exit;
      end;
      30: Detail := '无法读取或解析原配置。请核对原目录、config.toml 和读取权限。';
      31: Detail := '原配置中的受保护信息无法读取。请使用原 Windows 账户并保留原配置。';
      32: Detail := '旧历史 CSV 无法完整读取。请保留原文件和数据库，核对历史文件是否可读、有无缺列或截断。不要手动清库。';
      33: Detail := '暂时无法在内存中检查历史。请检查可用内存并保留原目录。';
    else
      Detail := '无法运行升级检查。请查看本机安全软件记录。如有拦截，保留隔离并停止重试。';
    end;
  end;
  Log('MIGRATION PREFLIGHT FAILED [R3-I40]');
  Result := '升级检查未通过，尚未替换程序文件。' + #13#10 + Detail + #13#10 +
            '诊断编号 R3-I40。无需发送配置、历史或日志。';
end;

procedure CheckUpgradeClick(Sender: TObject);
var
  MessageText: string;
  HasConfig: Boolean;
begin
  if Trim(WizardDirValue()) = '' then
  begin
    MsgBox('请先选择原安装目录。', mbInformation, MB_OK);
    Exit;
  end;
  MessageText := CheckUpgradeInputs(WizardDirValue(), HasConfig);
  if MessageText <> '' then
    MsgBox(MessageText, mbError, MB_OK)
  else if not HasConfig then
    MsgBox('此目录未发现旧配置。首次安装请继续。升级用户请先选择原安装目录。', mbInformation, MB_OK)
  else
    MsgBox('配置和历史输入检查通过。未更改原文件或监控。' + #13#10 +
           '安装时还需检查数据库和写入权限。请先备份，确认供电稳定且无关机倒计时，再退出原程序和后台。', mbInformation, MB_OK);
end;

procedure InitializeWizard();
var
  CheckButton: TNewButton;
begin
  CheckButton := TNewButton.Create(WizardForm);
  CheckButton.Parent := WizardForm.SelectDirPage;
  CheckButton.Left := WizardForm.DirEdit.Left;
  CheckButton.Top := WizardForm.DirEdit.Top + WizardForm.DirEdit.Height + ScaleY(16);
  CheckButton.Width := ScaleX(175);
  CheckButton.Height := WizardForm.NextButton.Height;
  CheckButton.Caption := '只读检查升级兼容性';
  CheckButton.OnClick := @CheckUpgradeClick;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  HasConfig: Boolean;
begin
  if not InstallFilesAvailable() then
    Result := BusyMessage()
  else
    Result := CheckUpgradeInputs(ExpandConstant('{app}'), HasConfig);
end;

function InitializeUninstall(): Boolean;
begin
  Result := InstallFilesAvailable();
  if not Result then SuppressibleMsgBox(BusyMessage(), mbError, MB_OK, IDOK);
end;

function CanOpenDesktop(): Boolean;
begin
  Result := OpenDesktop;
end;

procedure MarkFailure(const Code: Integer; const LabelText, Advice: string);
begin
  Outcome := Code;
  OpenDesktop := False;
  NextStep := Advice;
  Log(LabelText + ' [R3-I' + IntToStr(Code) + ']');
  SuppressibleMsgBox(Advice + #13#10 + '诊断编号 R3-I' + IntToStr(Code), mbError, MB_OK, IDOK);
end;

function RunCli(const Arguments: string): Integer;
var
  ExitStatus: Integer;
  Dir: string;
begin
  Dir := ExpandConstant('{app}');
  Result := -1;
  if Exec(AddBackslash(Dir) + '{#CliExe}', '--config "' + AddBackslash(Dir) + 'config.toml" ' + Arguments,
          Dir, SW_HIDE, ewWaitUntilTerminated, ExitStatus) then
    Result := ExitStatus;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Status: Integer;
begin
  if CurStep <> ssPostInstall then Exit;
  OpenDesktop := False;
  if RunCli('migrate --log-file "' + ExpandConstant('{app}\logs\migrate.log') + '"') <> 0 then
  begin
    MarkFailure(40, 'MIGRATION FAILED', '程序文件已复制，迁移未完成。安装器未启动监控。请保留配置、数据库和历史，核对写入权限及本机 logs\migrate.log。请勿清库或发送原始日志。');
    Exit;
  end;
  Status := RunCli('setup-check');
  if Status = 20 then
  begin
    Log('SETUP REQUIRED: incomplete source; no task, no start');
    OpenDesktop := True;
    NextStep := '请打开桌面端，连接设备。收到 3 次新采样后，可在「系统诊断」中选择启用登录自启。';
    Exit;
  end;
  if Status = 22 then
  begin
    Log('OWNER REVIEW: shutdown policy retained; no start');
    NextStep := '原配置启用了自动关机，安装器未启动监控。请先在桌面端核对原电源策略。现有登录任务仍可能在下次登录时运行。';
    Exit;
  end;
  if Status <> 0 then
  begin
    MarkFailure(41, 'SETUP CHECK FAILED', '无法核对原配置。后台未启动，请使用原 Windows 账户检查配置和文件权限。');
    Exit;
  end;
  if WizardIsTaskSelected('autostart') then
  begin
    if RunCli('daemon install --register-only') <> 0 then
    begin
      MarkFailure(42, 'REGISTRATION NOT VERIFIED', '未能确认登录自启。安装器未启动监控。请核对同名任务、程序目录及权限，勿直接删除任务。');
      Exit;
    end;
    if RunCli('daemon start') <> 0 then
    begin
      MarkFailure(43, 'DAEMON START FAILED', '后台启动失败。请先检查安全软件和系统诊断。若有拦截，保留隔离并停止尝试。');
      Exit;
    end;
    NextStep := '后台已响应。请在「系统诊断」中核对设备、市电状态及 3 次连续新采样。';
  end else begin
    NextStep := '安装器未更改登录任务，也未启动后台。打开桌面端后请在「系统诊断」核对监控状态。';
  end;
  OpenDesktop := True;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (NextStep <> '') then
    WizardForm.FinishedLabel.Caption := NextStep;
end;

function GetCustomSetupExitCode(): Integer;
begin
  Result := Outcome;
end;
