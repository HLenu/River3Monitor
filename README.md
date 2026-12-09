<div align="center">

# River3Monitor

**面向 EcoFlow RIVER 3 / Plus / Max 的 Windows 原生 Rust UPS 供电监控与安全关机系统**

[![Rust](https://img.shields.io/badge/Rust-1.89%2B-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x86__64-0078D6?logo=windows&logoColor=white)](https://github.com/HLenu/River3Monitor/releases)
[![CI](https://github.com/HLenu/River3Monitor/actions/workflows/v3-rust.yml/badge.svg?branch=main)](https://github.com/HLenu/River3Monitor/actions/workflows/v3-rust.yml)
[![Release](https://img.shields.io/github/v/release/HLenu/River3Monitor?include_prereleases&color=10B981)](https://github.com/HLenu/River3Monitor/releases)
[![License](https://img.shields.io/badge/License-MIT-0284C7)](rust/Cargo.toml)

</div>

---

## 实机界面预览

| 深色模式（Dark Theme） | 浅色模式（Light Theme） |
| :---: | :---: |
| ![River3Monitor 深色 Bento 仪表盘](docs/assets/dashboard-dark.png) | ![River3Monitor 浅色 Bento 仪表盘](docs/assets/dashboard-light.png) |

---

## 核心特性与设计亮点

- **多源零外网采集与热重载回切**
  - **WinRT BLE 离线直连（主源）**：纯 Rust 零 `unsafe` 实现 SECP160r1 ECDH、内嵌 65,280 B 会话密钥派生表、AES-128-CBC、MD5 认证对时与 River 3 Protobuf 静态解码；定向 MAC 早停扫描，无外网环境下（实测 `outbound_tcp=0`）4 秒内输出实时遥测。
  - **App TLS 1.3 MQTT（云端备源）**：自动复用 V2 账号与 DPAPI 加密密码登录 EcoFlow 云端，支持 64 帧实时中间帧缓冲、60 秒节流自动续期与连接代次隔离。
  - **智能主备与全协议覆盖**：`source = "auto"` 在 BLE 不可达 60 秒后自动降级至 App MQTT，BLE 恢复或 `river3 daemon reload` 后在同一守护进程 PID 下热回切；同时支持 EcoFlow OpenAPI（HMAC-SHA256 + `429 Retry-After`）、Windows 本地 USB UPS（`GetSystemPowerStatus`）、局域网 UDP 供电心跳（配套 [esp8266_heartbeat.ino](esp8266_heartbeat.ino) / [hb_sender.ps1](hb_sender.ps1)）与 `[[device]]` 多设备独立状态机。
- **工业级安全关机与崩溃可恢复租约**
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

## 真机实测基准（V2 vs V3）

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

### 原生二进制产物（Windows x86_64 MSVC Release）

| 产物 | 实测体积 | 职责说明 |
| :--- | :---: | :--- |
| **`river3d.exe`** | `6.13 MB` | 无头后台守护进程（2 线程 Tokio 运行时），独立承担多源采集、关机执行、SQLite 存储、通知调度与 Web/SSE 服务 |
| **`river3-desktop.exe`** | `21.78 MB` | 原生桌面仪表盘与托盘控制器（内嵌 MiSans + GeistMono 4 套静态字重与 27 枚 Lucide SVG），经 Named Pipe 连接守护进程 |
| **`river3.exe`** | `6.57 MB` | 统一命令行运维工具（生命周期管理、BLE 扫描探测、配置加密迁移、体检、回放与微基准压测） |
| **`river3-v3-windows-x86_64.zip`** | `19.79 MB` | 绿色便携压缩包（含全部 3 个可执行文件、`config.example.toml`、`install-v3.ps1`、`soak_sampler.ps1` 与图标） |
| **`River3Monitor-3.0.0-setup.exe`** | `16.92 MB` | Inno Setup 安装包，支持在原有 V2 / V3 目录原地安全覆盖升级，自动停旧进程并保留 `config.toml`、DPAPI 凭据与历史数据 |

---

## 快速开始

### 1. 从 Releases 下载安装（推荐）
前往 [GitHub Releases](https://github.com/HLenu/River3Monitor/releases) 下载：
- **安装包方式**：运行 `River3Monitor-3.0.0-setup.exe`，向导会自动完成旧版迁移、WinRT Toast 身份注册、可选开机自启计划任务与后台守护进程拉起。
- **绿色便携方式**：解压 `river3-v3-windows-x86_64.zip`，复制 `config.example.toml` 为 `config.toml` 并填写设备信息，直接运行 `river3-desktop.exe`（或执行 `install-v3.ps1 -Install` 注册后台自启）。

### 2. 从源码构建（Windows x86_64 MSVC）
需要 **Rust 1.89+** MSVC 工具链（`rustfmt`、`clippy`；以锁定 `Cargo.lock` 依赖与 CI 实际验证的 MSRV `1.89` 为准，当前 `uuid 1.29.3` 要求 `1.89`、`image 0.25.10` 要求 `1.88`）；如需同步生成安装包，安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php) 即可被脚本自动识别：

```powershell
# 1. 格式校验、零告警静态检查与全工作区 129 项测试
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --locked

# 2. Release 编译与一键打包（产出 dist/river3-v3-windows-x86_64.zip、Setup EXE 与 SHA256SUMS.txt）
cargo build --manifest-path rust/Cargo.toml --workspace --release --locked
powershell -ExecutionPolicy Bypass -File rust/packaging/build-release.ps1 -SkipBuild
```

### 3. 从 V2 平滑升级迁移
将 V3 三个二进制文件放入原有 V2 目录（与现有 `config.toml`、`logs/history.csv` 同级），或直接运行 V3 安装包覆盖：

```powershell
# 1. 迁移旧配置键、使用 Windows DPAPI 保护明文凭据，并幂等导入 logs/history.csv -> state/river3.db
.\river3.exe -c .\config.toml migrate

# 2. 运行 7 项环境诊断与实时设备连通探测
.\river3.exe -c .\config.toml doctor --no-notify
.\river3.exe -c .\config.toml probe --no-notify

# 3. 启动独立后台守护进程并打开原生桌面仪表盘
.\river3.exe -c .\config.toml daemon start
.\river3-desktop.exe --config .\config.toml
```

> 如需注册/更新开机自启计划任务与原生 Toast 身份，可执行 `powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Install`。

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
| `river3 daemon install \| uninstall \| restart` | 通过原生 Windows COM (`ITaskService`) 管理开机自启计划任务 |
| `river3 run [--verbose] [--dry-run]` | 前台运行监控引擎 |
| `river3 status [--json]` / `river3 watch` | 查询主设备实时状态或订阅 Named Pipe 实时事件流 |
| `river3 ble scan` / `river3 ble read` / `river3 probe` | 扫描附近蓝牙设备、单次 BLE 读数或探测当前数据源 |
| `river3 drill` / `river3 cancel-shutdown` | 触发低电量关机演练或紧急撤销 Windows 关机倒计时 |
| `river3 test-notify [--channel NAME]` | 测试全部或指定通知渠道 |
| `river3 history [--hours 24] [--export out.csv]` | 查询 SQLite 统计摘要或导出 CSV 历史 |
| `river3 doctor [--fix]` / `river3 encrypt-config` / `river3 migrate` | 7 项环境体检、DPAPI 凭据加密与 V2 数据迁移 |
| `river3 selftest` / `river3 bench` / `river3 replay` / `river3 replay-frames` | 离线自检、微基准压测、CSV 场景与原始协议帧回放 |

---

## 验证状态与历史版本说明

详细对照矩阵见 [docs/v3-parity-matrix.md](docs/v3-parity-matrix.md)。

- **自动化验证**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、**129/129 Rust 单元与集成测试**（含核心状态机、协议解码、两阶段关机租约恢复、SQLite 索引计划与 10 万行后台分批清理并发采样延迟测试、DPAPI/通知/传输/守护进程与桌面端深/浅双主题无头渲染测试），以及 Windows CI 的 **MSRV 1.89 编译校验**、CLI 离线回放与 **Inno Setup 安装包 V2 覆盖升级 E2E 验证**（DPAPI 凭据可读、历史幂等去重、计划任务自启与迁移失败诊断可见）。
- **实体硬件验收（Windows 11 + EcoFlow RIVER 3）**：已通过 WinRT BLE 零外网直连、EcoFlow CN App TLS 1.3 MQTT、Auto 自动降级与热重载回切、实机拔电/复电时间线、真实 `shutdown /s /t 90` 触发与磁盘租约持久化、手动撤销防复发、GUI 强杀进程隔离、单实例拦截、Web/SSE、原生独立 AUMID WinRT Toast 及 226,487 行真实 V2 历史导入验收。
- **长期与按需验证边界**：168 小时连续长稳压测（内置 [soak_sampler.ps1](rust/tools/soak_sampler.ps1)）、实机未撤销倒计时期间复电自动 `shutdown /a` 撤防（已通过自动化集成测试）、线上 OpenAPI 密钥 / 物理 USB HID UPS / 多设备并发与 SECP160r1 常量时间标量乘后续加固；如需运行跨语言差分脚本 [diff_v2_v3.py](rust/tools/diff_v2_v3.py)，请检出 `v2.2.0` 标签目录并将其加入 `PYTHONPATH`。

> **历史版本归档**：原 V2 Python / PySide6 版本已归档至 [`v2.2.0`](https://github.com/HLenu/River3Monitor/releases/tag/v2.2.0) 标签及 `fix/v2.2.0-shutdown-safety` 分支。
