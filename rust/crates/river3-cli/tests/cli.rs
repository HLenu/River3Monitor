use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

use serde_json::Value;

fn invoke(args: &[&str], input: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_river3"));
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = command.spawn().expect("launch river3");
    if let Some(input) = input {
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(input.as_bytes())
            .expect("write replay fixture");
    }
    child.wait_with_output().expect("wait for river3")
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("UTF-8 stdout")
}

#[test]
fn setup_preflight_is_read_only_and_does_not_echo_config() {
    let dir = std::env::temp_dir().join(format!("river3-preflight-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("setup.toml");
    for (body, code) in [
        ("", 20),
        ("[broken", 21),
        ("[ecoflow]\nsource='local'", 0),
        ("[ecoflow]\nsource='app'", 20),
        ("[ecoflow]\nsource='ble'", 20),
        ("[ecoflow]\nsource='public'", 20),
        ("[ecoflow]\nsource='ble'\ndevice_sn='unit123'\n[ble]\naddress='test'\nuser_id='auto'", 20),
        ("[ecoflow]\nsource='ble'\ndevice_sn='unit123'\n[ble]\naddress='test'\nuser_id='unit123'", 0),
        ("[safety]\nauto_shutdown=true", 22),
        (
            "[ecoflow]\nsource='local'\napp_email='private@example.invalid'",
            0,
        ),
    ] {
        std::fs::write(&path, body).unwrap();
        let out = invoke(&["--config", path.to_str().unwrap(), "setup-check"], None);
        assert_eq!(out.status.code(), Some(code));
        assert!(!String::from_utf8_lossy(&out.stdout).contains("private@example.invalid"));
        assert!(out.stderr.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn parses_all_command_paths_and_flags() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["run", "-v", "--stdout-status", "--dry-run", "--no-ipc"],
            "river3 run",
        ),
        (&["setup-check"], "river3 setup-check"),
        (
            &["daemon", "install", "--register-only"],
            "river3 daemon install",
        ),
        (
            &["daemon", "uninstall", "--if-owned"],
            "river3 daemon uninstall",
        ),
        (&["daemon", "start"], "river3 daemon start"),
        (&["daemon", "stop"], "river3 daemon stop"),
        (&["daemon", "status"], "river3 daemon status"),
        (
            &["daemon", "install", "--task-name", "Test"],
            "river3 daemon install",
        ),
        (
            &["daemon", "uninstall", "--task-name", "Test"],
            "river3 daemon uninstall",
        ),
        (
            &["daemon", "restart", "--task-name", "Test"],
            "river3 daemon restart",
        ),
        (&["status", "--json"], "river3 status"),
        (&["health", "--json"], "river3 health"),
        (&["watch"], "river3 watch"),
        (&["probe", "--ble", "--no-notify"], "river3 probe"),
        (
            &["ble", "scan", "--timeout", "9", "--json"],
            "river3 ble scan",
        ),
        (
            &[
                "ble",
                "read",
                "--sn",
                "R123",
                "--address",
                "00:11:22:33:44:55",
                "--name",
                "EF-R3",
                "--seconds",
                "5",
            ],
            "river3 ble read",
        ),
        (&["cancel-shutdown"], "river3 cancel-shutdown"),
        (&["drill"], "river3 drill"),
        (
            &["test-notify", "--channel", "webhook"],
            "river3 test-notify",
        ),
        (
            &[
                "history",
                "--hours",
                "48.5",
                "--device",
                "R123",
                "--export",
                "history.csv",
                "--json",
            ],
            "river3 history",
        ),
        (
            &["doctor", "--fix", "--no-notify", "--json"],
            "river3 doctor",
        ),
        (&["encrypt-config", "--decrypt"], "river3 encrypt-config"),
        (&["migrate", "--log-file", "migrate.log"], "river3 migrate"),
        (
            &[
                "heartbeat-send",
                "--host",
                "localhost",
                "--port",
                "9998",
                "--seconds",
                "1",
                "--interval",
                "0.5",
                "--token",
                "test",
            ],
            "river3 heartbeat-send",
        ),
        (&["replay", "--simulate-shutdown"], "river3 replay"),
        (&["replay-frames"], "river3 replay-frames"),
        (&["selftest"], "river3 selftest"),
        (&["bench", "--iterations", "500", "--json"], "river3 bench"),
    ];

    for (args, command) in cases {
        let mut args = args.to_vec();
        args.extend(["--config", "absent.toml", "--help"]);
        assert!(
            success(&invoke(&args, None))
                .replace("river3.exe", "river3")
                .contains(command),
            "{args:?}"
        );
    }
    let invalid = invoke(&["bench", "--iterations", "0"], None);
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn selftest_runs_all_offline_checks() {
    let output = invoke(&["-c", "absent.toml", "selftest"], None);
    let stdout = success(&output);
    for check in [
        "grid auto",
        "grid voltage",
        "grid power",
        "grid charge",
        "grid solar",
        "grid charge ceiling",
        "MQTT protobuf",
        "SECP160r1 ECDH",
        "AES-CBC",
        "SQLite history",
        #[cfg(windows)]
        "Windows DPAPI",
    ] {
        assert!(stdout.contains(&format!("PASS  {check}\n")), "{stdout}");
    }
    assert!(!stdout.contains("FAIL"));
}

fn statuses(output: &Output) -> Vec<Value> {
    success(output)
        .lines()
        .map(|line| {
            let status: Value = serde_json::from_str(line).expect("NDJSON status");
            assert_eq!(status["type"], "river3_status");
            assert_eq!(status["version"], 1);
            status
        })
        .collect()
}

#[test]
fn replay_confirms_outage_and_simulates_shutdown() {
    let input = concat!(
        "# replay trace\n",
        "1000,local,1,0,1@1000,,,,,,90@1000,,25@1000,\n",
        "2000,local,1,0,0@2000,,,,,,9@2000,,25@2000,\n",
        "3000,local,1,0,0@3000,,,,,,8@3000,,25@3000,\n",
    );
    let output = invoke(&["replay", "--simulate-shutdown"], Some(input));
    let rows = statuses(&output);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["grid"], "online");
    assert_eq!(rows[1]["grid"], "online");
    assert_eq!(rows[2]["grid"], "offline");
    assert_eq!(rows[2]["source"], "local");
    assert_eq!(rows[2]["soc"], 8);
    assert_eq!(rows[2]["ts"], 3);
    assert!(String::from_utf8_lossy(&output.stderr).contains("Simulated shutdown at 3000 ms"));
}

#[test]
fn replay_frames_decodes_workspace_fixture() {
    let output = invoke(
        &["replay-frames"],
        Some(include_str!("../../../examples/mqtt.frames")),
    );
    let rows = statuses(&output);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["source"], "cloud");
    assert_eq!(rows[0]["soc"], 88);
    assert_eq!(rows[0]["ts"], 1);
    assert_eq!(rows[0]["fresh"], true);
}

#[test]
fn replay_frames_rejects_bad_input_with_line_number() {
    let output = invoke(&["replay-frames"], Some("# header\n1000 1 mqtt-hex abc\n"));
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("stdin line 2"));
}

