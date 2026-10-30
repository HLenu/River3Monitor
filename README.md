# EcoFlow UPS 监控与安全关机系统 V2 (ecoflow-ups-monitor-v2)

一套针对 EcoFlow（睿 3 RIVER 3 / Plus / Max 等系列）户外电源作为电脑 UPS（不间断电源）使用的现代化监控、告警通知与安全自动关机系统。

---

## 一、V2 核心升级与架构演进

旧版 V1 为单文件（4300+ 行）混合架构，GUI 严重依赖脆弱的正向/反向正则去解析 stdout 控制台文本来判断运行状态，且充斥大量过度防御性异常吞咽与死锁隐患。

**V2 进行了彻底的现代分层架构重建：**
1. **纯净领域分层**：
   - **核心领域层（Domain）**：强类型遥测指标（`Metrics`）、电网状态（`GridState`）、状态机（`MonitorMachine`）及防抖判定规则，完全独立于任何 UI 或网络框架。
   - **数据采集层（Sources）**：App MQTT (睿3 Protobuf 解码)、BLE 蓝牙离线直连、Windows 本地 UPS 电池直读、OpenAPI 签名调用、UDP 局域网心跳监听各司其职。
   - **监控协调层（Service）**：`MonitorService` 统一协调采集、防抖推进、历史记录与通知分发；提供类型安全的一对多观察者订阅模式（`add_observer`）。
   - **通知分发层（Notify）**：12 大通知渠道（企业微信、钉钉、飞书、Bark、Server酱、PushPlus、Telegram、ntfy、邮件 SMTP、自定义 Webhook 等），支持有界优先级队列、取消、指数退避重试与严格结果校验。
   - **安全关机防护（Safety）**：`SafetyGuard` 独立管理安全关机阈值、持续命中计数、防误触发，提供 Windows `shutdown.exe /a` 紧急撤回。
   - **现代化 GUI（PySide6）**：完全基于直接状态订阅与 Qt 信号槽，8 个专属功能页，彻底移除正则爬取日志的落后模式。
2. **零破坏向后兼容**：
   - 完美兼容已有 `config.toml` 配置与 DPAPI 加密密钥。
   - 兼容已有 `logs/history.csv` 格式与分析工具。
   - 保持命令行参数与入口无缝衔接。

---

## 二、系统目录结构

```
ecoflow-ups-monitor-v2/
├── ecoflow/                   # 核心 Python 领域包
│   ├── models.py              # 强类型数据模型 (GridState, Metrics, Notice, LiveSnapshot)
│   ├── rules.py               # 核心计算与电网判定规则 (auto/voltage/power/charge)
│   ├── state_machine.py       # 状态机 (防抖、停电/恢复、低电量分级、静默时段、重复告警)
│   ├── cli.py                 # 统一现代化 CLI (run, probe, selftest, doctor, dump...)
│   ├── doctor.py              # 系统环境与配置诊断工具
│   ├── service/               # 监控服务与系统集成
│   │   ├── monitor.py         # MonitorService 监控主服务 (观察者模式)
│   │   ├── safety.py          # SafetyGuard 安全关机管理与取消机制
│   │   └── multi_device.py    # 多设备隔离监控管理
│   ├── sources/               # 数据采集源与专有协议
│   │   ├── proto.py           # 睿 3 Protobuf 解码器 (纯标准库+字段映射)
│   │   ├── app_mqtt.py        # EcoFlow App MQTT 客户端与数据源
│   │   ├── ble.py             # 睿 3 BLE 蓝牙直连 (SECP160r1 ECDH + AES-128-CBC)
│   │   ├── local_ups.py       # Windows 本机电池与 UPS 直读
│   │   ├── openapi.py         # EcoFlow 开放平台 HMAC-SHA256 签名客户端
│   │   └── heartbeat.py       # ESP8266/ESP32 局域网 UDP 供电探针心跳监听
│   ├── storage/               # 配置与持久化
│   │   ├── config.py          # TOML 配置加载、深度合并与校验
│   │   ├── secrets.py         # Windows 原生 DPAPI 硬件敏感信息加密
│   │   ├── history.py         # 历史采样 CSV 写入、统计摘要与数据流
│   │   └── state.py           # 运行时状态持久化
│   ├── notify/                # 通知机制
│   │   ├── channels.py        # 12 种通知渠道封装 (企微/钉钉/飞书/Bark/邮件等)
│   │   └── dispatcher.py      # 有界优先级异步通知分发队列与重试
│   └── web/                   # 局域网 Web 状态看板
│       └── server.py          # HTTP 服务与 /api/status 接口
├── app/                       # PySide6 + QFluentWidgets 图形化界面
│   ├── main.py                # GUI 启动入口
│   ├── window.py              # 主窗口 (FluentWindow 导航集成)
│   ├── resources.py           # 图标与静态资产路径解析 (支持 PyInstaller 打包)
│   ├── design.py              # 8px 间距规范与设计系统
│   ├── core/                  # GUI 核心适配 (Runner, Status, Config, Autostart)
│   ├── widgets/               # 公共组件 (Metric卡片, 历史曲线图表, 桌面悬浮条 MiniBar)
│   └── pages/                 # 8 大功能页面
│       ├── dashboard.py       # 实时仪表盘 (状态指示、电量、功率、最近事件)
│       ├── source.py          # 监控与数据源设置 (App / BLE / 本地 / 开放平台)
│       ├── notify.py          # 推送通知渠道与模板配置
│       ├── power.py           # 电源保护与自动安全关机配置
│       ├── history.py         # 历史趋势图表与事件统计
│       ├── bluetooth.py       # 蓝牙离线直连与密钥导入
│       ├── logs.py            # 运行日志实时查看
│       └── about.py           # 版本信息与自检诊断
├── tests/                     # 自动化测试矩阵 (29 项测试全通过)
├── config.example.toml        # 配置模板
├── river3_fieldmap.json       # 睿 3 Protobuf 字段映射字典
├── river3_ble_keydata.b64     # 睿 3 蓝牙默认握手公钥
├── ecoflow_monitor.py         # 兼容 CLI 顶层入口
├── ecoflow_ble.py             # 兼容 BLE 顶层入口
├── ecoflow_doctor.py          # 兼容自检顶层入口
├── ecoflow_history.py         # 兼容历史分析顶层入口
├── ecoflow_secrets.py         # 兼容 DPAPI 密钥管理顶层入口
├── ecoflow_web.py             # 兼容 Web 顶层入口
└── pyproject.toml             # 项目打包与依赖规范
```

