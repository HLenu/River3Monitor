# River3Monitor V3 Rust migration

基线：V2.2.0 fix/v2.2.0-shutdown-safety @ 761944238b952b1025701c7727187c3c6ce024f8。旧 Python 代码完整保留。

## 当前可运行的范围

- Rust 领域核心：带接收时间的遥测字段、V2 市电证据规则、独立市电/SOC 确认、缓存过期、连接代次隔离、关机演练。
- 原生 Protobuf MQTT 报文及 BLE 解密后的内层报文解码；字段表来自原仓库 JSON，并提供可重复生成脚本。暂不处理 MQTT JSON quotaMap fallback、重复数组/字符串、未知的私有消息。
- BLE 帧 CRC8/CRC16、分包/粘包、0x13 XOR；尚未实现 BLE 连接、ECDH/AES 或握手。
- 原生 UDP 心跳监听（兼容 V2 hb 格式、来源地址限制、可选 token），以及 Windows GetSystemPowerStatus 本地 UPS/系统电池读取。不保证 Windows 上的电池是 RIVER3。
- CLI 状态输出保持 river3_status v1 字段形状；离线回放使用合成时间，真实数据源使用 epoch 时间。
- 只模拟关机，不执行系统关机，不可替代现有 V2 自动保护。

## 构建与使用

    cargo test --manifest-path rust/Cargo.toml --locked
    cargo build --release --manifest-path rust/Cargo.toml --locked

    cargo run --manifest-path rust/Cargo.toml -- replay --simulate-shutdown < rust/examples/outage.csv
    cargo run --manifest-path rust/Cargo.toml -- replay-frames < rust/examples/mqtt.frames
    cargo run --manifest-path rust/Cargo.toml -- heartbeat 0.0.0.0:9999 3 192.168.1.50
    cargo run --manifest-path rust/Cargo.toml -- local --once

PowerShell 使用 Get-Content rust/examples/mqtt.frames | cargo run --manifest-path rust/Cargo.toml -- replay-frames。
心跳 token 可通过 RIVER3_HEARTBEAT_TOKEN 环境变量设置；该 token 是兼容旧协议的明文校验，不是加密认证，不要暴露监听端口到公网。
local 仅 Windows 支持。heartbeat 无 SOC，不能作为真实关机依据。使用现有 V2 作为生产 UPS 保护。

## 协议和设计边界

replay 每字段 value@receipt_ms，空字段为缺失；replay-frames 每行 now_ms generation encoding payload，encoding 支持 mqtt-base64、mqtt-hex、ble-inner-hex。时间戳为同一单调时钟；连接重建时丢弃缓存。当前字段为标量投影，协议未知字段按 wire type 跳过，截断或不合法 wire 严格拒绝。静态别名按 V2 规则和字段表生成，等长别名采用确定的字典序；不涵盖任意 JSON 原始字段。
原始抓包如含账号设备 SN 等信息，应保存在本地，不提交个人数据。
生成表：python rust/tools/generate_schema.py（开发期工具，运行时不依赖 Python）。

## 未完成的 V3 里程碑

1. 原生 App 登录/TLS MQTT 与重连，BLE 安全握手、OpenAPI、DPAPI 迁移；对真实帧和 V2 进行差分测试。
2. Daemon 统一异步 I/O、跨进程互斥、权限隔离 IPC、原子配置与关机租约/重启接管。执行真实关机前必须用新鲜的设备证据、配置修订检查和命令锁重新验证。
3. 迁移告警分级、通知、历史存储、托盘与精密仪表 GUI；Windows 安装/更新，资源占用与长稳测试。

当前心跳在线只否决关机演练，不直接推进设备确认恢复；过期字段不作为新证据。V2 仍是完整产品，V3 是迁移过程中的独立实现，尚未达到功能等价。

## 原生 App MQTT（独立实验二进制）

`cloud/` 新增 App 登录、凭据获取、TLS MQTT 订阅和重连；复用上面的领域核心。详见 cloud/README.md。仍需实际账号和设备验收，尚未迁移 BLE 握手或实际关机执行器。
