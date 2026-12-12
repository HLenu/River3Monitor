# 个人免费版的发行核对

目标是让 Windows 个人用户能自行安装、核实监控、排障和卸载。软件无需购买、登录项目账号或激活。厂商云服务和第三方通知服务各有独立要求。3.1.0-rc.5 是公开预发布版，正式版验收保持独立。

## 准备 Windows 预发布包

从仓库根目录运行。使用现有的 Windows 依赖清单，将其路径赋给 `$Inventory`。从 [小米字体协议](https://hyperos.mi.com/font-download/MiSans%E5%AD%97%E4%BD%93%E7%9F%A5%E8%AF%86%E4%BA%A7%E6%9D%83%E8%AE%B8%E5%8F%AF%E5%8D%8F%E8%AE%AE.pdf) 下载原件，将完整路径赋给 `$FontAgreement`。生成器会校验哈希。指定新的空目录 `$Notices` 和 `$OutDir`。

```powershell
python -X utf8 -B rust/tools/prepare_review_notices.py --inventory $Inventory --home $env:CARGO_HOME --out $Notices --preview-agreement $FontAgreement
./rust/packaging/build-release.ps1 -Version 3.1.0-rc.5 -NoticeDirectory $Notices -OutDir $OutDir
```

预发布包使用原生程序、MiSans 协议和第三方声明。预发布文档不能通过正式版验收。GitHub 必须标为 Pre-release，保留当前稳定版。开发测试文件的 360 复核仍在等待中。

## 包内与包外

- 安装器和便携包只放三份正式应用、示例配置、图标、用户说明与维护文件。勿收入 Cargo 测试程序、真实配置、数据库、个人识别信息、日志、测试截图或故障样本。
- 安装前使用默认示例验证初次启动。带有自动关机策略的已有配置须交由原用户核对。升级安装前确认供电稳定，保存备份。安装器不会主动停止其他进程。
- 旧版弹出“是否启动”和自动迁移的文案不可用于当前候选。以本次的脚本和实际界面为准。
- 主窗口和只读检查使用同一个 river3-desktop.exe。只读入口在创建主客户端前分流。使用配置路径查找管道，避免启动后台后再报告先前状态。
- 不在主要工作电脑运行覆盖安装、卸载和任务写入回归。只在可丢弃且没有真实设备的干净 Windows 环境执行这类验收。

## 构建可追溯的候选

1. 以完整源版本、锁文件及干净工作目录为基准，核对依赖来源。在 rust 目录运行 `cargo build --workspace --release --locked`。应用构建与测试目标分开。被安全软件拦截的文件保留隔离，复核前不要运行该文件。
2. 生成许可清单，逐项审阅第三方文本、字体、图标、设备协议材料、安装器及项目本身的授权。候选清单中带有 DRAFT 的内容只供内部检查，不能当作完整许可。保留所用版本对应的来源。
3. 在 Windows 上进行真实入口验收。只读状态用受控测试管道和真实已连接设备各测一次。核对后台停止、设备离线、自启丢失、任务异常、权限拒绝、重复样本、设备切换和时钟异常。不要用真实拔电或关机作为步骤。
4. 正式发布前，准备审过的 LICENSE.txt、THIRD-PARTY-NOTICES.txt、PRIVACY.txt、SUPPORT.txt。用已授权的发布者身份签署正式应用和维护脚本。使用空输出目录，打包时核对 docs/personal 下用户说明和授权文本。安装器签名后重新计算最终校验清单，切勿使用签名前的摘要。
5. 对最终字节独立运行 Test-PersonalRelease.ps1，提供源提交与已核验的签名证书 SHA-256。核对检查结果与 Windows 实证。正式版要求全部检查通过。未完成的预发布版应保留试用范围、签名与安全复核状态说明。此脚本不会对外上传、签名或发布文件。

## 从最终交付包复测

把便携包解压到含中文和空格的空目录。用 PowerShell 将 `$App` 设为解压目录，`$Proof` 设为新的验收目录，`$DesktopHash` 和 `$CliHash` 设为本次构建记录给出的 SHA-256。下面命令在仓库根目录执行，桌面验收需 Python 3.11 以上、Pillow、pywin32 和可交互的 Windows 会话。请先保存工作。测试只关闭本次启动的窗口。

```powershell
$Desktop = Join-Path $App 'river3-desktop.exe'
$Cli = Join-Path $App 'river3.exe'
$Tests = 'rust/packaging/tests'
python -B -X utf8 "$Tests/desktop_power.py" --binary $Desktop --sha256 $DesktopHash --example (Join-Path $App 'config.example.toml') --output (Join-Path $Proof 'power')
python -B -X utf8 "$Tests/setup_cli.py" --binary $Cli --sha256 $CliHash
python -B -X utf8 "$Tests/migrate_cli.py" --binary $Cli --sha256 $CliHash
python -B -X utf8 "$Tests/desktop_dashboard.py" --binary $Desktop --sha256 $DesktopHash --output (Join-Path $Proof 'panel')
python -B -X utf8 "$Tests/desktop_dashboard.py" --binary $Desktop --sha256 $DesktopHash --output (Join-Path $Proof 'mini') --minibar
$cases = @('missing','denied','wrong','clock','frozen','waiting','offline','mains','outage','replay','reconnect')
foreach ($item in $cases) {
    $seconds = if ($item -in @('replay','reconnect')) { 19 } else { 7 }
    python -B -X utf8 "$Tests/desktop_health.py" --binary $Desktop --sha256 $DesktopHash --output (Join-Path $Proof 'fixture') --fixture $item --duration $seconds
    if ($LASTEXITCODE -ne 0) { throw $item }
}
```

- 目录页「只读检查升级兼容性」和正式复制前共用预检。可用 `river3.exe --config "目录\config.toml" migrate --check-only` 复测。0 仅表示配置和历史输入通过，30 为配置读取失败，31 为受保护字段不可读，32 为历史输入失败，33 为内存检查不可用。预检不检查正式库可写性，不设置登录任务。安装向导在复制前阻止升级时返回 7，复制后的迁移失败仍为 40。两处都显示 R3-I40。
- 对标准 V2 CSV 字段顺序、完整行、十位 Unix 秒前缀空字节做正向测试。列数不全、字段内部损坏、非标准表头或不完整时间戳应拒绝。重复升级时核对新增行数和原 CSV 字节。迁移日志中的 Padded V2 timestamps 包含重复行。
- 核对迁移失败前后原配置字节相同，坏行之前的读数没有部分提交。配置只读导致最终保存失败时，已提交的历史保留。重试后按设备和时间去重。不要将此项记作整个安装程序的文件回滚。
- 核对浮窗和悬浮条在主界面隐藏后的旧读数、断流、重复时间戳、新读数及静默过期。截图中失效时不可继续显示电量和输出功率。只剩托盘时还应检查隐藏窗口的标题。不要主动触发重绘来让测试通过。
- 使用真实监控时，`desktop_health.py` 另有 `--fixture current` 与 `--fixture missing-task`。必须明确传入原安装的 `--installed-config`，保留原有任务，观察时长至少覆盖三次设备上报。只读入口不会启动后台。快捷方式可用 `shortcut_health.py` 核对，传入 --shortcut、--binary、--sha256、--installed-config 和 --output。仅用于确认健康分支。
- 首次设置使用 `desktop_onboarding.py`。先用 `--action observe` 抓取本机布局，再按实际按钮位置测各入口。用 Windows 本机 `read-screen.ps1` 或人工核对目标页文字。进入扫描页面不能算完成蓝牙配对。
- 只有在可丢弃的干净系统中才能执行真实的 `test-installer-upgrade.ps1 -DisposableVm`。验收包含初次配置、旧数据迁移、重复安装不重复导入、损坏配置终止、登录任务归属和卸载后的数据保留。还要另测实际首次登录、文件占用与版本回退，不能把脚本检查算成实装。

## 审查记录

commercial-review.json 使用版本、源码提交、便携包与安装器的最终摘要关联同一批工件。每项记录均须有独立可查的依据，禁止以示例标识符代填。

| 字段 | 复核内容 |
| --- | --- |
| alert360 | 开发测试文件的安全告警有独立结论，最终包经过复检，无放行例外 |
| cleanInstall | 标准个人账户首次安装、打开主窗口、启动菜单只读入口、初次设置 |
| upgradeAndRollback | 历史迁移、损坏配置拦截、占用文件保护、可恢复备份、安装失败还原 |
| uninstall | 正常退出后卸载，保留原数据，不误删其他路径或用户的任务 |
| bleWindows | 厂商设备实测，验证三次新样本、断流提示和重新连接 |
| supportPrivacy | 短码、用户反馈指引、日志与目录审查，确认没有意外上传或复制个人信息 |
| freeAccessAndRedownload | 用户能免费获取同版标准安装器及校验清单，可重新下载，无支付、强制注册或激活步骤 |
| rightsAndNotices | 项目与各类依赖、资产有可核验的来源和分发依据，必要文本和来源已提供 |
| artifactInspection | 逐项对照便携包与安装后的文件、签名、版本、散列和样本识别记录 |
| supportTerms | 用户能查到支持入口、软件局限、数据说明和升级卸载流程，支持承诺已经负责人确认 |

## 安全告警

本轮报告针对开发环境下生成的桌面单元测试程序。当前无法据此认定误报，也无法推断正式应用的检测结果。如需厂商复核，请由有权限的项目负责人通过 [360 软件反馈](https://open.soft.360.cn/report.php) 处理。不得公开上传个人资料、真实配置、未审查样本或隔离区内容。

## 第三方来源

- [Mozilla 的 MPL 2.0 问答](https://www.mozilla.org/en-US/MPL/2.0/FAQ/) 用于复核 resvg、usvg 等组件对应的源码提供方式。
- [Inno Setup 的商业许可说明](https://jrsoftware.org/inno-setup/purchase) 与本机编译器随附 license.txt 一起复核。记录编译器的授权状态、使用范围和保留的版权声明。
- [MiSans 项目页](https://hyperos.mi.com/font/zh/)、[Geist Mono 1.7.0](https://github.com/vercel/geist-font/blob/1.7.0/OFL.txt) 和 [Lucide 许可](https://github.com/lucide-icons/lucide/blob/main/LICENSE) 用于核对素材来源。说明页与实际打包文件的匹配仍需确认。
