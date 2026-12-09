# River3Monitor V3 (Rust Native)

Native Rust rewrite of **River3Monitor** (V2 baseline: `fix/v2.2.0-shutdown-safety`), eliminating Python and Qt runtime dependencies while preserving full interoperability with V2 `config.toml`, Windows DPAPI secrets (`dpapi:`), `logs/history.csv`, and shutdown leases.

## Workspace Architecture (9 Crates)

| Crate | Responsibility |
| :--- | :--- |
| `river3-core` | Pure domain rules (`auto` / `ac_vol` / `ac_power` / `chg_state`), debounce state machine, SOC tiers, quiet hours, runtime estimator (0.5 W AC-bypass tolerance), shutdown policy, CSV replay (zero IO/OS deps) |
| `river3-protocol` | Native River 3 Protobuf decoder (`proto::schema` generated from `river3_fieldmap.json`), BLE framing (`0x5A 0x5A` / `0xAA`, CRC8/CRC16), pure-Rust SECP160r1 ECDH, AES-128-CBC, App auth, OpenAPI HMAC-SHA256 |
| `river3-ipc` | Shared typed NDJSON RPC/event contracts and deterministic Named Pipe naming (`\\.\pipe\river3-monitor-v3-*`) |
| `river3-storage` | V2-compatible TOML config + legacy key migration + comment-preserving atomic save, Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`), dual-connection SQLite WAL history/events/audit, shutdown lease, rotating logs |
| `river3-notify` | Bounded priority async dispatcher (dedup, cooldown, retry/cancel) + 13 channels (`console`, native WinRT `windows_toast` with `"睿3 供电监控"` AUMID, `wecom`, `dingtalk`, `feishu`, `serverchan`, `pushplus`, `bark`, `ntfy`, `telegram`, `webhook`, `smtp`, `apprise`) |
| `river3-transport` | Async sources: WinRT BLE (`btleplug` with fast MAC discovery), App TLS 1.3 MQTT (`rumqttc`), OpenAPI HTTPS (`reqwest`), Windows `GetSystemPowerStatus` local UPS, UDP heartbeat listener/sender, multi-source supervisor |
| `river3-daemon` | Lean 2-thread headless daemon (`river3d.exe`), Named Pipe IPC server, `axum` Web dashboard + SSE (`/api/events/stream`), OS shutdown executor, native Windows `ITaskService` COM autostart, 7-check `doctor` |
| `river3-desktop` | Native `egui`/`eframe` (`glow`) Precision Instrument GUI (`river3-desktop.exe`), 5 pages (Dashboard, History, Power, Notify, Settings), dynamic 32×32 tray icon, floating MiniBar |
| `river3-cli` | Unified management & diagnostics CLI (`river3.exe`, 17 subcommands) |

## Binaries

- **`river3d.exe`** (`6.13 MB`): Headless background UPS monitor (`--config <PATH>`, `--verbose`, `--stdout-status`, `--dry-run`, `--no-ipc`).
- **`river3-desktop.exe`** (`21.78 MB`): Native Bento GUI dashboard & tray controller with embedded MiSans/GeistMono multi-weight fonts and 27 Lucide SVGs (`--config <PATH>`, `--minimized`, `--minibar`). Decoupled from `river3d.exe` over Named Pipe so closing or killing the GUI never interrupts UPS protection.
- **`river3.exe`** (`6.57 MB`): Unified CLI:
  - Lifecycle & status: `run`, `daemon start|stop|status|reload|install|uninstall|restart`, `status [--json]`, `watch`
  - Hardware & diagnostics: `probe [--ble] [--no-notify]`, `ble scan|read`, `doctor [--fix] [--json]`, `test-notify`, `heartbeat-send`
  - Safety & storage: `cancel-shutdown`, `drill`, `history [--hours N] [--export PATH] [--json]`, `encrypt-config [--decrypt]`, `migrate`
  - Offline verification: `selftest`, `bench [--iterations N] [--json]`, `replay [--simulate-shutdown]`, `replay-frames`

## Measured Performance (Windows x86_64 MSVC Release, Real RIVER 3 Hardware)

| Metric | Measured V3 Result |
| :--- | :--- |
| `river3d.exe` idle (heartbeat) | **12.03 MB** WS / **2.15 MB** Private / **0.000%** CPU / ~720 ms cold start |
| `river3d.exe` live WinRT BLE | **21.28 MB** WS / **4.30 MB** Private / **0.000%** CPU / 17–20 threads / ~290 handles |
| `river3d.exe` live App TLS MQTT | **25.14 MB** WS / **4.14 MB** Private / **0.010%** CPU |
| `river3-desktop.exe` open GUI | **105–117 MB** WS / **138–143 MB** Private (includes ~80–90 MB Windows OpenGL ICD baseline; vs V2's 220–231 MB/window) |
| Release package size | **34.49 MB** raw (3 EXEs; **34.54 MB** staged), **19.79 MB** ZIP, **16.92 MB** Inno Setup EXE |
| V2 CSV migration (real 20.47 MB / 226,487 rows) | **1.03–1.76 s** into SQLite WAL |
| `river3 bench --iterations 50000` | Grid **8.54M evals/s (117 ns)** · MQTT **347k pkts/s (2.88 µs)** · SECP160r1 **402 µs** · SQLite 24h (8,640 rows) **1.91 ms/query** |

## Build, Test & Verification

```powershell
# Regenerate static Protobuf field schema from river3_fieldmap.json (dev-only)
py -3 rust/tools/generate_schema.py

