# River3Monitor V3 (Rust Native)

Native Rust rewrite of River3Monitor (V2 baseline: `fix/v2.2.0-shutdown-safety`), preserving V2 `config.toml`, Windows DPAPI secrets (`dpapi:`), `logs/history.csv`, and shutdown lease interoperability with zero Python runtime dependency.

## Workspace Architecture (9 Crates)

| Crate | Responsibility |
| :--- | :--- |
| `river3-core` | Pure domain rules (`auto` / `ac_vol` / `ac_power` / `chg_state`), debounce state machine, SOC tiers, quiet hours, runtime estimator, shutdown policy, CSV replay |
| `river3-protocol` | Native River 3 Protobuf decoder (`proto::schema` generated from `river3_fieldmap.json`), BLE framing (`0x5A 0x5A` / `0xAA`, CRC8/CRC16), SECP160r1 ECDH, AES-128-CBC, App auth, OpenAPI HMAC-SHA256 |
| `river3-ipc` | Shared typed NDJSON RPC/event contracts and deterministic Named Pipe naming (`\\.\pipe\river3-monitor-v3-*`) |
| `river3-storage` | V2-compatible TOML config + legacy key migration + comment-preserving atomic save, Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`), SQLite WAL history/events/audit, shutdown lease, rotating logs |
| `river3-notify` | Bounded priority async dispatcher (dedup, cooldown, retry/cancel) + 13 channels (`console`, `windows_toast`, `wecom`, `dingtalk`, `feishu`, `serverchan`, `pushplus`, `bark`, `ntfy`, `telegram`, `webhook`, `smtp`, `apprise`) |
| `river3-transport` | Async sources: App TLS MQTT (`rumqttc`), WinRT BLE (`btleplug`), OpenAPI HTTPS (`reqwest`), Windows `GetSystemPowerStatus` local UPS, UDP heartbeat listener/sender, multi-source supervisor |
| `river3-daemon` | Lean headless daemon (`river3d.exe`), Named Pipe IPC server, `axum` Web dashboard + SSE (`/api/events/stream`), OS shutdown executor, Task Scheduler 1.2 XML integration, `doctor` diagnostics |
| `river3-desktop` | Native `egui`/`eframe` desktop dashboard (`river3-desktop.exe`), 5 pages (Dashboard, History, Power, Notify, Settings), dynamic 32×32 tray icon, floating MiniBar |
| `river3-cli` | Unified management & diagnostics CLI (`river3.exe`) |

## Binaries

- **`river3d.exe`** (`river3-daemon`): Headless background UPS monitor (`--config <PATH>`, `--verbose`, `--stdout-status`, `--dry-run`, `--no-ipc`).
- **`river3-desktop.exe`** (`river3-desktop`): Native GUI dashboard and system tray controller (`--config <PATH>`, `--minimized`, `--minibar`). Attaches to an existing `river3d.exe` Named Pipe or launches it detached.
- **`river3.exe`** (`river3-cli`): Unified CLI for lifecycle, diagnostics, history, migration, and offline verification:
  - Service & status: `run`, `daemon start|stop|status|install|uninstall|restart`, `status [--json]`, `watch`
  - Diagnostics & hardware: `probe [--ble]`, `ble scan|read`, `doctor [--fix] [--json]`, `test-notify`, `heartbeat-send`
  - Safety & storage: `cancel-shutdown`, `drill`, `history [--hours N] [--export PATH] [--json]`, `encrypt-config [--decrypt]`, `migrate`
  - Offline verification: `selftest`, `bench [--iterations N] [--json]`, `replay [--simulate-shutdown]`, `replay-frames`

## Build, Test & Verification

Run inside `rust/` (or pass `--manifest-path rust/Cargo.toml`):

```powershell
# Regenerate static Protobuf field schema from river3_fieldmap.json (dev-only)
python rust/tools/generate_schema.py

# Format, lint, test, and build release binaries
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked

# Offline CLI self-checks, fixture replays, and microbenchmarks
./target/release/river3.exe selftest
./target/release/river3.exe replay-frames < examples/mqtt.frames
./target/release/river3.exe replay --simulate-shutdown < examples/outage.csv
./target/release/river3.exe bench --iterations 50000

# Python V2 <-> Rust V3 differential oracle (run from repo root)
py -3 rust/tools/diff_v2_v3.py --river3-bin rust/target/release/river3.exe
```

On Linux, domain and protocol portability can be verified with:

```bash
cargo clippy -p river3-core -p river3-protocol -p river3-ipc --all-targets -- -D warnings
cargo test -p river3-core -p river3-protocol -p river3-ipc --locked
```

## Windows Packaging & Installation

```powershell
# Stage binaries, check < 20 MB size gate, and build dist/river3-v3-windows-x86_64.zip
# (Also compiles dist/River3Monitor-<version>-setup.exe when Inno Setup iscc.exe is on PATH)
pwsh -File rust/packaging/build-release.ps1
```

To manage the Windows Task Scheduler logon task without Python:

```powershell
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Install
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Status
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Restart
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Uninstall
```

## V2 → V3 Migration

1. Place your existing V2 `config.toml` and `logs/history.csv` alongside the V3 binaries (or pass `-ConfigPath <path>`).
2. Run migration (upgrades legacy keys such as `ecoflow.device_name` → `ecoflow.device_name_match`, `monitor.battery_wh` → `monitor.capacity_wh`, `[quiet_hours].time_range`/`min_soc` → `monitor.quiet_hours`/`quiet_hours_min_soc`, protects plaintext secrets via Windows DPAPI, and idempotently imports `logs/history.csv` into `state/river3.db`):

```powershell
.\river3.exe --config .\config.toml migrate
# Or migrate + register the V3 scheduled task in one step:
powershell -ExecutionPolicy Bypass -File .\install-v3.ps1 -Migrate -Install
```

## Hardware Verification Boundary

- **Verified offline / in CI**: Grid rules, state machine debounce/confirm/expiry, Protobuf & BLE framing/crypto (`SECP160r1` + `AES-128-CBC`), OpenAPI signing, Windows DPAPI cross-interop with V2, SQLite WAL & CSV import/export, Named Pipe IPC, shutdown lease/dry-run logic, and V2 ↔ V3 differential parity.
- **Requires live hardware / account acceptance on target Windows host**: Physical EcoFlow RIVER 3 BLE GATT scan/handshake/notifications (`btleplug`), live EcoFlow App MQTT cloud login/stream, physical USB-B `GetSystemPowerStatus` UPS outage behavior, and live OS `shutdown /s /t` execution (`safety.dry_run = false`).
