# 睿3（EcoFlow RIVER 3）停电 / 低电量手机推送

> **中国大陆用户注意**：EcoFlow 开放平台（developer.ecoflow.com）的国家/地区列表里**没有中国大陆**（只有香港、澳门、台湾），
> 所以国内账号注册不了开发者平台，`AccessKey` 这条路走不通。
> **请用 `source = "app"`（EcoFlow App 邮箱+密码）或 `source = "local"`（睿3 Plus/Max 接 USB 线）**，两者都不需要注册开放平台。
> 详见第 3 节。
>
> **普通版睿 3（没有 USB-B 口）只能用 `source = "app"`**；`local` 通道仅限 Plus / Max。

把睿 3 当台式机的「类 UPS」使用时，这套脚本负责盯着它：

* **市电一断**（睿 3 切换到电池供电）→ 立刻推手机，附剩余电量与预计可支撑时间；
* **电量跌破门槛**（默认 50% / 30% / 20% / 10% / 5%）→ 每档各推一次，持续偏低时按间隔重复提醒；
* **市电恢复** → 推一条恢复通知，含停电时长；
* **连续读不到数据**（睿 3 关机、Wi-Fi 掉线、接口异常）→ 也会告警，避免「以为在监控其实早就瞎了」。

推送消息长这样：

```
⚠️ 停电：睿3 已切换到电池供电
睿3 供电监控 · 09-13 21:14:37
时间：2026-09-13 21:14:37
剩余电量：94%
预计可支撑：2 小时 55 分钟
台式机仍在供电，请尽快保存工作、必要时关机。
```

---

## 1. 工作原理

```
[方式 A｜推荐] 睿3 ──Wi-Fi──▶ EcoFlow 云 ──App 通道(MQTT+私有协议)──┐
[方式 B]      睿3 ──USB-B 线──▶ Windows UPS 直读 ───────────────────┼─▶ 本脚本(常驻) ──▶ 企业微信/Bark/ntfy/… ──▶ 手机
[方式 C]      睿3 ──Wi-Fi──▶ EcoFlow 云 ──开放平台接口(仅非大陆账号)─┘
```

* 三种取数通道（`config.toml` 里 `ecoflow.source` 切换）：
  * **app**：用 EcoFlow App 的邮箱/密码登录，走 App 同一条 MQTT 通道，实时数据用睿3 私有协议（protobuf）解码。**不需要开发者账号**；
  * **local**：睿 3 Plus / Max 的 USB-B（UPS 通信口）接到电脑后，Windows 直接读「市电是否在线 + 电量」，零云端、秒级；
  * **public**：EcoFlow 开放平台 OpenAPI（AccessKey/SecretKey 签名），**仅限非中国大陆区域账号**；
* 本脚本**只读不写设备**，不会改动睿 3 的任何设置；
* 判断逻辑：交流输入电压 / 交流输入功率 / 充放电状态三者组合判断市电是否还在（见第 6 节）；
* 推送渠道：可同时启用多个，任何一个失败不影响其它；

检测延迟 ≈ `poll_seconds × confirm_samples`，默认 10 秒 × 2 = 约 20 秒内推送（防抖代价，可用参数调快）。

---

## 2. 五分钟快速开始

```powershell
# 安装版：开始菜单 →「睿3 供电监控」，或双击安装目录里的 River3Monitor.exe
# 源码运行：py -3 app\main.py
```

> 需要 Python 3.11 或更高版本（主程序只用标准库，`tomllib` 读配置）。
> 若 `python` 命令指向的是 Microsoft Store 的占位程序，请统一用 `py -3` 启动。

### 2.1 图形界面（推荐，不用手写配置文件）

安装包装好后，从「开始菜单 → 睿3 供电监控」启动，或双击安装目录里的 `River3Monitor.exe`。
界面按功能分成 8 页，第一次用照下面 5 步走一遍就行：

| 步骤 | 做什么 |
| --- | --- |
| **1. 填设备** | 「监控与数据源」页填设备序列号 SN（EcoFlow App → 选中睿3 → 齿轮 → 设备信息 → SN）与 App 账号；只用蓝牙通道时**可以不填账号** |
| **2. 填推送** | 「通知」页选一个渠道（企业微信 / 钉钉 / 飞书 / Server酱 / PushPlus / Bark / ntfy / Telegram / 邮件 SMTP / Webhook），保存后点「发送测试推送」 |
| **3. 定规则** | 「电源保护」页设置低电量告警档位、停电判定、自动安全关机；也可以顺手勾上「迷你悬浮条」，桌面常驻小条看电量 |
| **4. 开监控** | 「状态」页点「开始监控」，电量、功率、曲线、最近事件会实时刷新 |
| **5. 设自启** | 「电源保护」页点「安装开机自启」，登录后自动后台运行（安装包里也能勾选） |

程序和数据都在同一个目录里（安装时可以自己选，例如 `D:\River3Monitor`）：

| 内容 | 位置 |
| --- | --- |
| 配置 | 同目录 `config.toml` |
| 运行日志 | 同目录 `logs\monitor.log` |
| 运行状态 | 同目录 `state\monitor_state.json` |
| 界面异常记录 | 同目录 `logs\gui_error.log` |

卸载程序**不会**删除 `config.toml`、`logs`、`state`，重装后可以接着用。

### 2.2 命令行方式（可选）

```powershell
cd outputs\ecoflow-ups-monitor

py -3 ecoflow_monitor.py selftest      # 离线自检（不联网）
py -3 ecoflow_monitor.py probe         # 测试连接 + 读实时数据 + 发一条测试推送
py -3 ecoflow_monitor.py test-notify   # 只测推送渠道
py -3 ecoflow_monitor.py dump          # 导出一次全部原始字段
py -3 ecoflow_monitor.py run -v        # 正式监控（前台，Ctrl+C 停）
py -3 app\main.py doctor              # 一键体检（不开图形界面）

powershell -ExecutionPolicy Bypass -File .\install_task.ps1        # 装成计划任务后台常驻
powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Status   # 看状态和最近日志
```

---

## 3. 选一条取数通道

### 方式 A（推荐）：EcoFlow App 账号 —— 不需要任何开发者注册

```toml
[ecoflow]
source = "app"
app_email = "你的 EcoFlow App 登录账号：邮箱 或 手机号"
app_password = "密码"
app_area_code = "86"               # 用手机号登录时必填（接口要求，国内填 86）
device_sn = "睿3 的序列号"          # App → 选中睿3 → ⚙ → 设备信息 → SN
app_host = "api-cn.ecoflow.com"    # 账号所属区域，见下表；选错会报「账号不存在或密码错误」
```

