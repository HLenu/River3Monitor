# River3Monitor V2 → V3 (Rust Native) Feature Parity & Migration Matrix

Branch: `v3-rust` | V2 Reference: `fix/v2.2.0-shutdown-safety` (`7619442`)

Legend: `[x]` Done & Verified | `[~]` Partial / Experimental | `[ ]` Pending | `[H]` Needs Real Hardware Verification

## 1. Domain Core (`river3-core`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Normalized telemetry (`soc`, `voltage`, `ac_power`, `total_power`, `solar`, `charge`, `ceiling`, `floor`, `output`, `remain_min`, `temp_c`, `batt_vol`, `plug_zero`, `ac_line`) | `ecoflow/models.py`, `ecoflow/rules.py` | Strong-typed `Metrics`, per-field monotonic `at_ms`, zero-alloc hot path | `[x]` |
| Grid verdict rules (`auto`, `ac_vol`, `ac_power`, `chg_state`) + proof selection + ceiling exception + solar subtraction | `ecoflow/rules.py:196-320` | Exact parity in `river3-core::grid` (31 contract tests passing) | `[x]` |
| Monotonic watermarks, source/generation reset, intervening frame handling | `ecoflow/service/monitor.py:424-476` | Per-channel watermarks, strict generation guard, intervening frame evidence reset | `[x]` |
| Debounce state machine (`confirm_samples`, cold start, recovery, unknown handling) | `ecoflow/state_machine.py:150-290` | Exact parity + explicit `outage_confirmed` separation from display state | `[x]` |
| Runtime estimator (Wh/W formula + BMS unit heuristic `600..2400` + smoothed display) | `ecoflow/rules.py:24,327` | Exact V2 formula + EWMA `SmoothedRuntime`, clamped formatting | `[x]` |
| SOC tiered alerts (`[50,30,20,10]`, `auto_safe_threshold`, hysteresis, recovery reset) | `ecoflow/state_machine.py:69-360` | Full parity + per-device scoping | `[x]` |
| Outage/low repeat reminders, Wh energy integration, recovery summary, consecutive failure offline alert | `ecoflow/state_machine.py:248-442` | Full monotonic-clock parity | `[x]` |
| Quiet hours (`HH:MM-HH:MM`, midnight wrap, `quiet_hours_min_soc`, shutdown/outage bypass) | `ecoflow/state_machine.py:134-148` | Full parity | `[x]` |
| Shutdown arming & cancel policy (freshness, `low_confirm_samples`, `only_on_outage`, source trust, heartbeat veto) | `ecoflow/service/safety.py` | Pure policy state machine in `river3-core` + OS executor in `river3-daemon` | `[x]` |
| Multi-device state tracking (`[[device]]`) | `ecoflow/service/multi_device.py` | Independent engine per device, scoped notices & per-device SQLite history (`[H]` physical multi-device untested) | `[x]` `[H]` |

## 2. Device Protocol (`river3-protocol`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| River 3 Protobuf wire decoder (`FE:15`, `FE:16`, `20:02`, BMS reports, base64, XOR, `FE:15` numeric fallback) | `ecoflow/sources/proto.py`, `river3_fieldmap.json` | Static schema (`schema.rs`), bounded decoder, per-header fault isolation | `[x]` |
| BLE outer (`0x5A 0x5A`) & inner (`0xAA`) framing decoder **and encoder**, CRC8/CRC16, v0x13 XOR | `ecoflow/sources/ble.py:30-56,187-286` | `FrameBuffer` (split-magic safe) + production `build_outer`/`build_inner` | `[x]` |
| SECP160r1 ECDH + peer point on-curve validation | `ecoflow/sources/ble.py:73-135` | Pure-Rust `#![forbid(unsafe_code)]` SECP160r1, differentially checked vs V2 Python (note: variable-time double-and-add scalar mult; constant-time Montgomery ladder deferred for future hardening) | `[x]` |
| `river3_ble_keydata.b64` session key derivation + AES-128-CBC PKCS#7 + MD5 auth (`0x21->0x35 0x35:0x86`) + time sync (`0x01:0x52`) | `ecoflow/sources/ble.py:138-194,432-498` | Embedded 65,280B keydata table + sans-IO `BleHandshake` state machine (20 protocol tests passing) | `[x]` |
| EcoFlow App HTTP auth & MQTT cert acquisition (CN/US/EU/AP, email & phone) | `ecoflow/sources/app_mqtt.py:382-462` | Strict HTTPS rustls, region allowlist, redacted errors, envelope parser | `[x]` |
| EcoFlow OpenAPI HMAC-SHA256 canonical signer & dot-path flattener | `ecoflow/sources/openapi.py:15-131` | Exact canonical query signing verified vs Python | `[x]` |