# Format, lint, test (121 workspace tests), and build release binaries
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --locked
cargo build --manifest-path rust/Cargo.toml --workspace --release --locked

# Offline CLI checks, fixture replays, and microbenchmarks
.\rust\target\release\river3.exe selftest
.\rust\target\release\river3.exe bench --iterations 50000

# Python V2 <-> Rust V3 cross-language differential oracle (requires archived v2.2.0 tag on PYTHONPATH)
# PYTHONPATH=<path-to-v2.2.0> py -3 rust/tools/diff_v2_v3.py --river3-bin rust/target/release/river3.exe

# Long-run resource & reconnect soak sampler (CSV)
powershell -ExecutionPolicy Bypass -File rust/tools/soak_sampler.ps1 -ConfigPath config.toml -OutCsv soak_metrics.csv -IntervalSeconds 60
```

## Windows Packaging & Migration

```powershell
# Stage binaries, enforce < 20 MB size gate, and build dist/river3-v3-windows-x86_64.zip
powershell -ExecutionPolicy Bypass -File rust/packaging/build-release.ps1

# Migrate V2 config/DPAPI/history.csv and register Task Scheduler + WinRT Toast AUMID
powershell -ExecutionPolicy Bypass -File rust/packaging/install-v3.ps1 -Migrate -Install
```

## Hardware Verification Boundary

- **Verified on physical EcoFlow RIVER 3 (Windows 11)**: WinRT BLE scan/handshake/telemetry (3.87 s probe, 4.29 s zero-network `outbound_tcp=0`), EcoFlow CN App TLS 1.3 MQTT (`f32_show_soc` + `temp`), auto-mode BLE→MQTT fallback (78.8 s) and live `daemon reload` back to BLE (6.2 s, same PID), live AC outage (+1.36 s BLE confirm) and recovery (+0.99 s BLE / +8.30 s MQTT), dry-run drill & real Windows `shutdown /s /t 90` + lease write + manual-cancel suppression, GUI kill isolation, Web/SSE, native WinRT Toast (`睿3 供电监控` AUMID), and real 226,487-row V2 CSV migration.
- **Verified offline / via automated tests**: 129 Rust tests (including two-phase crash-recoverable shutdown leases, SQLite `samples(ts_ms)` / `notify_audit(ts_ms)` index plans & 100k-row concurrent batched-prune sampling latency test, CLI migration diagnostics), CI MSRV Rust 1.89 check, Windows Setup V2 overwrite-upgrade E2E test, archived V2 pytest + 4/4 differential suites (at `v2.2.0`), OpenAPI signing, local USB UPS projection, UDP heartbeat veto, automatic `shutdown /a` recovery cancellation, and lease corruption handling.
- **Pending long-term / optional hardware checks**: 168-hour continuous soak run (`soak_sampler.ps1`), live OpenAPI key, physical USB HID UPS, multi-device physical concurrency, real-hardware un-cancelled `shutdown /a` auto-cancel on AC replug, and constant-time SECP160r1 scalar multiplication.