> **账号填邮箱还是手机号？** 都支持，脚本会自动识别：
> 含 `@` 就当邮箱提交给 `email` 字段；否则当作手机号，走接口要求 `phone` + `areaCode` 的形式。
> （直接把手号塞进 `email` 字段会被服务端拒绝，报 `Please enter a valid email address`，这是接口的硬校验。）

**区域主机对照**（用哪个取决于你的 App 装的是哪个版本）：

| 账号区域 | `app_host` |
| --- | --- |
| **中国大陆版 App**（国内应用商店下载） | `api-cn.ecoflow.com` |
| 国际 / 美国 | `api.ecoflow.com` |
| 欧洲 | `api-e.ecoflow.com` |
| 亚太 | `api-a.ecoflow.com` |

> 已实测：大陆版 App 账号在 `api-cn.ecoflow.com` 上能正常登录，MQTT 走 `iot-mqtt-cn.ecoflow.com`；
> 同一个账号拿去 `api.ecoflow.com` / `api-e` / `api-a` 都会返回「账号不存在或密码错误」。

原理：脚本用你的 App 账号登录 EcoFlow 云端，拿到 MQTT 凭证后订阅睿 3 的实时数据通道（和手机 App 用的是同一条链路），
再用睿 3 的私有协议（protobuf，字段表已随脚本提供）解码出电量、交流输入功率、充放电状态等。

> **不用去 ecoflow.com / developer.ecoflow.com 做任何操作**：脚本直接用你手机 App 里那套账号密码，
> 既不需要开放平台注册，也不需要在这两个网站上登录。

* 睿 3 的私有协议字段表已经导出成 `river3_fieldmap.json`（可用的 `probe` 命令验证解码是否成功）；
* 若日志提示 `Account doesn't exist or incorrect password`：先用手机 App 确认密码可用；若账号是欧洲区，把 `app_host` 改成 `api-e.ecoflow.com`；
* 这是社区（`tolwi/hassio-ecoflow-cloud`）验证过、支持 River 3 的通道。

### 方式 B：USB 直读（仅睿 3 **Plus / Max**，零云端、秒级）

睿 3 的 **Plus / Max** 版本带一个 USB-B（方形）的 UPS 通信口，插到电脑上后 Windows 会把它识别成 UPS/电池设备，
此时完全不用云端、不用账号，直接读「市电在线 / 电池供电 + 剩余电量」。

```toml
[ecoflow]
source = "local"
```

先跑 `py -3 ecoflow_monitor.py probe`：末尾若显示「Windows 检测到电池/UPS 设备」，说明这条路可用。
**普通版睿 3（无 USB-B 口）不支持这个方式**，请用方式 A。

### 方式 C：开放平台密钥（**仅限非中国大陆账号**）

大陆账号请跳过：开放平台的国家/地区列表里没有中国大陆。

1. 打开 <https://developer.ecoflow.com>（非大陆区域账号）注册登录；
2. 创建应用（Application），拿到 **AccessKey** / **SecretKey**，并把设备 SN 绑定到该应用；
3. 填进 `config.toml` 的 `access_key` / `secret_key`，`source = "public"`。

区域 host 对照：

| 区域 | host |
| --- | --- |
| 中国大陆 / 国际站 | `api.ecoflow.com` |
| 欧洲 | `api-e.ecoflow.com` |
| 亚太 | `api-a.ecoflow.com` |

接口返回 **错误码 8513** 基本就是密钥不对或区域不对，依次换 host 试即可。

---

## 4. 通电调试：确认能识别到「停电」

这一步很关键，务必做一次实测：

```powershell
# ① 市电正常时抓一份数据（app/local/public 三种通道都支持）
py -3 ecoflow_monitor.py dump
# ② 把睿3 的市电输入拔掉（或拉闸），等 10 秒再抓一份
py -3 ecoflow_monitor.py dump
# ③ 对比两份 logs/quota_*.json，看哪个字段从「有值」变成「0」
```

再执行 `py -3 ecoflow_monitor.py probe`，它会直接打印识别结果：

```
· 电量 soc            = 94.0 <- bms_batt_soc
· 交流输入电压 ac_in_vol = 224.0 <- plug_in_info_ac_in_vol
· 交流输入功率 ac_in_w   = 300.0 <- pow_get_ac_in
· 电池状态 chg_state     = 2（0 空闲 / 1 放电 / 2 充电）
· 市电判断结果：市电正常（AC 供电中）
```

用 app 通道时，`probe` 会先登录云端、连上 MQTT、等最多 40 秒收实时数据（这段时间里你可以拔一下市电，看字段和判断结果怎么变）。
若显示「MQTT 收到 N 条消息，成功解出 0 条」，把 `logs/` 里的原始报文发我，或先确认 `river3_fieldmap.json` 是否和脚本放在同一目录。

**通电状态下应显示「市电正常」，拔电后应显示「市电中断」**（拔电后 `ac_in_vol` 一般为 0、`chg_state` 变成 1）。

如果识别不出字段（显示「未识别」或「无法判断」），把 `logs/quota_*.json` 里的键名告诉我，我按你的实际固件字段名补一条映射规则；也可以在 `config.toml` 里把 `grid_rule` 固定成 `ac_vol` / `ac_power` / `chg_state` 逐个试。

---

## 5. 配置推送渠道

在 `config.toml` 的 `[push] channels` 里写要启用的渠道名（可多选），然后填对应段落。

| 渠道名 | 适合 | 怎么拿参数 |
| --- | --- | --- |
| `wecom` | 国内首选，免费、秒到 | 企业微信群 → 群设置 → 群机器人 → 添加 → 复制 Webhook 填 `push.wecom.webhook` |
| `dingtalk` | 国内常用 | 钉钉群 → 群设置 → 智能群助手 → 自定义机器人；安全设置若用「自定义关键词」，把关键词填到 `push.dingtalk.keyword` |
| `feishu` | 飞书用户 | 飞书群 → 设置 → 群机器人 → 自定义机器人 → 复制 Webhook |
| `serverchan` | 推到微信 | <https://sct.ftqq.com> 微信扫码登录后拿 SendKey |
| `pushplus` | 推到微信 | <https://www.pushplus.plus> 拿 token |
| `bark` | iOS，支持响铃/即时通知 | Bark App 首页推送地址里的那串 key 填 `push.bark.key` |
| `ntfy` | Android / 自建 | `topic` 改成只有你知道的随机串；官方服务器 `https://ntfy.sh`，也可自建 |
| `telegram` | 有梯子 | @BotFather 建 bot 拿 `bot_token`，`chat_id` 用 @userinfobot 查 |
| `webhook` | 接自建服务 | 收到 `POST JSON {source, kind, title, text}` |
| `windows_toast` | 电脑还开着时桌面上直接弹 | `[push.windows_toast] enabled = true`；计划任务/后台运行时也能弹 |
| `smtp` | **邮件推送**（任何手机都能收，不需要装 App / 不用注册第三方） | 见下面「邮件推送怎么配」 |
| `console` | 调试 | 只打印到控制台和日志 |