#[test]
fn migrate_writes_diagnostic_log_on_success_idempotency_and_failure() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("river3-cli-migrate-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(dir.join("logs")).unwrap();

    let cfg_path = dir.join("config.toml");
    let csv_path = dir.join("logs/history.csv");
    let log_path = dir.join("logs/migrate.log");
    std::fs::write(
        &cfg_path,
        r#"
[ecoflow]
source = "heartbeat"
device_name = "V2-RIVER"

[monitor]
battery_wh = 288
history_file = "logs/history.csv"
"#,
    )
    .unwrap();
    std::fs::write(
        &csv_path,
        "ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp\n\
         1765000001,2026-12-09 10:00:01,V2-RIVER,ble,1,95.0,120,120,110,32\n\
         1765000061,2026-12-09 10:01:01,V2-RIVER,ble,1,96.0,118,118,112,32\n",
    )
    .unwrap();

    let cfg_s = cfg_path.to_string_lossy().into_owned();
    let log_s = log_path.to_string_lossy().into_owned();

    // First migrate imports 2 rows and writes status=OK
    let out1 = invoke(&["--config", &cfg_s, "migrate", "--log-file", &log_s], None);
    let stdout1 = success(&out1);
    assert!(stdout1.contains("History rows imported        2"));
    let log1 = std::fs::read_to_string(&log_path).unwrap();
    assert!(log1.contains("status=OK"));
    assert!(log1.contains("History rows imported        2"));

    // Second migrate is strictly idempotent (0 duplicate rows)
    let out2 = invoke(&["--config", &cfg_s, "migrate", "--log-file", &log_s], None);
    let stdout2 = success(&out2);
    assert!(stdout2.contains("History rows imported        0"));

    // Failure case: corrupt DPAPI secret (or invalid TOML) surfaces concrete reason in log & stderr
    let bad_cfg = dir.join("bad_config.toml");
    let bad_log = dir.join("logs/migrate_fail.log");
    std::fs::write(
        &bad_cfg,
        "[ecoflow]\napp_password = \"dpapi:!!!corrupt-dpapi-blob!!!\"\n",
    )
    .unwrap();
    let bad_cfg_s = bad_cfg.to_string_lossy().into_owned();
    let bad_log_s = bad_log.to_string_lossy().into_owned();
    let out_bad = invoke(
        &["--config", &bad_cfg_s, "migrate", "--log-file", &bad_log_s],
        None,
    );
    #[cfg(windows)]
    {
        assert!(!out_bad.status.success());
        let stderr = String::from_utf8_lossy(&out_bad.stderr);
        assert!(stderr.contains("ecoflow.app_password"), "stderr={stderr}");
        let fail_log = std::fs::read_to_string(&bad_log).unwrap();
        assert!(fail_log.contains("status=FAILED"));
        assert!(fail_log.contains("ecoflow.app_password"));
    }
    #[cfg(not(windows))]
    {
        let _ = out_bad;
    }

    // Syntax error in TOML also gets recorded in log_file before load_config bails
    let broken_toml = dir.join("broken.toml");
    let broken_log = dir.join("logs/broken_fail.log");
    std::fs::write(
        &broken_toml,
        "[ecoflow]\napp_password = {PRIVATE_FIXTURE_MARKER",
    )
    .unwrap();
    let broken_s = broken_toml.to_string_lossy().into_owned();
    let broken_log_s = broken_log.to_string_lossy().into_owned();
    let out_broken = invoke(
        &[
            "--config",
            &broken_s,
            "migrate",
            "--log-file",
            &broken_log_s,
        ],
        None,
    );
    assert!(!out_broken.status.success());
    let broken_log_text = std::fs::read_to_string(&broken_log).unwrap();
    assert!(broken_log_text.contains("status=FAILED"));
    assert!(broken_log_text.contains("error:"));
    assert!(broken_log_text.contains("R3-I40"));
    assert!(!broken_log_text.contains("PRIVATE_FIXTURE_MARKER"));
    assert!(!String::from_utf8_lossy(&out_broken.stderr).contains("PRIVATE_FIXTURE_MARKER"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn health_unreachable_is_machine_readable_and_does_not_create_config() {
    let path = std::env::temp_dir().join(format!(
        "river3-health-absent-{}-{}.toml",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let output = invoke(
        &["--config", path.to_str().unwrap(), "health", "--json"],
        None,
    );
    assert_eq!(output.status.code(), Some(10));
    assert!(output.stderr.is_empty());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema"], "river3.health.v1");
    assert_eq!(value["state"], "ipc_unavailable");
    assert_eq!(value["exit_code"], 10);
    assert!(value["daemon_pid"].is_null());
    assert!(!path.exists());
}

#[cfg(windows)]
#[tokio::test]
async fn health_cli_reads_only_get_status_from_a_fixture_pipe() {
    use river3_ipc::{
        decode_ndjson, encode_ndjson, pipe_name_for_config, DaemonStatus, IpcPayload, IpcRequest,
        RpcEnvelope, RpcReply,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::windows::named_pipe::ServerOptions,
        time::{timeout, Duration},
    };
    let path = std::env::temp_dir().join(format!(
        "river3-health-fixture-{}-{}.toml",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    for (fresh, require, old, expected_code, expected_state) in [
        (true, false, false, 0, "healthy"),
        (false, false, false, 12, "telemetry_unhealthy"),
        (true, false, true, 12, "telemetry_unhealthy"),
        (true, true, false, 13, "shutdown_not_configured"),
    ] {
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(pipe_name_for_config(&path))
            .unwrap();
        let config_path = path.display().to_string();
        let responder = tokio::spawn(async move {
            server.connect().await.unwrap();
            let mut connection = BufReader::new(server);
            let mut line = String::new();
            connection.read_line(&mut line).await.unwrap();
            let request: RpcEnvelope = decode_ndjson(&line).unwrap();
            assert!(matches!(request.request, IpcRequest::GetStatus));
            let mut status: DaemonStatus =
                serde_json::from_str(include_str!("fixtures/health-status.json")).unwrap();
            status.primary.ts_epoch = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
            status.config_path = config_path;
            status.primary.fresh = fresh;
            if old {
                status.uptime_secs += 60;
            }
            let reply =
                encode_ndjson(&RpcReply::ok(request.id, IpcPayload::Status(status))).unwrap();
            connection
                .get_mut()
                .write_all(reply.as_bytes())
                .await
                .unwrap();
            // Keep the pipe open until the CLI reads the response and closes its handle.
            line.clear();
            match connection.read_line(&mut line).await {
                Ok(0) => {}
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
                other => panic!("unexpected data after response: {other:?}"),
            }
        });
        let path = path.clone();
        let client = tokio::task::spawn_blocking(move || {
            let mut args = vec![
                "--config",
                path.to_str().unwrap(),
                "health",
                "--json",
                "--telemetry-only",
            ];
            if require {
                args.push("--require-shutdown-configured");
            }
            invoke(&args, None)
        });
        let output = timeout(Duration::from_secs(8), client)
            .await
            .unwrap()
            .unwrap();
        timeout(Duration::from_secs(2), responder)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected_code));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["state"], expected_state);
        assert_eq!(value["startup"], "not_checked");
        if old {
            assert_eq!(value["reason"], "sample_stale");
        }
    }
}