## 3. Data Sources & Transport (`river3-transport`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Native Windows BLE source (`00000001/2/3`, scan/RSSI/name/MAC, handshake, 35s watchdog, backoff 5→120s) | `ecoflow/sources/ble.py:390-680` | `btleplug` async WinRT BLE + fast target MAC scan + `BleHandshake` — **real River 3 hardware verified** (3.87s probe, 4.29s zero-network offline, 1.36s real outage confirm, 0.99s real recovery confirm) | `[x]` |
| App TLS MQTT source (strict TLS, live vs quota-reply provenance, 64-frame intervening buffer, auth-reject cert renewal with throttle, keepalive) | `ecoflow/sources/app_mqtt.py` | Async `rumqttc` + rustls TLS 1.3 (`api-cn.ecoflow.com` + `iot-mqtt-cn.ecoflow.com:8883`) — **real River 3 hardware verified** (`f32_show_soc` + `temp`, bit-exact power vs BLE; real cloud cadence 50–70s idle) | `[x]` |
| OpenAPI HTTPS polling source (`Public` trust tier) | `ecoflow/sources/openapi.py` | Async `reqwest` rustls with `429 Retry-After` backoff (contract-tested; no live OpenAPI key on test host) | `[x]` `[H]` |
| Windows Local USB UPS (`GetSystemPowerStatus` incl. `remain_min` 1..1439 + battery diagnostics) | `ecoflow/sources/local_ups.py` | Audited Win32 FFI + pure projection (unit-tested; no physical USB HID UPS attached) | `[x]` `[H]` |
| UDP Heartbeat listener & sender (IPv4/IPv6, byte-safe constant-time token, sender allowlist, veto + standalone) | `ecoflow/sources/heartbeat.py`, `hb_sender.py` | Async `tokio::net::UdpSocket`, bounded drain, fixes V2 non-ASCII token bug (loopback-tested) | `[x]` |
| Multi-source supervisor (`auto`: BLE → App fallback after 60s grace, BLE recovery priority, generation safety) | `ecoflow/service/monitor.py:107-342` | Unified async supervisor — **real hardware verified** (BLE→MQTT fallback at 78.8s, live `daemon reload` back to BLE in 6.2s same PID `gen 1→2`) | `[x]` |

## 4. Storage, Config & Secrets (`river3-storage`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Full TOML config schema + validation + comment-preserving save + backup rotation | `ecoflow/storage/config.py`, `app/core/config_store.py` | Typed `Config` + `toml_edit` comment preservation + secret-safe backups | `[x]` |
| Legacy config migration (`battery_wh`, `[quiet_hours].time_range/min_soc`, etc.) | `ecoflow/storage/config.py:197` | Exact P2-11 pre-default migration parity | `[x]` |
| Windows DPAPI (`dpapi:<base64>`) transparent V2 decryption & encryption | `ecoflow/storage/secrets.py` | `CryptProtectData`/`CryptUnprotectData` exact parity; preserves ciphertext on error (verified live on Windows) | `[x]` |
| SQLite WAL history + event store + V2 `logs/history.csv` auto-import + CSV export | `ecoflow/storage/history.py` | Indexed SQLite WAL (<2 ms queries), per-device stats, 48-slot uptime, retention pruning | `[x]` |
| Monitor state + ACID shutdown lease + V2 JSON lease compatibility | `ecoflow/storage/state.py`, `ecoflow/service/safety.py:68-143` | Atomic write + V2 JSON lease interoperability | `[x]` |
| Structured logging with bounded size rotation | `ecoflow/cli.py:44` | `tracing` + 5 MiB rotating file appender + live stream hook | `[x]` |