### 邮件推送怎么配（`[push.smtp]`）

```toml
[push]
channels = ["wecom", "smtp"]      # 想用就加进 channels

[push.smtp]
host = "smtp.qq.com"
port = 465
security = "ssl"          # ssl(465) / starttls(587、25) / none(仅本地测试)
username = "你的邮箱@qq.com"
password = "授权码"        # ⚠️ 国内邮箱要用「授权码」，不是登录密码
from = ""                 # 留空 = 用 username
to = "你自己的邮箱@qq.com, 家人邮箱@example.com"   # 多收件人用逗号分隔
subject_prefix = "[睿3 监控] "
```

常见邮箱参数：

| 邮箱 | 服务器 | 端口 | 加密 | 密码填什么 |
| --- | --- | --- | --- | --- |
| QQ 邮箱 | `smtp.qq.com` | 465 | `ssl` | 设置 → 账户 → 开启 POP3/SMTP 服务后生成的**授权码** |
| 163 邮箱 | `smtp.163.com` | 465 | `ssl` | 设置 → POP3/SMTP/IMAP → 开启后生成的**授权码** |
| 企业微信邮箱 | `smtp.exmail.qq.com` | 465 | `ssl` | 邮箱密码（或管理后台设置的客户端专用密码） |
| Gmail | `smtp.gmail.com` | 587 | `starttls` | Google 账号的**应用专用密码** |
| Outlook / Office365 | `smtp.office365.com` | 587 | `starttls` | 账号密码（若开了两步验证需用应用密码） |

> 验证方式：界面第 2 页勾「邮件推送（SMTP）」填好参数 → 保存 → 点「🔔 发送测试推送」，
> 或在命令行跑 `py -3 ecoflow_monitor.py test-notify`。发不出去时日志会明确告诉你是不是授权码问题。

改完执行一次渠道测试：

```powershell
py -3 ecoflow_monitor.py test-notify
```

推荐组合：**`wecom`（或 `feishu`） + `ntfy`/`bark`**。企业微信群机器人不用额外装 App，实测最省事；ntfy/Bark 用来在手机上持续响铃提醒。

---

## 6. 停电是怎么判断出来的（防误报设计）

`grid_rule = "auto"` 时的优先级（顺序原因见下）：

1. **本机 USB-UPS 直读**（`local` 通道）：`ACLineStatus` 直接告诉你市电在不在，最可靠；
2. **交流输入功率 + 充放电状态**：功率 > `ac_power_threshold`（默认 5 W）→ 市电在；
   功率 ≈ 0 且状态是「放电」→ 停电；功率 ≈ 0 但状态是「空闲/充电」→ 市电在（充满后停充就长这样）；
3. **交流输入电压**（仅在没有功率/状态字段时兜底）：低于 `ac_vol_threshold`（默认 100 V）→ 停电；
4. 只有状态 → 状态不是「放电」就算市电在；
5. 只有输入总功率。

为什么把「功率+状态」放在电压前面？睿 3 的实测经验（社区多台设备确认）是：

* `plug_in_info_ac_in_vol` **在部分固件上根本不刷新**，会一直停在旧值（甚至是 0 V），拿它当第一判据会漏报或误报；
* 而 `pow_get_ac_in` / `bms_chg_dsg_state` 这两个字段每次上报都带值（协议里是显式存在性），**包括 0**，所以最可信；
* 还有一个特殊状态：如果你设了充电上限（比如 80%），当电量**高于上限**时，设备会一边插着市电一边用电池带负载 —— 表现为「0 W 输入 + 放电」，和真停电一模一样。
  脚本用 `cms_max_chg_soc`（充电上限）识别这种情况：电量高于上限 +1% 时，「0 W + 放电」判为**市电仍在**。

其它防误报 / 防漏报机制：

* `confirm_samples`：连续 N 次采样都判定异常才推送，瞬时抖动不报警；
* **状态机只在边沿推送**：一直停电不会每 10 秒刷屏，只按 `repeat_outage_minutes` 定期播报当前电量；
* 低电量分档 + 滞回：跌到 50% 推一次，回升到 53% 以上才允许再次提醒该档；
* 状态持久化到 `state/monitor_state.json`：进程重启后不会因为状态丢失而重复告警；
* 读取失败单独计数并单独告警，不会冒充「停电」。

---

## 7. 常驻运行

### 7.1 先做这三件事（拿睿 3 当台式机 UPS 的必做项）

都是社区在多台睿 3 上踩过的坑，做完再装后台服务：

1. **打开「插座状态记忆 / AC 常开」**（App → 睿3 → 设置里的类似项）。
   出厂默认是**关**的：一旦睿 3 自身断过电（电池耗尽、误关机、固件升级），交流插座会保持关闭状态，
   必须人工在 App 里再打开——也就是说「市电来了，但电脑不会自己亮」。开着它，睿 3 重新上电后会恢复插座状态。
2. **不要带载升级睿 3 固件**：升级过程会直接切断交流输出，等于给你的电脑来一次硬断电。先让电脑改插墙上，升级完再插回来。
3. **设好放电下限**（App 里的最低放电电量，例如 20%）。睿 3 到下限就会切断输出，脚本的低电量阈值要设在下限之上
   （默认 50/30/20/10/5 一般够用；如果你把下限设到 20%，可以把 5% 那档去掉，避免刷屏）。

另外，App 里显示的「剩余可用时间」是**按 0% 算的**，比实际可用时间虚高（它不考虑你的放电下限）；
脚本推送里的「预计可支撑」直接取自设备上报值，只作参考。

```powershell
# 登录后自动启动（推荐，桌面通知也能弹）
powershell -ExecutionPolicy Bypass -File .\install_task.ps1

# 开机就启动（不登录也跑，用 SYSTEM 身份）
powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -AtStartup

# 看状态 + 最近日志
powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Status

# 重启监控进程
powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Restart

# 卸载
powershell -ExecutionPolicy Bypass -File .\install_task.ps1 -Remove
```

安装脚本已经显式设置了 **「使用电池时也继续运行」「切换到电池时不停止」**——如果睿 3 被 Windows 识别成 UPS 设备，默认设置会在停电瞬间把任务停掉，恰好错过告警。

