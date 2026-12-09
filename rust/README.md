# River3Monitor Rust experiment (V2)
基线：fix/v2.2.0-shutdown-safety @ 761944238b952b1025701c7727187c3c6ce024f8。不是 v1-legacy。

## 本轮范围
独立、零第三方依赖的 Rust 领域核心 + 离线回放 CLI。旧 Python 文件不修改。不是可替换现有监控的完整产品。

- grid：迁移 V2 grid_observation 的证据字段、显式规则、冲突判定、光伏扣除、充电上限歧义；输入字段附带单调时钟接收时间。
- monitor：分离市电与 SOC 新鲜度，按连接代次隔离证据，冷启动停电需确认，缓存不能累加确认，过期字段失效；公共 API、单独心跳源与在线心跳否决关机演练。
- replay：逐行输入时间戳化归一化遥测，输出原 river3_status v1 JSON 字段和独立事件。回放 ts 为合成时间，不是生产 epoch。
- tests：依据 V2 源码迁移关键行为用例，并加字段过期、连接代次、演练回放用例。不是全量 Python 行为等价测试。

## 验证
在仓库根目录执行：

    cargo test --manifest-path rust/Cargo.toml --locked
    cargo build --release --manifest-path rust/Cargo.toml --locked
    cargo run --manifest-path rust/Cargo.toml -- replay --simulate-shutdown < rust/examples/outage.csv

PowerShell 回放：
    Get-Content rust/examples/outage.csv | cargo run --manifest-path rust/Cargo.toml -- replay --simulate-shutdown

每个遥测字段为 value@receipt_ms；空字段表示缺失。source 与 generation 标识连接生命周期；hb_online 仅为外部在线否决标志。适配器必须在重连后清除旧字段，并以同一单调时钟标记实际接收时间。

## 有意保留的差异和未迁移内容
- 心跳否决清空关机证据，但本原型不把心跳直接计作市电恢复样本；回放以设备新证据推进显示状态。
- 仅模拟关机意图；没有系统执行器、跨进程互斥、配置热加载、持久倒计时租约或执行前二次读取。不可用于真正的 UPS 保护。
- 尚未迁移 BLE 加密握手、MQTT、Protobuf、OpenAPI、USB UPS、真实心跳接收、字段映射/配置、告警分级和历史/GUI/Web/通知。下一阶段先移植实际采集并用记录的原始帧做 Python/Rust 对拍，而不是先做新 GUI。
- 当前证据字段选择沿用 V2 的最新证明字段时间语义；并非所有证明字段均需在同一次消息更新。回放接口仅接受归一化指标。
- 性能、Windows 构建和实际睿3硬件行为需测量，不能以 Rust 语言本身作为性能结论。
