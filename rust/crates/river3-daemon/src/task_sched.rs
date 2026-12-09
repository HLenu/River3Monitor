//! Windows Task Scheduler integration using UTF-16LE XML and `schtasks.exe` (no PowerShell/COM STA).

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const DEFAULT_TASK_NAME: &str = "EcoFlow-River3-Monitor";

/// Current status of a scheduled autostart task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStatus {
    pub exists: bool,
    pub state: String,
    pub target: Option<String>,
    pub detail: String,
}

/// Escapes XML special characters for Task Scheduler 1.2 XML elements.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds a Task Scheduler 1.2 XML definition matching V2 operational reliability settings.
pub fn build_task_xml(exe_path: &Path, config_path: &Path, user_id: &str) -> String {
    let exe_str = exe_path.to_string_lossy();
    let cfg_str = config_path.to_string_lossy();
    let workdir = exe_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string());

    let exe_xml = escape_xml(&exe_str);
    let is_river3d = exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("river3d"));
    let args_raw = if is_river3d {
        format!("--config \"{cfg_str}\"")
    } else {
        format!("run --config \"{cfg_str}\"")
    };
    let args_xml = escape_xml(&args_raw);
    let workdir_xml = escape_xml(&workdir);
    let trimmed_user = user_id.trim();
    let author_xml = escape_xml(if trimmed_user.is_empty() {
        "River3Monitor"
    } else {
        trimmed_user
    });
    let user_trigger_xml = if trimmed_user.is_empty() {
        String::new()
    } else {
        format!("\n      <UserId>{}</UserId>", escape_xml(trimmed_user))
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>{author_xml}</Author>
    <Description>EcoFlow RIVER 3 UPS Monitor Service (Native V3)</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>{user_trigger_xml}
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>5</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe_xml}</Command>
      <Arguments>{args_xml}</Arguments>
      <WorkingDirectory>{workdir_xml}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Encodes XML as UTF-16LE with BOM (`0xFF 0xFE`) required by `schtasks /Create /XML`.
pub fn encode_utf16le_bom(xml: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + xml.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn resolve_task_name(task_name: Option<&str>) -> Result<&str, String> {
    let name = task_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_TASK_NAME);
    if name.chars().any(|c| c.is_control()) {
        return Err("task name contains invalid control characters".to_string());
    }
    Ok(name)
}

/// Registers or updates the Windows logon autostart task via `schtasks /Create /XML`.
pub fn install_autostart(
    exe_path: &Path,
    config_path: &Path,
    task_name: Option<&str>,
) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

        let abs_exe = std::fs::canonicalize(exe_path).unwrap_or_else(|_| exe_path.to_path_buf());
        let abs_cfg =
            std::fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
        let user_id = current_windows_user();
        let xml = build_task_xml(&abs_exe, &abs_cfg, &user_id);
        let payload = encode_utf16le_bom(&xml);

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path =
            std::env::temp_dir().join(format!("river3-task-{}-{seq}.xml", std::process::id()));
        std::fs::write(&tmp_path, &payload)
            .map_err(|e| format!("failed to write temporary task XML: {e}"))?;

        let tmp_str = tmp_path.to_string_lossy().into_owned();
        let res = run_schtasks(&["/Create", "/TN", name, "/XML", &tmp_str, "/F"]);
        let _ = std::fs::remove_file(&tmp_path);

        match res {
            Ok(out) => {
                let _ = run_schtasks(&["/Run", "/TN", name]);
                Ok(if out.is_empty() {
                    format!("已注册开机自启计划任务 [{name}]")
                } else {
                    format!("已注册开机自启计划任务 [{name}]：{out}")
                })
            }
            Err(err) => Err(format!("注册计划任务失败: {err}")),
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (exe_path, config_path, name);
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Removes the Windows autostart task cleanly.
pub fn uninstall_autostart(task_name: Option<&str>) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        let _ = run_schtasks(&["/End", "/TN", name]);
        run_schtasks(&["/Delete", "/TN", name, "/F"])
            .map(|_| format!("已注销计划任务 [{name}]"))
            .map_err(|err| format!("注销计划任务失败: {err}"))
    }

    #[cfg(not(windows))]
    {
        let _ = name;
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Stops (if running) and starts the scheduled task.
pub fn restart_autostart(task_name: Option<&str>) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        let _ = run_schtasks(&["/End", "/TN", name]);
        run_schtasks(&["/Run", "/TN", name])
            .map(|_| format!("已触发计划任务重启 [{name}]"))
            .map_err(|err| format!("重启计划任务失败: {err}"))
    }

    #[cfg(not(windows))]
    {
        let _ = name;
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Queries the current state and target command of the autostart task.
pub fn query_autostart_status(task_name: Option<&str>) -> TaskStatus {
    let name = match resolve_task_name(task_name) {
        Ok(n) => n,
        Err(err) => {
            return TaskStatus {
                exists: false,
                state: "ERROR".to_string(),
                target: None,
                detail: err,
            };
        }
    };

    #[cfg(windows)]
    {
        match run_schtasks(&["/Query", "/TN", name, "/FO", "LIST", "/V"]) {
            Ok(out) => parse_schtasks_query_output(&out),
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                let missing = lower.contains("cannot find")
                    || lower.contains("does not exist")
                    || err.contains("找不到")
                    || err.contains("不存在");
                TaskStatus {
                    exists: false,
                    state: if missing { "MISSING" } else { "ERROR" }.to_string(),
                    target: None,
                    detail: err,
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = name;
        TaskStatus {
            exists: false,
            state: "UNSUPPORTED".to_string(),
            target: None,
            detail: "Windows Task Scheduler is only supported on Windows".to_string(),
        }
    }
}

#[cfg(any(windows, test))]
#[allow(dead_code)]
fn parse_schtasks_query_output(output: &str) -> TaskStatus {
    let mut state = "UNKNOWN".to_string();
    let mut target: Option<String> = None;

    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("Status") || key == "状态" {
            if !val.is_empty() {
                state = normalize_task_state(val);
            }
        } else if (key.eq_ignore_ascii_case("Task To Run") || key == "要运行的任务")
            && !val.is_empty()
        {
            target = Some(val.to_string());
        }
    }

    TaskStatus {
        exists: true,
        state,
        target,
        detail: "ok".to_string(),
    }
}

#[cfg(any(windows, test))]
#[allow(dead_code)]
fn normalize_task_state(raw: &str) -> String {
    match raw.trim() {
        "正在运行" | "Running" => "Running".to_string(),
        "就绪" | "Ready" => "Ready".to_string(),
        "已禁用" | "Disabled" => "Disabled".to_string(),
        "已排队" | "Queued" => "Queued".to_string(),
        other => other.to_string(),
    }
}

#[cfg(windows)]
fn current_windows_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    match (domain.trim(), user.trim()) {
        ("", "") => String::new(),
        ("", u) => u.to_string(),
        (d, "") => d.to_string(),
        (d, u) => format!("{d}\\{u}"),
    }
}

#[cfg(windows)]
fn run_schtasks(args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("schtasks")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to spawn schtasks: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(if stdout.is_empty() { stderr } else { stdout })
    } else {
        let msg = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit code {}", out.status.code().unwrap_or(-1))
        };
        Err(msg)
    }
}