后台运行时用 `pythonw.exe`，不弹黑框；日志写在 `logs/monitor.log`（超过 5 MB 自动轮转一份 `.1`）。

---

## 8. 参数速查（`config.toml`）

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `ecoflow.source` | auto | 取数通道：app / local / public / auto |
| `ecoflow.app_email` / `app_password` | 空 | App 账号（app 通道必填） |
| `ecoflow.app_host` | 同 host | App 通道接口主机（欧洲账号填 api-e.ecoflow.com） |
| `ecoflow.app_area_code` | 86 | 手机号登录时的区号 |
| `ecoflow.device_sn` | 空 | 睿3 序列号（app/local 通道必填） |
| `push.smtp.*` | 空 | 邮件推送（host/port/security/username/password/to） |
| `poll_seconds` | 10 | 轮询间隔（秒），下限 3 |
| `capacity_wh` | 245 | 电池容量，用于估算「还能撑多久」 |
| `auto_safe_threshold` | true | 最低告警档低于设备放电下限时，自动补一个「下限+5%」的档 |
| `confirm_samples` | 2 | 连续多少次异常才推送 |
| `grid_rule` | auto | 判断规则：auto / ac_vol / ac_power / chg_state |
| `ac_vol_threshold` | 100 | 交流输入电压低于该值算停电（V） |
| `low_battery_thresholds` | [50,30,20,10] | 低电量分档（%），每档推一次。睿3 放电下限是 5%，设成更低没有意义（程序会自动补一档，多为 10%） |
| `low_battery_only_on_outage` | true | 只在停电时提醒低电量 |
| `repeat_low_battery_minutes` | 10 | 持续偏低时重复提醒间隔（0=不重复） |
| `repeat_outage_minutes` | 30 | 停电期间定期播报电量（0=不重复） |
| `notify_recovery` | true | 市电恢复是否推送 |
| `notify_device_offline_after` | 5 | 连续 N 次读不到数据告警（0=关闭） |
| `quiet_hours` | 空 | 安静时段，如 `"23:30-07:00"`，期间只推停电与 ≤`quiet_hours_min_soc` 的紧急提醒 |
| `notify_on_start` | false | 启动时推一条「已启动」 |
| `ui.mini_bar` | false | 迷你悬浮条（桌面置顶小条，见 §13.2） |
| `ui.mini_bar_pos` | 空 | 迷你悬浮条位置 `"x,y"`，拖动后自动记录 |
| `ui.theme` / `ui.effects` | auto / smooth | 主题与窗口特效（「关于与诊断」页里改） |

---

## 9. 常见问题

**Q：中国大陆账号为什么注册不了开放平台？**
开放平台（developer.ecoflow.com）的「Select your country or region」列表里只有 Hong Kong SAR China / Macao SAR China / Taiwan, China，
**没有中国大陆**，因此大陆账号拿不到 AccessKey。这不是操作问题，是平台区域限制。
**改用 `source = "app"`（App 邮箱+密码）即可**，这条路国内账号可以正常使用。

**Q：`probe` 报 8513？**
那是开放平台通道（`public`）的问题：密钥不对，或密钥区域和 `host` 不一致。依次试 `api.ecoflow.com`、`api-e.ecoflow.com`、`api-a.ecoflow.com`；大陆账号请直接改用 `app` 通道。

**Q：app 通道提示 `Account doesn't exist or incorrect password`？**
① 先在手机 App 里确认邮箱/密码（注意 App 可能用的是手机号注册，那就用绑定邮箱登录）；
② 账号是欧洲区的话，把 `app_host` 改成 `api-e.ecoflow.com`；
③ 确认这台电脑能访问 EcoFlow 云端。

**Q：报 `Please enter a valid email address`（错误码 2025）？**
说明把手机号填到了邮箱字段上。现在的脚本会自动区分：账号不含 `@` 就走 `phone` + `areaCode`。
如果你看到这个报错，确认 `app_area_code` 填了（国内 `86`），并且账号是完整的手机号（可带空格或 `+86`，脚本会清洗）。

**Q：登录报「账号不存在或密码错误」，但 App 里能正常登录？**
九成是**区域不对**：大陆版 App 账号必须用 `app_host = "api-cn.ecoflow.com"`（实测确认）。
另外注意区号栏只填 `86`，不要把整串号码填进去（脚本也会自动纠正）。

**Q：睿3 基础版上报了哪些字段？（实测记录）**

| 报文 | 字段 | 频率 |
| --- | --- | --- |
| `func254_id21` DisplayPropertyUpload | `pow_get_ac_in` / `pow_in_sum_w` / `pow_out_sum_w` / `pow_get_ac_out` / `bms_chg_rem_time` | ~2 秒 |
| `func32_id50` BMSHeartBeatReport | `f32_show_soc`（电量）/ `soc` / `act_soc` / `chg_dsg_state`（0 空闲、1 放电）/ `remain_time` / `full_cap` … | ~9 秒 |
| `func32_id2` CMSHeartBeatReport | `cms_max_chg_soc`（充电上限）/ `cms_min_dsg_soc`（放电下限）等 | ~9 秒 |

注意：**基础版不上报 `plug_in_info_ac_in_vol`（交流输入电压）**，所以判断市电靠「交流输入功率 + 充放电状态」——
这正是脚本 `grid_rule = "auto"` 的默认行为。设备自带的 `remain_time` 单位不可靠，
告警里的「预计可支撑」是脚本按 `capacity_wh` + 当前输出功率自算的。

**Q：app 通道连上了，但一直「成功解出 0 条」？**
说明收到了报文但没解开。请确认 `river3_fieldmap.json` 与脚本同目录（`probe` 会打印「协议字段表：已加载/缺失」），
并把日志里的原始报文（base64 前缀）发我，我按你的固件版本补映射。

**Q：普通版睿 3 到底能不能本地读？**
不能。带 USB-B UPS 通信口的是 **睿 3 Plus / 睿 3 Max**；普通版睿 3 既没有 HID 也没有 NUT 支持，
只能走云端（`app` 通道）。`probe` 会告诉你本机有没有检测到 UPS 设备。

**Q：普通版睿 3，`app` 通道也连不上怎么办？**
依次试：① `app_email` 填手机号；② `app_host` 换 `api-e.ecoflow.com`；③ 换台网络环境正常的机器试。
都不行的话还有两条兜底：本地 BLE 直连（睿 3 支持 BLE，我可以把这条通道也做进脚本），
或者买个 ESP32 + 墙插 USB 充电头做「市电心跳」（秒级、无需 EcoFlow 云端；但拿不到电量）。

