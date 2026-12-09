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
fn parses_all_command_paths_and_flags() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["run", "-v", "--stdout-status", "--dry-run", "--no-ipc"],
            "river3 run",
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
        (&["migrate"], "river3 migrate"),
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