---

## 三、快速开始

### 1. 运行环境
- Python 3.11 或更高版本（支持 Windows 10 / 11）。
- 依赖项：
  ```powershell
  pip install pyside6 qfluentwidgets bleak cryptography pytest
  ```

### 2. 启动方式

#### 方式 A：启动现代化图形界面 (GUI)
```powershell
python -m app.main
# 或直接执行：
python river3-gui
```

#### 方式 B：启动无头后台监控 (CLI / 服务端)
```powershell
python ecoflow_monitor.py run
# 或启动指定配置文件与日志级别：
python ecoflow_monitor.py run -c config.toml --debug
```

#### 方式 C：系统体检与环境自检 (Doctor)
```powershell
python ecoflow_doctor.py
# 自动修复配置中的已知问题：
python ecoflow_doctor.py --fix
```

#### 方式 D：单元测试套件验证
```powershell
pytest tests -v
```

---

## 四、核心配置指南 (`config.toml`)

系统优先读取同目录下的 `config.toml`。未配置的字段将自动采用内建安全默认值。

```toml
[general]
poll_seconds = 10        # 数据轮询周期 (秒)
offline_threshold = 3    # 连续读取失败判定设备离线次数
log_level = "INFO"

[ecoflow]
source = "app"           # "app" (推荐), "ble", "local", "public"
device_sn = "R301..."    # 睿 3 设备序列号
account = "user@example.com"
password = "encrypted:AQAAANCMnd8..." # 支持使用 ecoflow_secrets 加密保存

[grid]
rule = "auto"            # "auto" (自动判定), "voltage", "power", "charge"
confirm_samples = 2      # 状态切换防抖确认次数

[battery]
warning_levels = [50, 30, 20, 10, 5] # 低电量逐级提醒阈值 (%)
low_battery_reminder_min = 15        # 低电量持续未恢复时重复提醒间隔 (分钟)

[shutdown]
enabled = false          # 是否开启安全自动关机 (默认关闭防误触)
trigger_level = 10       # 触发关机电量百分比 (%)
delay_seconds = 60       # 触发后倒计时缓冲时间 (秒)
cancel_on_power_restored = true # 若在倒计时期间来电，自动撤销关机

[notify]
channels = ["wecom", "bark"] # 启用的通知渠道

[notify.wecom]
webhook_url = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..."

[notify.bark]
device_key = "https://api.day.app/your_key/"
```

### 敏感凭据 DPAPI 加密保护
避免在文本中明文保存密码或 API 密钥，可使用系统内建 DPAPI 工具（仅限当前 Windows 用户解密）：
```powershell
# 对 config.toml 中的敏感明文字段自动加密重写：
python ecoflow_secrets.py encrypt-config
```

---

## 五、CLI 常用命令速查

| 命令 | 说明 | 示例 |
| --- | --- | --- |
| `run` | 启动前台监控常驻服务 | `python ecoflow_monitor.py run` |
| `probe` | 快速单次读取当前设备指标 | `python ecoflow_monitor.py probe` |
| `selftest` | 离线核心功能自检与测试向量比对 | `python ecoflow_monitor.py selftest` |
| `doctor` | 检查配置、网络、系统环境 | `python ecoflow_doctor.py` |
| `test-notify` | 向所有启用的通道发送测试通知 | `python ecoflow_monitor.py test-notify` |
| `cancel-shutdown` | 紧急取消正在倒计时的 Windows 安全关机 | `python ecoflow_monitor.py cancel-shutdown` |
| `history` | 打印历史采样统计与停电记录 | `python ecoflow_history.py` |
| `encrypt-config` | 加密现有 `config.toml` 中的明文凭据 | `python ecoflow_secrets.py encrypt-config` |
| `ble-read` | 蓝牙快速扫描并直连设备 | `python ecoflow_ble.py scan` |

---

## 六、从旧版 (V1) 迁移到 V2 的方案与回退

1. **零阻碍迁移**：
   - 旧版本位于独立同级目录：`../ecoflow-ups-monitor`。
   - V2 位于全新独立目录：`../ecoflow-ups-monitor-v2`。
   - 直接将旧版目录中的 `config.toml` 复制到 V2 目录下，运行 `python ecoflow_monitor.py selftest` 即可平滑运行。
2. **瞬时回退（Rollback）**：
   - 旧版源码、历史日志及状态文件未发生任何修改。
   - 若需退回旧版，只需直接切回旧目录运行 `python ecoflow_monitor.py` 或启动原有快捷方式即可。