**Q：提示「没有可用于判断市电状态的字段」？**
`dump` 导出 JSON 后看键名，按 `KEY_CANDIDATES` 的写法补一条正则即可（文件里的 `KEY_CANDIDATES` 集中定义了所有字段匹配规则）。

**Q：备选方案有哪些？**
1. **本地 UPS 方案（零延迟、不用云）**：如果你把睿 3 用 USB 数据口接到电脑、Windows 能识别成 UPS/电池，那么 `GetSystemPowerStatus` 直接就有「交流是否在线 + 剩余电量」。先跑 `py -3 ecoflow_monitor.py probe`，末尾会打印本机有没有电池/UPS 设备——有的话这条路最稳，也不需要任何密钥。
2. **Home Assistant + tolwi/hassio-ecoflow-cloud**：社区集成，River 3 用它 + App 账号已在真实设备上验证；再配 HA 自动化 + 手机 App 推送（不想自己跑脚本的可以走这条）。
3. **市电心跳小硬件**：ESP32/ESP8266 + 一个插在墙上的 USB 充电头，每秒向电脑发心跳，断网即判停电——完全不依赖 EcoFlow，秒级；缺点是要买硬件，而且拿不到睿 3 的电量（低电量提醒仍需方案 1/2）。
4. **换用官方明确支持的机型**（如 Delta 3 / Delta 2 系列），开放平台文档齐全。

**Q：停电了但没收到推送？**
按顺序自查：① 睿 3 是否还在上报（遥控器/App 里能看到实时数据）；② 电脑是否开着且联网（脚本跑在电脑上，电脑断电就等于监控停了——这也是为什么建议插在睿 3 上）；③ 看 `logs/monitor.log` 有没有「检测到停电」；④ `test-notify` 单独测推送渠道。

**Q：想更快（1~2 秒级）？**
把 `poll_seconds` 调到 3、`confirm_samples` 调成 1（代价是抗抖动变差）；或改用开放平台的 MQTT 订阅（需要额外依赖 `paho-mqtt`，本机当前没有 pip，可先 `py -3 -m ensurepip` 再装）。默认 10 秒已经够「及时」了。

**Q：接口会不会限频？**
默认 10 秒一次 ≈ 8640 次/天。若日志出现限频类报错，把 `poll_seconds` 调到 20~30 秒即可。

**Q：能不能顺便让台式机自动安全关机？**
可以，但属于另一个话题：在收到「低电量」通知后由你自己决定，或者在脚本里加一段调用 `shutdown /s /t 60` 的逻辑（需要把脚本改成触发关闭）。需要的话告诉我，我加一个可选开关。

---

## 10. 蓝牙扫描 / 连接（诊断用）

官方 App 靠蓝牙直连设备，所以脚本也提供同样的「找设备」能力，用来排查「设备到底在不在附近、有没有被手机占着连接」。

### 命令行

```powershell
py -3 ble_tool.py install                                   # 一键安装蓝牙库 bleak
py -3 ble_tool.py scan --seconds 8                          # 扫描，标出哪台是 EcoFlow
py -3 ble_tool.py info --name EF-R3 --observe 8             # 连接并列出服务/特征值
py -3 ble_tool.py info --address E4:B3:23:XX:XX:XX          # 也可以直接给地址
```

实测输出（你的睿3）：

```
 ★ EF-R3XXXXXX          E4:B3:23:XX:XX:XX  RSSI -36  River 3（睿3，Type 7 加密）
```

连接后能看到 3 个服务：`00001800`（GAP）、`00001801`（GATT）、`00000001`（EcoFlow 数据通道：写入 `00000002`、通知 `00000003`），设备名 `Ecoflow-dev`。

### 图形界面

「蓝牙工具」页：**扫描蓝牙设备** → 选中睿3 那行 → **只枚举服务（诊断）**（详细输出在「日志」页）→ 需要的话点 **记住选中设备**（写入 `config.toml` 的 `[ble]` 段）；
想验证能不能真读到数据，点 **用蓝牙读一次（12 秒）**（只读，不做绑定）。

### 为什么它不能替代云端取数（重要）

睿3（SN 前缀 `R651`）属于 **Type 7 加密**：需要先做 SECP160r1 的 ECDH 密钥交换，再用**官方 App 里的密钥表**推导会话密钥，之后才能收到加密的 protobuf 遥测（电量、功率等）。
社区实现还明确警告：对未绑定设备会自动执行 bind 命令（`0x35:85`）写入新的 user hash，**可能导致官方 App 之后无法再连这台设备**（要恢复得做工厂重置）。

本程序只做**只读取数**：完成 ECDH 握手与会话密钥推导后读遥测，**绝不发送绑定命令 `0x35:85`**（它会把新的 user hash 写进设备，社区明确警告会导致官方 App 之后连不上，要工厂重置才能恢复）：

| 能力 | 状态 |
| --- | --- |
| 扫描、识别睿3、读信号强度 | ✅ 可用 |
| 连接、列服务/特征值、读设备名 | ✅ 可用 |
| 蓝牙直读电量/功率（Type 7 加密遥测） | ✅ 可用（只读、不绑定，见 §12） |

要做到「完全不用云端」，有两条路（也可以都用）：
1. **蓝牙直读**：`source = "ble"`（或 `auto`），本地取数、断网可用，见 §12；
2. **市电心跳小硬件**（ESP32 + 墙插 USB 充电头）：秒级停电检测，见 §11。

---

## 11. 市电心跳：秒级停电检测（可选，不用云端）

**先说为什么要用这个**：智能插座那条路走不通——它自己也靠市电供电，停电时**一起断电、一起断网**，你只能去云端轮询它的在线状态，又慢又容易被 WiFi 抖动误判。

心跳方案反过来利用这一点：**沉默就是信号**。

```
       市电插座                局域网（不需要互联网）
  ┌──────────────┐            UDP 每秒 1 个包
  │ 小设备        │ ─────────────────────────────▶ ┌───────────────┐
  │ (ESP32/旧手机)│                                │ 台式机        │
  └──────────────┘                                │ (在睿3 上供电)│
   市电一断 → 它立刻没电 → 心跳消失 → 电脑 1~3 秒判定停电 → 推手机
```

要点：
* 发心跳的设备**必须在市电上**（不能插在睿3 上）；
* 电脑必须在睿3 上（停电时它活着，才能报警）；
* 只走局域网，**公网断了也照常工作**，不需要任何账号和云服务。

### 启用步骤

