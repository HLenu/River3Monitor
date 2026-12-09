# River3Monitor V3 — EcoFlow RIVER 3 原生 Rust UPS 供电监控与安全关机系统

一套面向 **EcoFlow 睿 3（RIVER 3 / Plus / Max）** 的 **Windows 原生 Rust** UPS 供电监控、多渠道告警与安全关机系统。

V3 彻底脱离 Python 运行时与 PySide6 进程内监控架构，重构为 **无头后台守护进程 + 独立原生桌面端 + 统一 CLI + 内嵌 Web/SSE 看板** 的 9-crate Rust 工作区，在完整继承 V2 协议能力、关机安全契约、`config.toml`、Windows DPAPI 凭据与历史数据的前提下，实现资源占用、响应延迟与可靠性的数量级跃升。

> **分支说明**：当前分支为 `v3-rust`（V3 Rust 原生版本，已完成真机验收；原 V2 Python 源码暂保留便于对照与回退，稳定 V2 基线见 `fix/v2.2.0-shutdown-safety`）。

---

## 一、为什么选择 V3（同机真机实测对比）

在同一台 Windows 11 主机直连实体 EcoFlow RIVER 3 的实测数据：

| 维度 | V2（Python / PySide6） | V3（Rust 原生 MSVC Release） |
| :--- | :--- | :--- |
| **进程架构** | GUI 与监控同进程（界面崩溃/退出影响采集） | **`river3d.exe` 独立无头守护进程** + Named Pipe IPC，强杀 GUI 零影响 |
| **后台常驻内存（Working Set / Private）** | 后台 `15.1 MB / 40.3 MB`；含 GUI 共 **`466.2 MB / 319.3 MB`** | 心跳空载 **`12.0 MB / 2.15 MB`**；真机 BLE 常驻 **`21.3 MB / 4.30 MB`**；App MQTT 常驻 **`25.1 MB / 4.14 MB`** |
| **空闲 / 真机 BLE CPU 占用** | 轮询与 GUI 线程开销 | **0.000% ~ 0.010%**（16 逻辑核系统归一化） |
| **桌面端内存（打开态）** | `220 ~ 231 MB / 窗口`（句柄 `1,171+`） | **`105 ~ 117 MB WS`**（含 Windows OpenGL ICD 驱动基线，句柄 `348~543`）；关窗后系统回到 ~21 MB |
| **历史查询与迁移性能** | 全量遍历 `logs/history.csv` | **SQLite WAL 索引库**：24h（8,640 点）查询 **`1.91 ms`**；真实 **20.47 MB / 226,487 行** V2 CSV 导入仅 **`1.03 ~ 1.76 s`** |
| **真实停电 / 恢复识别延迟（BLE）** | 轮询周期依赖 | 真机拔电确认 **`+1.36 s`**，来电恢复确认 **`+0.99 s`**（`poll=2s, confirm=2`）；定向扫描 `probe` 全程 **`3.87 s`** |
| **核心计算吞吐（`river3 bench`）** | Python 解释执行 | 规则判定 **`8.54M ops/s` (117 ns)** · MQTT 解码 **`347k pkts/s` (2.88 µs)** · SECP160r1 **`402 µs`** |
| **发布包体积（零运行时依赖）** | PyInstaller 体积庞大（数百 MB） | 三合一 EXE 原始体积 **`18.05 MB`**，发布 ZIP **`8.92 MB`** |

---

## 二、核心特性

### 1. 多源实时采集与零外网离线保护
- **WinRT BLE 离线直连（推荐主源）**：内置纯 Rust 零 `unsafe` **SECP160r1** ECDH、内嵌 65,280 字节 `river3_ble_keydata.b64` 会话密钥派生、AES-128-CBC PKCS#7、MD5 认证与对时、River 3 Protobuf 解析；定向 MAC 早停扫描，断网/无外网环境（实测 `outbound_tcp=0`）下 4 秒内即可稳定输出实时遥测。
- **App TLS 1.3 MQTT（云端备源）**：自动复用 V2 账号与 DPAPI 加密密码登录 EcoFlow 云端，支持 64 帧实时中间帧缓冲、60 秒节流凭据自动续期与连接代次隔离。
- **自动模式智能切换与热重载**：`source = "auto"` 优先使用 BLE，60 秒启动宽限后若 BLE 不可达自动回退至 App MQTT；BLE 恢复或执行 `river3 daemon reload` 后在同一守护进程 PID 下无缝回切 BLE。
- **更多数据源**：EcoFlow OpenAPI（HMAC-SHA256 签名 + `429 Retry-After` 退避）、Windows 本地 USB UPS（`GetSystemPowerStatus`）、局域网 UDP 供电心跳（IPv4/IPv6、常量时间令牌校验，支持主源或停电否决）、`[[device]]` 多设备独立状态机。

