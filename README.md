<div align="center">

# River3Monitor

**面向 EcoFlow RIVER 3 的 Windows 桌面供电监控工具 · Rust 原生应用**

[![Rust](https://img.shields.io/badge/Rust-1.89%2B-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x86__64-0078D6?logo=windows&logoColor=white)](https://github.com/HLenu/River3Monitor/releases)
[![CI](https://github.com/HLenu/River3Monitor/actions/workflows/v3-rust.yml/badge.svg?branch=main)](https://github.com/HLenu/River3Monitor/actions/workflows/v3-rust.yml)
[![Release](https://img.shields.io/github/v/release/HLenu/River3Monitor?include_prereleases&color=10B981)](https://github.com/HLenu/River3Monitor/releases)
[![License](https://img.shields.io/badge/License-MIT-0284C7)](rust/Cargo.toml)

</div>

---

## 个人免费版 · Windows 桌面预发布版 3.1.0-rc.5

[下载 Windows x64 预发布版](https://github.com/HLenu/River3Monitor/releases/tag/v3.1.0-rc.5)。本版未签名，适合希望提前试用新版界面的个人用户。[最新正式版](https://github.com/HLenu/River3Monitor/releases/latest) 仍然单独提供。

电源保护页现在按两列排齐卡片，电量百分比与删除按钮一起换行。程序和安装器均使用 RC5 版本号。

应用本身无需付费、注册或激活。使用 EcoFlow 账号、云服务或通知渠道时，以相应服务的要求为准。项目由独立开发者维护。下文旧版体积、成绩和截图仅供参考，不能作为当前候选的验收记录。

先打开开始菜单中的 **只读检查监控**，无需先启动主窗口。通过当前安装目录的本机状态接口查看后台、连续样本和 Windows 登录自启。窗口只在打开时检查，不读取账号配置、不启动后台、不接管关机。主窗口可按配置启动监控，会改变你看到的初始状态。

| 看到的提示 | 接下来怎么做 |
| --- | --- |
| 监控运行正常 | 已收到同一数据流的 3 个新样本。分开核对市电和自动关机策略 |
| 采样正常，自启缺失 | 当前会话有数据。需要自启时，在主窗口的设置与工具 → 系统诊断中查看 |
| 采样正常，自启失效 | 核对任务是否启用、登录触发器、当前用户、程序与配置路径 |
| 后台未运行 | 先确认安装目录和电源策略，再决定是否从主程序启动 |
| 后台状态无法核实或自启未知 | 核对运行账户和权限，勿删除任务或连续启动后台 |
| 设备离线、无新样本或市电状态待确认 | 当前读数不足以验收。检查蓝牙、网络、设备及电脑时钟，等待新样本 |

首次打开主程序时按提示连接自己的设备。新配置默认关闭自动关机，通知仅在本地输出。蓝牙首次取得用户 ID 可能需要登录 EcoFlow 账号联网。旧配置会保留自己的策略。请勿通过拔电或真实关机验证。分步说明见 [首次设置](rust/packaging/START-HERE.txt)。

升级前请在安装向导的目录页选择原安装目录，点击 **只读检查升级兼容性**。这一步无需退出监控。它在内存中检查旧配置和 CSV，不验证数据库的写入权限。安装时还会复查一次。出现 R3-I40 时请区分「尚未替换程序文件」和「程序文件已复制」，保留备份，暂缓重装。

遇到问题可以复制窗口中的售后码。短码只概括数据源类型、采样状态、自启、样本计数和自动关机模式。不要发送原始配置、设备编号、账号、日志或包含这些内容的截屏。具体说明见 [支持说明](docs/personal/SUPPORT.txt) 和 [数据说明](docs/personal/PRIVACY.txt)。

> 若安全软件提示拦截，请保留隔离和告警记录，停止尝试该文件，核对来源和发布状态。此前开发环境的一份桌面单元测试文件曾被 360 拦截，尚无独立复核结论。

## 旧版实机界面预览

| 深色模式（Dark Theme） | 浅色模式（Light Theme） |
| :---: | :---: |
| ![River3Monitor 深色 Bento 仪表盘](docs/assets/dashboard-dark.png) | ![River3Monitor 浅色 Bento 仪表盘](docs/assets/dashboard-light.png) |

---

## 核心特性与设计亮点

- **多源采集与热重载回切**
  - **WinRT BLE 离线直连（主源）**：纯 Rust 零 `unsafe` 实现 SECP160r1 ECDH、内嵌 65,280 B 会话密钥派生表、AES-128-CBC、MD5 认证对时与 River 3 Protobuf 静态解码；定向 MAC 早停扫描，无外网环境下（实测 `outbound_tcp=0`）4 秒内输出实时遥测。
  - **App TLS 1.3 MQTT（云端备源）**：自动复用 V2 账号与 DPAPI 加密密码登录 EcoFlow 云端，支持 64 帧实时中间帧缓冲、60 秒节流自动续期与连接代次隔离。
  - **智能主备与多种连接方式**：`source = "auto"` 在 BLE 不可达 60 秒后自动降级至 App MQTT，BLE 恢复或 `river3 daemon reload` 后在同一守护进程 PID 下热回切；同时支持 EcoFlow OpenAPI（HMAC-SHA256 + `429 Retry-After`）、Windows 本地 USB UPS（`GetSystemPowerStatus`）、局域网 UDP 供电心跳（配套 [esp8266_heartbeat.ino](esp8266_heartbeat.ino) / [hb_sender.ps1](hb_sender.ps1)）与 `[[device]]` 多设备独立状态机。
- **电源保护策略与倒计时恢复**
  - **独立新鲜度证据**：逐字段单调时间戳隔离 `max_age_ms` 与关机专用 `shutdown_max_age_ms = 30s`；高电量离线中间帧仅重置低电量计数，绝不打断停电防抖确认。
  - **多重防误触**：同时校验新鲜停电证据与连续低电量达标样本；`Public` OpenAPI 仅监控不触发关机；UDP 心跳在线可否决关机；提供 `only_on_outage`、`dry_run` 演练模式与自定义命令日志脱敏。
  - **两阶段崩溃可恢复关机租约**：调用 `shutdown /s /t` 前先原子预写 `pending` 租约（兼容 V2 `.shutdown.lease.json`），命令接受后再升级为 `active`；守护进程在调用窗口崩掉或二次写盘失败后重启仍可识别并接管倒计时，市电确认恢复后自动 `shutdown /a` 撤防，不完整或损坏记录则直接清理而不误撤系统其他关机任务，并支持手动撤销抑制防复发。
- **13 种原生通知渠道与 SQLite WAL 持久化**
  - **独立 AUMID 原生通知**：纯 WinRT Windows Toast（注册独立身份 `睿3 供电监控`，无 PowerShell 子进程与标头），并内置 `console`、企业微信、钉钉、飞书、Server酱、PushPlus、Bark、ntfy、Telegram、Webhook、`lettre`（rustls）SMTP 与 Apprise URL 桥接；异步优先级调度队列支持紧急通道预留、去重、冷却、状态翻转取消过期重试与指数退避。
  - **无缝 V2 数据兼容与非阻塞留存清理**：`toml_edit` 保留注释原子写盘与 3 份备份轮转、P2-11 旧键自动迁移、Windows DPAPI 双向加解密、读写分离 SQLite WAL 存储（`samples(ts_ms)` / `notify_audit(ts_ms)` 索引免全表扫描、后台分批留存清理避免阻塞遥测采样、支持 V2 `logs/history.csv` 幂等导入/导出与可观测迁移日志）及 5 MiB 轮转结构化日志。
- **原生 Bento 桌面端、悬浮 MiniBar 与内嵌 Web/SSE 看板**
  - **宽屏无边框桌面端（`river3-desktop.exe`）**：采用 `48px` 无边框一体式胶囊导航顶栏（支持拖拽、双击最大化、8 向边缘缩放与状态呼吸灯）+ **宽屏双主角 2+3 Bento 布局**，包含 `egui::Painter` 自绘实时能量流拓扑（12 段电量环与方向感知流光粒子）、`0 W` 中轴双向镜像功率示波器（Fritsch-Carlson 单调三次样条零越轴 + `egui::Mesh` 垂直透明渐变填充）、输出负载与连续温控双圆弧仪表、48 槽无噪点 24 小时供电时间线及 3 列语义胶囊事件表。
  - **零缺字多字重与双主题体系**：通过 `include_bytes!` 内嵌静态多字重 `MiSans`（Regular / Medium）与 `GeistMono`（Regular / SemiBold）字体及 27 枚 Lucide SVG 矢量图标，深色（极暗中性 `#08090B`）与浅色（冷灰画布 `#F2F4F7` + 纯白卡片 + 去荧光工业语义色）成对设计，同步覆盖历史分析、电源保护、通知告警、设置诊断 4 个功能页、低功耗悬浮 MiniBar 及 32×32 动态托盘图标。
  - **内嵌 Web/SSE 看板**：`axum` 服务提供 `/api/status`、`/api/history`、`/api/events` 与 `/api/events/stream` 实时推送，支持常量时间令牌鉴权与完整安全响应头；Windows 系统侧通过原生 `ITaskService` COM 管理计划任务自启。

---

## 旧版实测基准（V2 vs V3）

在同一台 Windows 11 主机直连实体 **EcoFlow RIVER 3** 的实测对比数据（Rust 1.99 MSVC Release）：

| 维度 | V2（Python / PySide6） | V3（Rust 原生 Release） |
| :--- | :--- | :--- |
| **进程架构** | GUI 与监控同进程（界面崩溃/退出中断保护） | **`river3d.exe` 独立无头守护进程** + Named Pipe IPC，强杀 GUI 零影响 |
| **后台常驻内存（WS / Private）** | 后台 `15.1 MB / 40.3 MB`；含 GUI 共 **`466.2 MB / 319.3 MB`** | 心跳空载 **`12.0 MB / 2.15 MB`**；真机 BLE **`21.3 MB / 4.30 MB`**；App MQTT **`25.1 MB / 4.14 MB`** |
| **空闲 / 真机 BLE CPU 占用** | 轮询与 GUI 线程开销 | **0.000% ~ 0.010%**（16 逻辑核归一化） |
| **桌面端内存（打开态）** | `220 ~ 231 MB / 窗口`（句柄 `1,171+`） | **`105 ~ 117 MB WS`**（含 Windows OpenGL ICD 基线，句柄 `348~543`）；隐藏后回落至 ~21 MB |
| **历史查询与迁移性能** | 全量扫描 `logs/history.csv` | **SQLite WAL**：24h（8,640 点）查询 **`1.91 ms`**；20.47 MB / 226,487 行 V2 CSV 导入 **`1.03 ~ 1.76 s`** |
| **真机停电 / 恢复识别（BLE）** | 轮询周期依赖 | 拔电确认 **`+1.36 s`**，复电确认 **`+0.99 s`**（`poll=2s, confirm=2`）；定向 `probe` 全程 **`3.87 s`** |
| **核心计算吞吐（`river3 bench`）** | Python 解释执行 | 规则判定 **`8.54M ops/s` (117 ns)** · MQTT 解码 **`347k pkts/s` (2.88 µs)** · SECP160r1 **`402 µs`** |
| **自动化测试覆盖** | Python pytest 套件 | **`129` 项 Rust 单元与集成测试**（9 crates 全量通过，`clippy -D warnings` 零告警；含 10 万行并发采样延迟压测与 CI 安装包覆盖升级 E2E） |
| **发布产物（零运行时依赖）** | PyInstaller 整包数百 MB | 三合一 EXE 原始 **`34.49 MB`**（含内嵌多字重 CJK/等宽字体与 SVG），发布 ZIP **`19.79 MB`**，安装包 **`16.92 MB`** |

---

## 工作区架构与产物

```text
.
├── .github/workflows/v3-rust.yml   # 纯 Rust V3 CI（Windows 构建/安装包覆盖升级 E2E + MSRV 1.89 + Linux 核心校验）
├── config.example.toml             # 完整配置模板（完全兼容 V2 配置结构）
├── docs/
│   ├── assets/                     # 实机深/浅色截图资源目录
│   └── v3-parity-matrix.md         # V2 ↔ V3 功能与验收对照矩阵
├── esp8266_heartbeat.ino           # ESP8266 局域网供电心跳发送端固件（可选）
├── hb_sender.ps1                   # Windows PowerShell UDP 心跳发送脚本（可选）
├── river3_fieldmap.json            # River 3 Protobuf 字段映射参考定义
└── rust/
    ├── crates/
    │   ├── river3-core             # 纯领域状态机：市电判定、防抖、续航估算、分层告警、关机策略（零 IO / OS 依赖）
    │   ├── river3-protocol         # Protobuf 静态解码、BLE 帧与 CRC8/16、SECP160r1 ECDH、AES-128-CBC、App/OpenAPI 协议
    │   ├── river3-ipc              # Named Pipe (\\.\pipe\river3-monitor-v3-*) NDJSON RPC 与实时推送契约
    │   ├── river3-storage          # TOML 迁移与保留注释写盘、Windows DPAPI、SQLite WAL、关机租约、轮转日志
    │   ├── river3-notify           # 异步优先级调度器 + 13 种通知渠道（含原生 WinRT Toast）
    │   ├── river3-transport        # WinRT BLE / App TLS 1.3 MQTT / OpenAPI / USB UPS / UDP 心跳与主备调度
    │   ├── river3-daemon           # 无头守护进程 river3d.exe：IPC、Web+SSE、关机执行、COM 计划任务、Doctor
    │   ├── river3-desktop          # 原生 Bento 桌面端 river3-desktop.exe：5 页面 + 托盘 + 悬浮 MiniBar
    │   └── river3-cli              # 统一运维、诊断、迁移、回放与压测 CLI river3.exe（17 子命令）
    ├── examples/                   # 离线回放样例（mqtt.frames / outage.csv）
    ├── packaging/                  # Release 打包 (build-release.ps1)、安装脚本 (install-v3.ps1)、Inno Setup (river3-v3.iss)
    └── tools/                      # 长稳采样器 (soak_sampler.ps1) 与历史 V2 对照脚本 (diff_v2_v3.py / generate_schema.py)
```

### 3.0.1 的原生二进制产物（Windows x86_64 MSVC Release）

| 产物 | 实测体积 | 职责说明 |
| :--- | :---: | :--- |
| **`river3d.exe`** | `6.13 MB` | 无头后台守护进程（2 线程 Tokio 运行时），独立承担多源采集、关机执行、SQLite 存储、通知调度与 Web/SSE 服务 |
| **`river3-desktop.exe`** | `21.78 MB` | 原生桌面仪表盘与托盘控制器（内嵌 MiSans + GeistMono 4 套静态字重与 27 枚 Lucide SVG），经 Named Pipe 连接守护进程 |
| **`river3.exe`** | `6.57 MB` | 统一命令行运维工具（生命周期管理、BLE 扫描探测、配置加密迁移、体检、回放与微基准压测） |
| **`river3-v3-windows-x86_64.zip`** | `19.79 MB` | 绿色便携压缩包（含全部 3 个可执行文件、`config.example.toml`、`install-v3.ps1`、`soak_sampler.ps1` 与图标） |
| **`River3Monitor-3.0.1-setup.exe`** | `16.92 MB` | Inno Setup 安装包，支持在原有 V2 / V3 目录原地安全覆盖升级，自动停旧进程并保留 `config.toml`、DPAPI 凭据与历史数据 |

---

## 运行和检查

### 在已有候选目录中复查

在经过核验的个人测试目录运行。只读窗口从同目录定位配置。自定义位置可传入绝对路径。默认按 10 秒采样间隔判断，实际间隔不同时传入 `--poll-seconds`，有效期为三倍间隔且至少 15 秒。多台设备时只检查主设备。自启独立于当前数据，自启已注册也无法证明下一次登录一定成功。

```powershell
.\river3-desktop.exe --health --config .\config.toml
.\river3.exe --config .\config.toml health --json
.\install-v3.ps1 -Health -ObserveSeconds 35
```

维护脚本默认只观察一次。希望检查 3 个新样本时，请留出至少三个采样间隔的观察时间。自定义任务可以用 `--task-name` 或 PowerShell 的 `-TaskName`。安装升级请先备份配置、历史和状态，核对供电稳定且没有待执行的保护操作。程序占用文件时安装器会中止，升级前应在原程序中自行退出后台及桌面端。

### 开发者验证

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --release --all-targets --locked -- -D warnings
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets --release --locked
.\rust\packaging\tests\support.ps1
.\rust\packaging\tests\contracts.ps1
.\rust\packaging\tests\release.ps1
```

本分支工作流不自动发布。Windows 单元测试程序和安装测试另行复核。发行前需核对最终签名、文件清单、许可、安装/升级/卸载证据和安全软件复核结果，详见 [发行核对](docs/personal/RELEASE.md)。

---

## 配置与 CLI 速查

完整参数注释请参阅 [config.example.toml](config.example.toml)。

<details>
<summary><strong>展开查看精简版 <code>config.toml</code> 示例</strong></summary>

```toml
[ecoflow]
source = "auto"                # "auto" (BLE优先->App回退), "ble", "app", "local", "public", "heartbeat"
device_sn = "R651..."
app_email = "user@example.com"
app_password = "dpapi:..."     # 建议使用 river3 encrypt-config 加密
app_area_code = "86"

[ble]
enabled = true
address = "AA:BB:CC:DD:EE:FF"
name = "EF-R3..."
user_id = "auto"               # 自动获取并缓存至 state/ble_user_id.txt

[monitor]
poll_seconds = 10
confirm_samples = 2
grid_rule = "auto"             # "auto", "ac_vol", "ac_power", "chg_state"
low_battery_thresholds = [50, 30, 20, 10]
capacity_wh = 286              # RIVER 3 为 245，RIVER 3 Plus 为 286

[safety]
auto_shutdown = false          # 确认演练无误后再开启 true
shutdown_at_soc = 10
grace_seconds = 60
only_on_outage = true
dry_run = false
cancel_on_power_restored = true

[web]
enabled = false
bind = "127.0.0.1"             # 局域网访问请先设置 token 再改为 "0.0.0.0"
port = 8765
token = ""

[push]
channels = ["console"]
[push.windows_toast]
enabled = true
```

</details>

### 常用 CLI 命令（`river3.exe`）

| 命令 | 说明 |
| :--- | :--- |
| `river3 daemon start \| stop \| status \| reload` | 启动/停止/查询后台守护进程，或热重载配置不中断采集 |
| `river3 daemon install \| uninstall \| restart` | 通过原生 Windows COM (`ITaskService`) 管理登录自启计划任务 |
| `river3 run [--verbose] [--dry-run]` | 前台运行监控引擎 |
| `river3 status [--json]` / `river3 watch` | 查询主设备实时状态或订阅 Named Pipe 实时事件流 |
| `river3 health [--json]` | 只读核对 Windows 登录任务、守护 IPC 和最近样本，不使用历史记录 |
| `river3 ble scan` / `river3 ble read` / `river3 probe` | 扫描附近蓝牙设备、单次 BLE 读数或探测当前数据源 |
| `river3 drill` / `river3 cancel-shutdown` | 触发低电量关机演练或紧急撤销 Windows 关机倒计时 |
| `river3 test-notify [--channel NAME]` | 测试全部或指定通知渠道 |
| `river3 history [--hours 24] [--export out.csv]` | 查询 SQLite 统计摘要或导出 CSV 历史 |
| `river3 doctor [--fix]` / `river3 encrypt-config` / `river3 migrate` | 7 项环境体检、DPAPI 凭据加密与 V2 数据迁移 |
| `river3 selftest` / `river3 bench` / `river3 replay` / `river3 replay-frames` | 离线自检、微基准压测、CSV 场景与原始协议帧回放 |

---

### 自动化健康检查

运行 `river3 --config .\config.toml health` 查看中文结果。加 `--json` 输出 `river3.health.v1`。Windows 默认核对 `EcoFlow-River3-Monitor` 的启用状态、登录触发器、标准启动命令和配置路径。自定义任务名用 `--task-name`。非 Windows 或明确指定 `--telemetry-only` 时，`startup` 为 `not_checked`。检查不启动守护、不修改配置、不执行关机。任务注册正常不保证下次登录成功。

| 退出码 | 含义 |
| --- | --- |
| 0 | 已检查的项目正常 |
| 10 / 11 | 找不到该配置的守护管道 / 无法读取或验证应答 |
| 12 | 无样本、读数过期、离线或市电状态待确认 |
| 13 | 指定 `--require-shutdown-configured` 且自动关机未启用或处于演练模式 |
| 14 / 15 / 16 | 自启任务缺失 / 已禁用、触发器或目标失效 / 无法核实（含拒绝访问、超时） |

`state` 优先报告当前故障。请同时看 `live_state`、`startup` 和 `reason`，避免遗漏并发问题。示例：`startup=missing` 且 `live_state=healthy` 表示当前仍有新样本，下次登录可能无法自动启动。

`--max-snapshot-age` 默认 45 秒，同时限制快照和样本的估算年龄。样本时间 `sample_at_ms` 从守护启动起算，只能在同一进程里比较。估算用发布时的整秒运行时长减去样本时刻，再加快照年龄，会受整秒截断和发布延迟影响。一次检查仅证明近期有读数，连续检查才可验证样本推进。

## 当前验证范围

本分支区分静态检查、隔离测试、当前安装版的只读验证和最终安装包验收。具体证据跟随候选构建交付。早期版本记录见 [旧版对照矩阵](docs/v3-parity-matrix.md) 和 [V2 归档](https://github.com/HLenu/River3Monitor/releases/tag/v2.2.0)。未复测部分不作效果承诺。