1. 找一台能一直开着、且插在**市电插座**上的设备：ESP32/ESP8266（10~20 元 + 一个 USB 充电头）、旧安卓手机（装个能定时发 UDP 的工具也行）、树莓派、旧笔记本、甚至另一台电脑。
2. 在那台设备上跑发送端：

```powershell
# 有 Python 的设备（把 <本机IP> 换成跑监控那台电脑的局域网 IP）
py -3 hb_sender.py --host <本机IP> --port 9999

# Windows 设备（不装 Python 也行）
powershell -ExecutionPolicy Bypass -File .\hb_sender.ps1 -Server <本机IP> -Port 9999
```

   ESP8266/ESP32 用 [`esp8266_heartbeat.ino`](esp8266_heartbeat.ino)（改 4 个常量后上传即可）。
3. 在界面「监控与数据源」页把 **取数通道** 改成「只用市电心跳」，保存（端口 / 超时用默认 9999 / 3 秒；
   要改就编辑 `config.toml` 的 `[heartbeat]` 段）。
   只想让心跳**辅助**判断（电量仍走云端/蓝牙）：取数通道保持 `auto`，把 `[heartbeat] enabled = true` 即可。
4. 验证（在本机自测整条链路）：

```powershell
py -3 ecoflow_monitor.py heartbeat-send --host 127.0.0.1 --port 9999 --seconds 60   # 本机充当"墙上那台设备"
```

   界面「状态」页先点 **开始监控**；日志里会出现「市电心跳：有信号」；
   **把这个发送进程关掉**（或等它 60 秒结束），1~3 秒后就会收到「⚠️ 停电」；
   重新发起心跳则收到「✅ 市电已恢复」。

### 实测结果（本机已验证）

```
22:24:47  INFO  收到了来自 127.0.0.1 的市电心跳
22:24:47  INFO  市电心跳：有信号（市电在线）（云端功率 240 W，心跳包累计 1 个）
22:25:02  WARN  市电心跳：已静默 → 判定停电（云端功率 230 W，心跳包累计 14 个）
22:25:03  WARN  检测到停电：市电中断，已切换电池供电（电量 93%）
22:25:03  INFO  【⚠️ 停电：睿3 已切换到电池供电】   ← 已推送
22:25:16  INFO  【✅ 市电已恢复（睿3 回到电池…）】   ← 心跳回来后推送，停电时长 13 秒
```

**与云端通道的关系**：两者可以同时用（推荐）。

* 云端（app 通道）负责**电量、功率**，以及心跳缺失时的兜底判断；
* 心跳负责**秒级**的市电通断判断——只要心跳有结论，就以心跳为准（云端 2~9 秒一报，慢一拍）；
* 心跳一直没收到过包时**不会**拿它判断（避免「没配发送端」被误判成停电）。

### 各方案对比

| 方案 | 停电检测速度 | 需要买硬件 | 需要云端/账号 | 能拿到电量 |
| --- | --- | --- | --- | --- |
| 现在这套（App 云端通道） | 约 10~20 秒 | 不用 | 需要（已在用） | ✅ |
| + 市电心跳 | **1~3 秒** | 10~20 元（可选，有闲置设备就不用买） | 心跳不需要，电量仍走云端 | ✅（来自云端） |
| 只用心跳（`source = "heartbeat"`） | 1~3 秒 | 同上 | **完全不需要** | ❌ 拿不到 |
| 智能插座 | 慢且不可靠（自己一起断电断网） | 要买 | 需要 | ❌ |
| 蓝牙直读 | 秒级 | 不用 | 不需要 | ✅（Type 7 已打通，见 §12） |

---

## 12. 蓝牙直读数据源（本地取数，断网也能用）

第 10 节解释了早期「为什么蓝牙读不到数据」——**这条通道已经打通**（Type 7 加密协议已实现，只读、不绑定）。

* `source = "ble"`：只用蓝牙；
* `source = "auto"`（推荐）：配好蓝牙就优先用蓝牙（本地、快、不依赖网络），
  蓝牙 60 秒拿不到数据会自动回退到 App 云端通道。

```toml
[ecoflow]
source = "auto"
device_sn = "R651XXXXXXXXXXXX"     # 蓝牙认证必须用完整序列号

[ble]
enabled = true
address = "E4:B3:23:XX:XX:XX"      # 界面「蓝牙工具」页扫描后点「记住选中设备」会自动写入
user_id = ""                        # 留空 = 自动云端获取并缓存（state/ble_user_id.txt）
```

### 实测数据（你的睿3，市电断开、正在给电脑供电时）

```
遥测：电量 18.0% · 输出 102.0 W · 输入 0.0 W（交流 0.0 W）· 放电中 · 剩余 23 分钟 · 电芯 38℃
采样：市电=中断 电量=18.0 AC压=None AC功率=0.0 状态=1
→ 判定「市电中断」，并触发低电量通知
```

BLE 能读到的关键字段（字段号已按官方 `ef_river3.proto` 核对）：

| 字段 | 含义 | 备注 |
| --- | --- | --- |
| `bms_batt_soc` / `cms_batt_soc` | 电量 % | 实测与机身屏幕一致 |
| `pow_get_ac_in` / `pow_in_sum_w` | 交流输入 / 输入总功率 | 断市电时=0 |
| `pow_out_sum_w` / `pow_get_ac_out` | 输出功率 | 交流输出为负号 |
| `bms_chg_dsg_state` | 0 空闲 / 1 放电 / 2 充电 | 判停电的关键 |
| `bms_dsg_rem_time` | 设备估算的剩余分钟 | |
| `cms_max_chg_soc` / `cms_min_dsg_soc` | 充/放电上下限 | |
| `bms_min/max_cell_temp`、`cms_batt_soh` | 电芯温度、健康度 | |
| `output_power_off_memory` | 插座状态记忆 | 停电后能否自动恢复输出 |

> ⚠️ 社区流传的那份 BLE 字段表有两处是错的（本项目已弃用）：字段 8 是「备用启动电量」不是 SOC，
> 字段 211 是「交流输出频率 50 Hz」不是 LCD 电量——所以才会出现「一部分对、一部分不对」。

### 安全边界（重要）

* **只读**：只发 ECDH 公钥、会话密钥请求、认证状态查询、认证、时间同步；
* **绝不发送绑定命令 `0x35:85`**（它会把新用户写进设备、可能让官方 App 连不上）。
  如果设备返回「需要先绑定」，程序会停下来提示，不会擅自绑定；
* 你的设备本来就绑在你的账号上，认证用的是 `MD5(你的 userId + 序列号)`，**实测不需要绑定**（认证返回 0x00 成功）；
* 收到普通报文时按协议要求做「原样回执」（交换 src/dst），这是协议规定，不含任何设置指令。