### 2. 工业级安全关机引擎
- **严格新鲜度与独立证据**：逐字段记录单调时间戳，区分 `max_age_ms` 与关机专用 `shutdown_max_age_ms = 30s`；高电量离线中间帧仅重置低电量计数，绝不打断停电防抖确认。
- **可信赖防误触矩阵**：需同时满足新鲜停电证据 + 连续达标低电量样本；`Public` OpenAPI 仅监控不触发关机；UDP 心跳在线可否决关机；支持 `only_on_outage`、`dry_run` 演练模式与自定义命令脱敏。
- **崩溃可恢复租约**：触发 `shutdown /s /t` 后写入 ACID 磁盘租约（兼容 V2 `.shutdown.lease.json`），进程重启自动接管倒计时，来电确认后自动执行 `shutdown /a` 撤防，倒计时到期即时清理磁盘租约；支持手动撤销抑制防复发。

### 3. 全量原生通知与持久化
- **13 种通知渠道**：原生 WinRT **Windows Toast**（使用独立 AUMID `睿3 供电监控`，**无 PowerShell 子进程与 PowerShell 标头**）、`console`、企业微信、钉钉、飞书、Server酱、PushPlus、Bark、ntfy、Telegram、Webhook、`lettre`（rustls）SMTP 及 Apprise URL 兼容桥接；异步优先级队列支持紧急预留、去重、按设备冷却、状态翻转取消过期重试与 5s/10s 指数退避。
- **配置与数据无缝兼容 V2**：保留注释的 `toml_edit` 原子保存与最多 3 份备份轮转、P2-11 旧配置键自动迁移、Windows DPAPI 双向加解密（含数组字段）、双连接 SQLite WAL（读写分离）+ V2 `logs/history.csv` 幂等导入与导出、5 MiB 轮转结构化日志。

### 4. 精密仪表桌面端、内嵌 Web 看板与系统集成
- **原生桌面应用（`river3-desktop.exe`）**：基于 `egui`/`eframe`（`glow`）的石墨黑 `#09090b` + 全页统一浅色主题，5 个完整页面（实时仪表盘含 40 段电池条/交互式功率趋势/48 槽在线率、历史趋势与事件表、电源策略与演练、通知配置与审计、设置/BLE 扫描/Doctor 诊断/实时日志）、动态 32×32 RGBA 电量托盘图标、主题同步悬浮 MiniBar。
- **内嵌 Web 看板 + SSE**：`axum` 轻量服务提供 `/api/status`、`/api/history`、`/api/events` 与 `/api/events/stream`（Server-Sent Events 实时推送），常量时间口令鉴权（`/login` Cookie、`X-Access-Token`、`Bearer`、`?t=`）与完整安全响应头（CSP / `X-Frame-Options: DENY` / `nosniff`）。
- **原生 Windows 系统集成**：Windows 命名互斥体 + V2 `.monitor.lock` 跨进程单实例锁、原生 `ITaskService` COM 计划任务自启（零 `schtasks.exe` 子进程、无中文系统 GBK 乱码）、7 项自检 `doctor --fix`。

---

## 三、架构与二进制产物

```text
rust/
├── crates/
│   ├── river3-core        # 纯领域核心：市电规则、状态机、防抖、续航估算、分级告警、关机策略（零 IO / 零 OS 依赖）
│   ├── river3-protocol    # River 3 Protobuf 静态解码、BLE 外/内帧、CRC8/16、SECP160r1 ECDH、AES-128-CBC、App/OpenAPI 协议
│   ├── river3-ipc         # Windows Named Pipe (\\.\pipe\river3-monitor-v3-*) NDJSON RPC 与实时推送契约
│   ├── river3-storage     # V2 兼容 TOML 配置迁移、DPAPI 凭据、SQLite WAL 历史/事件/审计、关机租约、轮转日志
│   ├── river3-notify      # 异步优先级通知调度器与 13 种原生通知渠道（含纯 WinRT Toast）
│   ├── river3-transport   # 异步多源采集（WinRT BLE / App TLS MQTT / OpenAPI / USB UPS / UDP 心跳）与主备调度
│   ├── river3-daemon      # 无头守护进程 river3d.exe：单实例、OS 关机执行器、IPC、Web+SSE、COM 计划任务、Doctor
│   ├── river3-desktop     # 原生精密仪表桌面端 river3-desktop.exe：5 页面 + 托盘 + 悬浮 MiniBar
│   └── river3-cli         # 统一命令行工具 river3.exe（17 个子命令）
├── packaging/             # Windows Release 打包脚本 (build-release.ps1)、安装脚本 (install-v3.ps1)、Inno Setup (river3-v3.iss)
└── tools/                 # Schema 生成器、V2↔V3 跨语言差分验证 (diff_v2_v3.py)、168h 长稳采样器 (soak_sampler.ps1)
```

构建后产生 3 个独立原生可执行文件（无需安装 Python、Qt 或 WebView2）：
- **`river3d.exe`**（~6.1 MB）：常驻后台监控守护进程（2 线程 Tokio 运行时）。
- **`river3-desktop.exe`**（~5.4 MB）：原生桌面仪表盘与托盘控制器，自动连接或拉起独立 `river3d.exe`。
- **`river3.exe`**（~6.6 MB）：统一运维、诊断、迁移、回放与压测 CLI。

---