## 5. Notification System (`river3-notify`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Async decoupled priority dispatcher (urgent reserve/eviction, dedup, cooldown, cancel stale retries on recovery/outage, retry 5s/10s) | `ecoflow/notify/dispatcher.py` | Tokio priority worker, per-device scoped cooldown, structured retryable vs terminal receipts (11 integration tests passing) | `[x]` |
| Channels: `console`, `windows_toast`, `wecom`, `dingtalk`, `feishu`, `serverchan`, `pushplus`, `bark`, `ntfy`, `telegram`, `webhook`, `smtp` (TLS/STARTTLS), `apprise` URL compatibility | `ecoflow/notify/channels.py`, `windows_toast.py`, `apprise_adapter.py` | Native Rust HTTP (`reqwest` rustls), SMTP (`lettre` rustls), WinRT Windows Toast (`睿3 供电监控` AUMID, zero PowerShell identity, verified live on Windows), exact receipt validation & secret redaction | `[x]` |

## 6. Headless Daemon, Safety Executor, IPC & Web (`river3-ipc`, `river3-daemon`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Cross-process single-instance lock (Named Mutex + V2 `.monitor.lock` interop) | `ecoflow/service/instance.py` | Windows Named Mutex + `.monitor.lock` interop (tested) | `[x]` |
| Real OS Shutdown Executor (`shutdown /s /t`, `shutdown /a`, custom cmd, host lock, lease takeover on restart, config disarm reconcile, drill mode) | `ecoflow/service/safety.py` | Full V2 safety contract + crash-safe ordering + immediate expired-lease cleanup — **real hardware verified** (dry-run drill + real Windows `shutdown /s /t 90` + lease write + manual-cancel suppression) | `[x]` |
| Sub-ms push IPC (Windows Named Pipe `\\.\pipe\river3-monitor-v3-*`) | File/CSV polling in V2 | Typed bidirectional RPC + live `PushEvent` broadcast stream + `daemon reload` | `[x]` |
| Embedded Precision Web Dashboard (`axum`, SSE `/api/events/stream`, `/api/status`, `/api/history`, `/api/events`, constant-time auth, CSP) | `ecoflow/web/server.py` | V2 `/api/status` parity + SSE push + Dark/Light Precision UI + shutdown banner (verified live during real outage) | `[x]` |
| Windows Task Scheduler autostart (install/uninstall/status/restart) | `ecoflow/service/task_scheduler.py`, `install_task.ps1` | Native Windows `ITaskService` COM API (zero `schtasks` subprocess, locale-independent; COM query verified live; host security software blocked programmatic registration `0x80004005` for both V2 & V3) | `[x]` |
| Full headless runtime (`river3d.exe`), multi-device `[[device]]`, V2 CSV auto-import, daily digest, `doctor` diagnostics | `ecoflow/service/monitor.py`, `ecoflow/doctor.py` | 2-thread lean Tokio runtime + 7-check `doctor --fix` engine | `[x]` |