### 注意事项

1. BLE 一般只允许**一个连接**：官方 App 打开并连着设备时，电脑这边会连不上（反之亦然）；
2. 距离 5~10 米内可靠（穿墙会变差）；
3. Windows 蓝牙适配器休眠/重启后偶尔失效，程序会自动重连（日志里能看到重连次数）；
4. 首次需要联网获取 `userId`，之后会缓存，**断网也能独立认证**；
5. 依赖：`py -3 -m pip install bleak cryptography`。

---

## 13. B 组增强功能（本轮新增）

### 13.1 低电量自动安全关机（默认关闭）

```toml
[safety]
auto_shutdown = true
shutdown_at_soc = 10      # 停电中电量跌到 10% 就准备关机
grace_seconds = 60        # 倒计时 60 秒，留出保存时间
only_on_outage = true     # 只在停电时触发（市电正常不关）
command = ""              # 留空用系统 shutdown，也可自定义命令（支持 {seconds}）
```

触发时会先推送一条提醒，再执行 `shutdown /s /t 60`；**想取消**：`py -3 ecoflow_monitor.py cancel-shutdown`（等价 `shutdown /a`）。
好处是电脑在电池耗尽前**干净关机**，避免硬断电丢数据。

### 13.2 迷你悬浮条

界面「电源保护」页 →「桌面小工具」里勾选 **迷你悬浮条**，桌面右下角会出现一条置顶小条：
`🟢 睿3 93% 120 W 剩 79 小时`（🔴 = 停电中，⚪ = 未在监控）。

* **拖动**移动位置（位置记在 `config.toml` 的 `ui.mini_bar_pos`，重启后回到原处）；
* **双击**回到主界面；
* **右键**有菜单：显示主界面 / 开始监控 / 停止监控 / 关闭迷你悬浮条；
* 也可以直接写配置：`[ui] mini_bar = true`；提示文字（悬停可见）里带设备名、通道与更新时间。

### 13.3 历史曲线与统计（新标签页「6 · 历史」）

* 监控每次采样都会追加到 `logs/history.csv`（时间、设备、通道、市电、电量、输入/输出功率、剩余、温度）；
* 「历史」页画最近 24 小时曲线（蓝线=电量、黄柱=输出功率）+ 统计（停电次数/总时长、最低电量、平均/峰值负载）；
* 命令行：`py -3 ecoflow_monitor.py history --hours 24`（可加 `--out 导出.csv`）；
* 每天 `digest_hour` 点还会推一条「昨日小结」（停电次数与时长、最低电量、平均负载、估算用电）。

### 13.4 局域网只读状态页

```toml
[web]
enabled = true
port = 8765
token = ""        # 建议设一个，访问时用 ?t=口令
```

手机浏览器打开 `http://<电脑局域网IP>:8765/` 就能看电量/功率/状态/6 小时曲线，**只读、无任何写操作**。
电脑上查 IP：`ipconfig` 里的 IPv4 地址。

### 13.5 配置加密（Windows DPAPI）

`config.toml` 里的密码/密钥可以加密存储（只有本机当前 Windows 用户能解开）：

```powershell
py -3 ecoflow_monitor.py encrypt-config     # 就地加密（先自动备份 config.toml.bak）
py -3 ecoflow_monitor.py encrypt-config --decrypt   # 需要时改回明文
```

程序读取时会自动解密，界面保存时也会保持加密状态。换电脑/换 Windows 用户后解不开，需要重填。

### 13.6 多设备

```toml
[[device]]
name = "阳台 Delta 3"
source = "app"          # 额外设备目前支持 app（同账号下的其它设备）
sn = "P231ZE1CDJ4F0223"
```

主设备仍由 `[ecoflow]` 段决定；额外设备各自独立判定与告警，通知标题会带 `[设备名]` 前缀，历史记录也按设备分开。

### 13.7 体检与自愈

```powershell
py -3 ecoflow_monitor.py doctor          # 体检（含实发测试推送）
py -3 ecoflow_monitor.py doctor --fix    # 顺手自动修：清理过期文件、补齐配置项、重启未运行的计划任务
```

---

## 14. 目录结构

```
ecoflow-ups-monitor/
├── app/                       # 图形界面（PySide6 + QFluentWidgets，8 个页面）
├── River3Monitor.exe          # 打包后的主程序（源码运行用 app/main.py）
├── ecoflow_monitor.py        # 主程序（运行期只用标准库）
├── ble_tool.py               # 蓝牙扫描/连接诊断（需要 pip install bleak）
├── ecoflow_ble.py            # 蓝牙直读（Type 7 加密，只读；需要 bleak + cryptography）
├── river3_ble_keydata.b64    # Type 7 会话密钥表（社区逆向自官方 App）
├── hb_sender.py              # 市电心跳发送端（放在墙上的设备上跑）
├── hb_sender.ps1             # 同上，Windows 版（不用 Python）
├── esp8266_heartbeat.ino     # 同上，ESP8266/ESP32 固件（Arduino）
├── river3_fieldmap.json      # 睿3 私有协议字段表（从官方 .proto 导出，用于解码 MQTT 报文）
├── tools_build_fieldmap.py   # 需要用官方 .proto 重新生成字段表时使用（需 pip install protobuf）
├── config.example.toml       # 配置模板（图形界面会自动生成 config.toml，一般用不到它）
├── install_task.ps1          # 计划任务安装/状态/重启/卸载
├── README.md                 # 本文档
├── config.toml               # 你的配置（首次点「保存配置」时生成）
├── state/monitor_state.json  # 运行状态（自动生成，重启不丢状态）
└── logs/                     # monitor.log、dump 出来的原始数据、界面报错日志
```

命令一览：

| 命令 | 作用 |
| --- | --- |
| `py -3 ecoflow_monitor.py selftest` | 离线自检，验证判断逻辑（不需要密钥） |
| `py -3 ecoflow_monitor.py probe` | 联调：登录云端、收实时数据、识别字段、测推送、检查本机 UPS |
| `py -3 ecoflow_monitor.py dump` | 导出一次完整原始数据 |
| `py -3 ecoflow_monitor.py test-notify` | 只测推送渠道 |
| `py -3 ecoflow_monitor.py doctor` | **一键体检**：环境/依赖/配置/设备/推送/自启/档位，逐项给结论 |
| `py -3 ecoflow_monitor.py simulate --script "soc:95,ac:224,s:2;q:3;soc:95,ac:0,s:1"` | 用模拟数据演练通知逻辑 |
| `py -3 ecoflow_monitor.py run -v` | 正式监控 |

