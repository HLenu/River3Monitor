; 睿3 供电监控 · Inno Setup 安装脚本（中文界面 / 目录可选 / 快捷方式 / 卸载 / 可选开机自启）
; 用法：ISCC.exe build\installer.iss

#define AppName "睿3 供电监控"
#define AppVersion "2.2.0"
#define AppPublisher "River3 Monitor"
#define AppExe "River3Monitor.exe"
#define SourceDir "..\dist\River3Monitor"
#define HasChinese FileExists(AddBackslash(SourcePath) + "languages\ChineseSimplified.isl")

[Setup]
AppId={{8F3B1C2E-5A4D-4E77-9C3A-1E0F9A2B4C7D}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\River3Monitor
DefaultGroupName={#AppName}
DisableProgramGroupPage=no
AllowNoIcons=yes
OutputDir=..\dist
OutputBaseFilename=River3Monitor-{#AppVersion}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile=..\app\assets\app.ico
UninstallDisplayIcon={app}\{#AppExe}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DisableWelcomePage=no
ShowLanguageDialog=auto
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} 安装程序
VersionInfoProductName={#AppName}

[Languages]
#if FileExists(AddBackslash(SourcePath) + "languages\\ChineseSimplified.isl")
Name: "chinese"; MessagesFile: "languages\\ChineseSimplified.isl"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "autostart"; Description: "开机自动后台监控（登录后自动运行）"; GroupDescription: "附加任务："; Flags: checkedonce

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\打开数据目录"; Filename: "{app}"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Parameters: "--install-autostart"; Flags: runhidden; Tasks: autostart; StatusMsg: "正在设置开机自启…"
Filename: "{app}\{#AppExe}"; Description: "立即运行 {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#AppExe}"; Parameters: "--remove-autostart"; Flags: runhidden; RunOnceId: "RemoveAutostart"

[UninstallDelete]
; 只删除程序自身文件；config.toml / logs / state 保留（卸载不丢数据）
Type: files; Name: "{app}\*.pyc"

[Messages]

#if HasChinese
chinese.WelcomeLabel2=即将在本机安装 [name]。[name] 会把睿 3 作为台式机 UPS 监控起来：停电、低电量、恢复都会推送到你的手机。%n%n安装位置默认在用户目录下（无需管理员权限），也可以点「浏览」改成其它目录（例如 D:\River3Monitor）。
#endif
#if HasChinese
chinese.FinishedLabel=安装完成。[name] 已可以使用。
#endif
