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
| Native Windows BLE source (`00000001/2/3`, scan/RSSI/name/MAC, handshake, 35s watchdog, backoff 5→120s) | `ecoflow/sources/ble.py:390-680` | `btleplug` async WinRT BLE + `BleHandshake` + auto rescan | `[x]` `[H]` |
| App TLS MQTT source (strict TLS, live vs quota-reply provenance, 64-frame intervening buffer, auth-reject cert renewal with throttle, keepalive) | `ecoflow/sources/app_mqtt.py` | Async `rumqttc` + rustls, 60s-throttled cert renewal, strict generation bump | `[x]` `[H]` |
| OpenAPI HTTPS polling source (`Public` trust tier) | `ecoflow/sources/openapi.py` | Async `reqwest` rustls with `429 Retry-After` backoff | `[x]` `[H]` |
| Windows Local USB UPS (`GetSystemPowerStatus` incl. `remain_min` 1..1439 + battery diagnostics) | `ecoflow/sources/local_ups.py` | Audited Win32 FFI + pure projection (unit-tested; physical USB HID UPS untested) | `[x]` `[H]` |
| UDP Heartbeat listener & sender (IPv4/IPv6, byte-safe constant-time token, sender allowlist, veto + standalone) | `ecoflow/sources/heartbeat.py`, `hb_sender.py` | Async `tokio::net::UdpSocket`, bounded drain, fixes V2 non-ASCII token bug (loopback-tested) | `[x]` |
| Multi-source supervisor (`auto`: BLE → App fallback after 60s grace, BLE recovery priority, generation safety) | `ecoflow/service/monitor.py:107-342` | Unified async supervisor + `[[device]]` extra worker with cache clearing on failure | `[x]` |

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
| Channels: `console`, `windows_toast`, `wecom`, `dingtalk`, `feishu`, `serverchan`, `pushplus`, `bark`, `ntfy`, `telegram`, `webhook`, `smtp` (TLS/STARTTLS), `apprise` URL compatibility | `ecoflow/notify/channels.py`, `windows_toast.py`, `apprise_adapter.py` | Native Rust HTTP (`reqwest` rustls), SMTP (`lettre` rustls), Windows Toast (WinRT XML), exact receipt validation & secret redaction | `[x]` |

## 6. Headless Daemon, Safety Executor, IPC & Web (`river3-ipc`, `river3-daemon`)

| Capability | V2 Reference | V3 Target & Enhancements | Status |
| :--- | :--- | :--- | :--- |
| Cross-process single-instance lock (Named Mutex + V2 `.monitor.lock` interop) | `ecoflow/service/instance.py` | Windows Named Mutex + `.monitor.lock` interop (tested) | `[x]` |
| Real OS Shutdown Executor (`shutdown /s /t`, `shutdown /a`, custom cmd, host lock, lease takeover on restart, config disarm reconcile, drill mode) | `ecoflow/service/safety.py` | Full V2 safety contract + crash-safe ordering + monotonic expiry & command redaction (14 daemon integration tests passing) | `[x]` |
| Sub-ms push IPC (Windows Named Pipe `\\.\pipe\river3-monitor-v3-*`) | File/CSV polling in V2 | Typed bidirectional RPC + live `PushEvent` broadcast stream | `[x]` |
| Embedded Precision Web Dashboard (`axum`, SSE `/api/events/stream`, `/api/status`, `/api/history`, `/api/events`, constant-time auth, CSP) | `ecoflow/web/server.py` | V2 `/api/status` parity + SSE push + Dark/Light Precision UI + shutdown banner | `[x]` |
| Windows Task Scheduler autostart (install/uninstall/status/restart) | `ecoflow/service/task_scheduler.py`, `install_task.ps1` | UTF-16LE Task Scheduler 1.2 XML + `schtasks` (`river3d.exe`) | `[x]` |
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
| Cargo fmt, Clippy (`-D warnings`), workspace tests, V2 regression & V2↔V3 differential oracle | 100% pass | `fmt` clean, `clippy -D warnings` 0 warnings, **107/107** Rust tests passing, **134+41** V2 pytest passing, **4/4** `diff_v2_v3.py` suites passing | `[x]` |
| Daemon background footprint (`river3d.exe`) | RAM <15 MB, Idle CPU <0.1%, Cold Start <1s | WorkingSet **12.03 MB** (Private **2.15 MB**), Idle CPU **0.0000%** (5s), Cold Start to Named Pipe **~720 ms** (1003 ms on first uncached Defender scan) | `[x]` |
| Micro-benchmarks (`river3 bench --iterations 50000`) | Order-of-magnitude core throughput | Grid **8.54M evals/s (117.1 ns/op)**, MQTT **346.9k pkts/s (2.88 µs/op)**, SECP160r1 **402.3 µs/op**, SQLite 24h (8,640 rows) **1.91 ms/query** | `[x]` |
| Desktop GUI footprint & process isolation (`river3-desktop.exe`) | GUI RAM <60 MB; exit does not affect daemon | WorkingSet **104.95 MB** (down from 190.11 MB; remaining ~80–90 MB is Windows OpenGL ICD GPU driver mapping); GUI exit isolation **PASSED** (daemon stays at 12.03 MB) | `[~]` |
| Release package size & packaging/CI pipeline | <20 MB package + native MSVC EXEs + CI | Raw 3 EXEs **18.03 MB** (`river3d` 6.13 MB, `river3-desktop` 5.35 MB, `river3` 6.55 MB), Release ZIP **8.92 MB**; `.github/workflows/v3-rust.yml`, `build-release.ps1`, `install-v3.ps1`, `river3-v3.iss` ready | `[x]` |
| Live physical hardware soak & 168-hour continuous stability | Real River 3 BLE/MQTT/OpenAPI/USB UPS + 168h run | Requires physical EcoFlow River 3 device & 7-day soak; V2 Python files retained on `v3-rust` until hardware sign-off | `[H]` |