---

## 15. 源码运行（开发 / 调试）

```powershell
cd outputs\ecoflow-ups-monitor
py -3 -m pip install -r build\requirements.txt -i https://pypi.tuna.tsinghua.edu.cn/simple

py -3 app\main.py                       # 图形界面（PySide6 + QFluentWidgets）
py -3 app\main.py doctor                # 不开窗口跑体检
py -3 ecoflow_monitor.py run -v         # 纯命令行常驻监控
```

依赖：PySide6-Essentials、PySide6-Fluent-Widgets、PySideSix-Frameless-Window、darkdetect、
bleak、cryptography。国内装不上时加清华/阿里镜像（上面的命令已带）。

---

## 16. 一键打包成 Windows 安装包

在 Windows x64、Python 3.11–3.14 的干净源码目录中构建。本次基线验证环境为 Python 3.14.7；直接依赖版本固定在 `build/requirements.txt`。

```powershell
py -3 -m venv .venv
.\.venv\Scripts\Activate.ps1
.\build\build.bat
```

脚本优先使用已激活的虚拟环境，依次执行：

1. 安装依赖（清华镜像失败时改用阿里云镜像）。
2. 运行完整单元测试和使用示例配置的离线自检。
3. 在干净 PATH 下执行 PyInstaller，生成 `dist\River3Monitor`。
4. 删除产物中的私人配置、日志、状态和测试导出；存在真实配置时，再检查已知敏感值的文本匹配。
5. 使用 Inno Setup 生成 `dist\River3Monitor-<版本>-setup.exe`。

任何必需步骤失败都以非零退出码中止，包括测试失败、缺少安装包编译器和编译失败。缺少真实配置时只能验证净化规则，不能宣称完成真实敏感值匹配。隐私检查的文本扫描不覆盖二进制内容。

源码基线包含 GUI、业务模块、构建脚本、图标、字段映射和 BLE 协议常量表。`config.toml`（包括加密配置）、日志、状态、虚拟环境和构建产物由 `.gitignore` 排除；请勿把私人配置加入版本控制。

Inno Setup 可预先安装，也可通过 `ISCC` 环境变量指定已有编译器路径。脚本仍保留原有安装尝试；最终找不到编译器时返回失败。中文语言文件缺失时会尝试下载，失败则生成英文安装界面。

> 打包必须在**干净的 PATH** 下调用 PyInstaller：若 PATH 里有第三方运行时目录
> （例如某些工具自带的 poppler / node / IDE），PyInstaller 会把它们的 DLL 收进
> `_internal` 并遮蔽系统 DLL，运行时报
> `DLL load failed while importing QtCore`。`build.bat` 已经处理，spec 里也有守卫会直接中止打包。

---

## 17. 安装与卸载

| 项目 | 说明 |
| --- | --- |
| 语言 | 中文安装向导（同时保留英文） |
| 安装目录 | 可自选，默认 `%LOCALAPPDATA%\Programs\River3Monitor`（可选「为所有用户安装」） |
| 快捷方式 | 开始菜单必装；桌面快捷方式可选 |
| 开机自启 | 安装页可勾选（登录后自动后台监控），之后也能在「电源保护」页开关 |
| 卸载 | 只删程序文件，保留 `config.toml` / `logs` / `state` |
| 运行环境 | 不需要装 Python |

---

## 18. 版本记录

### v1.0.1（2026-09-14）

**新增**

* 「迷你悬浮条」：「电源保护」页 →「桌面小工具」勾选即可，桌面置顶小条实时显示
  `🟢 睿3 93% 120 W 剩 7 小时 59 分`；可拖动（位置记进 `config.toml` 的 `ui.mini_bar_pos`）、
  双击回主界面、右键菜单可开始/停止监控或关闭小条（详见 §13.2）。

**修复**

* 「状态」页的**市电输入 / 预计可用**在云端（app）通道下一直是 `--`：以前只有蓝牙通道会打
  `遥测：…` 摘要行，界面是按这行解析的。现在所有通道都打统一摘要行（缺少的字段自动省略）。
* 「预计可用」优先用**按当前负载自算**的续航：设备自报的剩余时间字段在充电 / 空闲时是没意义的残值
  （实测会显示成 80 小时），现在只在放电时采用设备值，其余时候用 `容量 × 可用电量 ÷ 当前负载` 估算。
* 蓝牙 `ble-read`（界面「用蓝牙读一次（12 秒）」也是它）必然抛 `UnboundLocalError`：
  日志器创建在分支之后，分支里却已经用 `log(...)`。
* 安装版（打包后）蓝牙认证总是失败 `0x06 用户哈希不匹配`：`resolve_user_id()` 只去
  「模块自己所在的 `_internal` 目录」找 `config.toml`，那里没有配置 → userId 取到空值。
  现在由调用方传入运行期配置与缓存路径，`[ble] user_id` 留空也能自动从云端取到并缓存到
  `state/ble_user_id.txt`。
* 云端（app）通道启动时偶发 `SUBACK 异常：type=0x3` 把监控进程直接打死
  （计划任务表现为启动即退出、`LastTaskResult=1`）：SUBSCRIBE 之后服务端可能先推在途
  PUBLISH，现在会继续读到 SUBACK；启动失败还会自动重试 3 次。
* 界面点「测试连接并读取数据」时，若账号没填全会抛 `ValueError` 并写 `logs/gui_error.log` ——
  现在正常显示中文提示。
* 安装目录不可写（数据目录回退到 `%LOCALAPPDATA%`）时读不到字段表、云端通道解不出任何字段的问题。
* 首次运行（还没有 `config.toml`）会自动按默认值生成，而不是报「找不到配置文件」。
* `build\build.bat` 第一步在 GBK 控制台下打印 Python 版本时的 `UnicodeEncodeError`。

**调整**

* 默认低电量档位 `[50, 30, 20, 10]`：睿3 的放电下限是 5%，档位设到下限或更低没有意义
  （设备会直接切断输出）。自己设了偏低档位时提示改为 INFO，体检不再把 10% 当「偏低」。
* `config.toml` 的敏感字段可用 DPAPI 加密（`encrypt-config`），打包隐私校验现在会先解密再比对。
* 文档：补齐章节编号（原缺 §10）、把「3. 高级设置 / 4. 蓝牙诊断 / 界面第 N 页」等旧叫法
  改成新导航名（监控与数据源 / 电源保护 / 蓝牙工具 / 通知 / 历史）、蓝牙直读能力表更正为
  「✅ 可用（只读、不绑定）」。