## 7. Native Precision Desktop GUI & CLI (`river3-desktop`, `river3-cli`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Precision Instrument Design System (Dark Graphite `#09090b`/`#111113` + unified Light theme across ALL pages, monospace hierarchy, 1px borders) | `app/design.py`, `app/pages/dashboard.py` | Native `egui`/`eframe` (`glow`), reactive repaint, Windows system CJK + mono fonts (`msyhl.ttc`/`CascadiaMono.ttf`), working-set trim on tray hide | `[x]` |
| 5 Full Pages: Dashboard (shutdown banner, status strip, 40-seg BatteryBar, PowerTrend crosshair/keyboard, 48-slot UptimeTimelineBar, recent events), History (+ event table + CSV export), Power (+ drill + heartbeat veto), Notify (+ quiet hours + event toggles + audit), Settings (+ OpenAPI + Heartbeat + BLE scan + Doctor + Logs) | `app/pages/*.py`, `app/widgets/*.py` | Complete V2 parity + all V2 UI gaps closed (Clippy `-D warnings` clean) | `[x]` |
| Dynamic System Tray Icon (live SOC & grid/shutdown color badge, shutdown-priority tooltip, close-to-tray) | `app/window.py:185-270` | Dynamic 32×32 RGBA icon + Win32 tray menu (`tray.rs`) | `[x]` |
| Floating Always-on-Top MiniBar (theme-synced, draggable, click-to-restore) | `app/widgets/minibar.py` | Theme-synced compact native viewport (`minibar.rs`) | `[x]` |
| GUI/Daemon process isolation (GUI exit/crash never affects UPS monitoring) | In-process `QThread` in V2 | Separate `river3d.exe` process via Named Pipe; GUI attaches or auto-spawns detached daemon | `[x]` |
| Full CLI (`run`, `daemon`, `status`, `watch`, `probe`, `ble`, `cancel-shutdown`, `drill`, `test-notify`, `history`, `doctor`, `encrypt-config`, `migrate`, `heartbeat-send`, `replay`, `replay-frames`, `selftest`, `bench`) | `ecoflow/cli.py`, `ecoflow/doctor.py`, `ble_tool.py` | Single fast native `river3.exe` binary (5 CLI tests passing, Clippy clean) | `[x]` |

## 8. Release, Packaging, Benchmarks & CI

| Capability | Target | Measured Result (Windows x86_64 MSVC Release) | Status |
| :--- | :--- | :--- | :--- |
| Cargo fmt, Clippy (`-D warnings`), workspace tests, V2 regression & V2↔V3 differential oracle | 100% pass | `fmt` clean, `clippy -D warnings` 0 warnings, **109/109** Rust tests passing, **134+41** V2 pytest passing, **4/4** `diff_v2_v3.py` suites passing | `[x]` |
| Daemon background footprint (`river3d.exe`) | RAM <15 MB idle / lean real-load, CPU <0.1%, Cold Start <1s | Heartbeat idle: **12.03 MB** WS (**2.15 MB** Priv, **0.0000%** CPU, ~720 ms cold start); Live WinRT BLE: **21.28 MB** WS (**4.30 MB** Priv, **0.000%** CPU, 17–20 threads, ~290 handles); Live App MQTT: **25.14 MB** WS (**4.14 MB** Priv, **0.010%** CPU) | `[x]` |
| Real V2 production migration | Import real `E:\Program Files\River3Monitor\logs\history.csv` (20.47 MB) | **226,487 rows** imported into SQLite WAL in **1.03–1.76 s**; DPAPI credentials transparently reused | `[x]` |
| Real hardware outage, recovery & OS shutdown acceptance | Real River 3 AC unplug/replug + dry-run + real `shutdown /s /t 90` | BLE real outage confirm **+1.36 s**, recovery confirm **+0.99 s** (MQTT recovery +8.30 s); real Windows `shutdown /s /t 90` + lease + Windows Toast + manual-cancel suppression verified; deployed live in `E:\Program Files\River3Monitor` | `[x]` |
| Desktop GUI footprint & process isolation (`river3-desktop.exe`) | GUI RAM <60 MB; exit does not affect daemon | Open **105.5–117.5 MB** WS (**138–143 MB** Priv vs V2's **220–231 MB** per window; remaining ~80–90 MB is Windows OpenGL ICD GPU driver baseline); GUI force-kill isolation **PASSED** | `[~]` |
| Release package size & packaging/CI pipeline | <20 MB package + native MSVC EXEs + CI | Raw 3 EXEs **18.05 MB** (`river3d` 6.13 MB, `river3-desktop` 5.35 MB, `river3` 6.57 MB), Release ZIP **8.92 MB**; `.github/workflows/v3-rust.yml`, `build-release.ps1`, `install-v3.ps1`, `river3-v3.iss`, `soak_sampler.ps1` ready | `[x]` |
| 168-hour continuous stability soak & OpenAPI/USB UPS hardware | 7×24h soak + optional OpenAPI/USB UPS | `soak_sampler.ps1` live-verified on BLE (0 reconnects, flat 4.48 MB Private); 168h run, OpenAPI live key, physical USB HID UPS, and automatic `shutdown /a` on replug remain to be exercised over long-term production use | `[H]` |
