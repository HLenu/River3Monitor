# Native read-only App MQTT source

Rust App login, broker certification, TLS MQTT subscriptions and property GET refresh. Reuses the V3 core and protocol projection. This is a separate executable while the native dependency/transport design is being evaluated. No real shutdown commands are possible.

Local PowerShell (use your own device details; do not commit them):
    $env:RIVER3_APP_ACCOUNT = '<your App email or phone>'
    $env:RIVER3_APP_PASSWORD = '<your password>'
    $env:RIVER3_DEVICE_SN = '<device serial>'
    $env:RIVER3_APP_AREA_CODE = '86'
    cargo run --release --manifest-path rust/cloud/Cargo.toml

Optional RIVER3_APP_HOST: api-cn.ecoflow.com, api.ecoflow.com, api-e.ecoflow.com, api-a.ecoflow.com.
Passwords are consumed from process environment; production DPAPI and config migration remain pending. TLS verification is enabled; a broker offering only port 1883 is rejected rather than sending plaintext credentials.
Read-only latestQuotas requests are published at most every 30 seconds after initial subscription. Retained packets are excluded. Each new connection clears telemetry, and expired fields do not advance confirmation. Login/connection failures retry with bounded backoff. No actual EcoFlow credentials or broker connection are used in CI.