## 四、快速开始与 V2 平滑迁移

### 1. 从源码构建（Windows x86_64 MSVC）
需要 Rust 工具链（`rustc` / `cargo`，MSVC target）：
```powershell
# 格式、静态检查（零警告）、全部 109 项测试与 Release 构建
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --locked
cargo build --manifest-path rust/Cargo.toml --workspace --release --locked

# 打包发布 ZIP（自动校验 < 20 MB 体积门禁）
powershell -ExecutionPolicy Bypass -File rust/packaging/build-release.ps1 -SkipBuild
```

### 2. 从 V2 无缝升级到 V3
将 `river3d.exe`、`river3-desktop.exe`、`river3.exe` 放入现有安装目录（例如 `E:\Program Files\River3Monitor`），与原有 `config.toml`、`logs/history.csv` 同目录：
```powershell
# 1. 一键迁移旧配置键、使用 Windows DPAPI 保护明文凭据，并幂等导入 logs/history.csv -> state/river3.db
.\river3.exe -c .\config.toml migrate

# 2. 快速自检与设备连通探测
.\river3.exe -c .\config.toml doctor --no-notify
.\river3.exe -c .\config.toml probe --no-notify

# 3. 启动后台守护进程并打开原生桌面端
.\river3.exe -c .\config.toml daemon start
.\river3-desktop.exe --config .\config.toml

# 4. （可选）注册 Windows 登录后开机自启计划任务与原生 Toast 身份
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Install
```
> 若主机安全软件拦截未签名程序创建/修改计划任务，可在 `taskschd.msc` 中将任务 `EcoFlow-River3-Monitor` 的操作指向 `river3d.exe`，参数填写 `--config "<你的config.toml完整路径>"`。

---

## 五、核心配置 (`config.toml`) 与 CLI 速查

完全兼容 V2 配置格式（模板见 [config.example.toml](config.example.toml)）：

```toml
[ecoflow]
source = "auto"                # "auto" (BLE优先->App回退), "ble", "app", "local", "public", "heartbeat"
device_sn = "R301..."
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
capacity_wh = 245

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

### 常用 CLI 命令（`river3.exe`）

| 命令 | 说明 |
| :--- | :--- |
| `river3 daemon start \| stop \| status \| reload` | 启动/停止/查看后台守护进程，或热重载配置不中断采集 |
| `river3 daemon install \| uninstall \| restart` | 通过原生 Windows COM 管理计划任务开机自启 |
| `river3 run [--verbose] [--dry-run]` | 前台运行监控引擎 |
| `river3 status [--json]` / `river3 watch` | 查询实时状态或实时订阅事件流 |
| `river3 ble scan` / `river3 ble read` / `river3 probe` | 扫描附近蓝牙设备、单次 BLE 读数或探测当前数据源 |
| `river3 drill` / `river3 cancel-shutdown` | 触发低电量关机演练或紧急取消 Windows 关机倒计时 |
| `river3 test-notify [--channel NAME]` | 测试全部或指定通知渠道 |
| `river3 history [--hours 24] [--export out.csv]` | 查询 SQLite 统计摘要或导出 CSV |
| `river3 doctor [--fix]` / `river3 encrypt-config` / `river3 migrate` | 7 项环境诊断、DPAPI 凭据加密与 V2 数据迁移 |
| `river3 selftest` / `river3 bench` / `river3 replay` / `river3 replay-frames` | 离线自检、微基准压测、CSV 与协议帧回放 |

---

## 六、验证状态与边界说明

完整对照矩阵见 [docs/v3-parity-matrix.md](docs/v3-parity-matrix.md)。

- **已通过自动化与差分验证**：`cargo fmt`、`cargo clippy -D warnings`、**109/109 Rust 单元与集成测试**、**134+41 项 V2 Python 回归测试**、**4/4 跨语言差分套件**（[diff_v2_v3.py](rust/tools/diff_v2_v3.py)：49 场景规则回放、MQTT 帧解码、Windows DPAPI 双向互通、配置迁移与历史统计）。
- **已通过实体 EcoFlow RIVER 3 真机验收**：WinRT BLE 握手与零外网离线直连、EcoFlow CN App TLS 1.3 MQTT、Auto 模式 BLE→MQTT 自动降级与热重载回切、真实拔电/复电时间线、真实 Windows `shutdown /s /t 90` 触发与租约持久化、手动撤销防复发、GUI 强杀进程隔离、单实例拦截、Web/SSE、原生 WinRT Toast（无 PowerShell 标头）与 226,487 行真实 V2 历史导入。
- **待长期运行或按需补充验证**：
  - **168 小时连续长稳压测**：仓库已内置 [soak_sampler.ps1](rust/tools/soak_sampler.ps1) 用于长期记录内存/CPU/线程/句柄/重连曲线。
  - **真机未撤销倒计时期间来电自动 `shutdown /a` 撤防**（已由 14 项 `river3-daemon` 集成测试验证，真机待有电后复测）。
  - **OpenAPI 线上密钥、物理 USB HID UPS、多设备实机并发**及 **SECP160r1 常量时间标量乘**后续加固。
