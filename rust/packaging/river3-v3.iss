; River3Monitor V3 (Rust Native) · Inno Setup 6 Installer Script
; Usage:
;   ISCC.exe rust\packaging\river3-v3.iss
;   ISCC.exe /DAppVersion=3.0.0 /DSourceDir=dist\River3Monitor-v3 /DOutputDir=dist rust\packaging\river3-v3.iss

#define AppName "睿3 供电监控 V3"
#ifndef AppVersion
  #define AppVersion "3.0.0"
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
#define ChineseIsl "..\..\build\languages\ChineseSimplified.isl"
#define HasChinese FileExists(AddBackslash(SourcePath) + ChineseIsl)
#define IconPath "..\crates\river3-desktop\assets\app.ico"

[Setup]
AppId={{A3C9E2B4-7D1F-4B8A-9E2C-5F1A8D3E6B90}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\River3Monitor
DefaultGroupName={#AppName}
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
#endif
UninstallDisplayIcon={app}\{#DesktopExe}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DisableWelcomePage=no
ShowLanguageDialog=auto
CloseApplications=yes
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} 安装程序
VersionInfoProductName={#AppName}

[Languages]
#if HasChinese
Name: "chinese"; MessagesFile: "{#ChineseIsl}"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "autostart"; Description: "开机自动后台监控（注册 Windows 计划任务运行 river3d）"; GroupDescription: "附加任务："; Flags: checkedonce

[Files]
Source: "{#SourceDir}\{#DaemonExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#DesktopExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#CliExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; DestName: "config.toml"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "{#SourceDir}\install-v3.ps1"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""
Name: "{group}\打开安装目录"; Filename: "{app}"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; Tasks: desktopicon

[Run]
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon install"; Flags: runhidden waituntilterminated; Tasks: autostart; StatusMsg: "正在注册后台监控计划任务…"
Filename: "{app}\{#DesktopExe}"; Parameters: "--config ""{app}\config.toml"""; Description: "立即启动 {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonUninstall"
Filename: "{app}\{#CliExe}"; Parameters: "--config ""{app}\config.toml"" daemon stop"; Flags: runhidden waituntilterminated; RunOnceId: "River3DaemonStop"

[Messages]
#if HasChinese
chinese.WelcomeLabel2=即将在本机安装 [name]（Rust 原生 V3）。[name] 会把睿 3 作为台式机 UPS 监控起来：停电、低电量、恢复都会推送到你的手机。%n%n安装位置默认在用户目录下（无需管理员权限），也可以点「浏览」改成其它目录。卸载时会自动注销后台任务并保留 config.toml 与历史记录。
chinese.FinishedLabel=安装完成。[name] 已可以使用。
#endif
