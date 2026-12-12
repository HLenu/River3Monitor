//! Windows Task Scheduler integration using native Windows `ITaskService` COM API
//! (zero `schtasks.exe` subprocess, locale-independent, and no temp XML files).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub mod logon;
pub const DEFAULT_TASK_NAME: &str = "EcoFlow-River3-Monitor";

/// Current status of a scheduled autostart task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStatus {
    pub exists: bool,
    pub state: String,
    pub target: Option<String>,
    pub detail: String,
}

fn strip_extended_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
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
    let exe_clean = strip_extended_prefix(exe_path.to_path_buf());
    let cfg_clean = strip_extended_prefix(config_path.to_path_buf());
    let exe_str = exe_clean.to_string_lossy();
    let cfg_str = cfg_clean.to_string_lossy();
    let workdir = exe_clean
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
    let principal_user_xml = if trimmed_user.is_empty() {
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
    <Principal id="Author">{principal_user_xml}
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

/// Registers or updates the Windows logon autostart task via native `ITaskService` COM.
pub fn install_autostart(
    exe_path: &Path,
    config_path: &Path,
    task_name: Option<&str>,
) -> Result<String, String> {
    register(exe_path, config_path, task_name, false)
}

/// Explicit user opt-in during setup. Never update or immediately run an existing task.
pub fn register_for_setup(
    exe_path: &Path,
    config_path: &Path,
    task_name: Option<&str>,
) -> Result<String, String> {
    register(exe_path, config_path, task_name, true)
}

fn register(
    exe_path: &Path,
    config_path: &Path,
    task_name: Option<&str>,
    setup: bool,
) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        let abs_exe = strip_extended_prefix(
            std::fs::canonicalize(exe_path).unwrap_or_else(|_| exe_path.to_path_buf()),
        );
        let abs_cfg = strip_extended_prefix(
            std::fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf()),
        );
        let user_id = current_windows_user();
        let xml = build_task_xml(&abs_exe, &abs_cfg, &user_id);
        let name_owned = name.to_string();

        run_com_task(move |folder| {
            use windows::core::BSTR;
            use windows::Win32::System::TaskScheduler::{
                TASK_CREATE, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
            };
            use windows::Win32::System::Variant::VARIANT;

            if setup {
                // SAFETY: same COM apartment. TASK_CREATE also closes the check/create race.
                match unsafe { folder.GetTask(&BSTR::from(name_owned.as_str())) } {
                    Ok(existing) => {
                        if logon::target(&existing, &abs_cfg, Some(&abs_exe)).ok()
                            == Some(logon::Logon::Enabled)
                            && logon::inspect(&existing, &abs_cfg).ok()
                                == Some(logon::Logon::Enabled)
                        {
                            return Ok("已有匹配的登录任务，保持原设置".to_owned());
                        }
                        return Err("同名任务已存在但未通过核对，已保留原设置".to_owned());
                    }
                    Err(error) if logon::lookup_error(error.code()) == logon::Logon::Missing => {}
                    Err(_) => return Err("无法核对已有任务，未写入".to_owned()),
                }
            }
            let empty = VARIANT::default();
            let user_var = if user_id.trim().is_empty() {
                VARIANT::default()
            } else {
                VARIANT::from(BSTR::from(user_id.trim()))
            };
            // SAFETY: COM is initialized on this dedicated thread; all BSTR/VARIANT args are valid.
            let registered = unsafe {
                folder.RegisterTask(
                    &BSTR::from(name_owned.as_str()),
                    &BSTR::from(xml.as_str()),
                    if setup {
                        TASK_CREATE.0
                    } else {
                        TASK_CREATE_OR_UPDATE.0
                    },
                    &user_var,
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &empty,
                )
            }
            .map_err(|e| format!("注册计划任务失败: {e}"))?;

            if setup {
                if logon::inspect(&registered, &abs_cfg).ok() != Some(logon::Logon::Enabled)
                    || logon::target(&registered, &abs_cfg, Some(&abs_exe)).ok()
                        != Some(logon::Logon::Enabled)
                {
                    return Err("登录任务写入后未能核实，请检查系统诊断".to_owned());
                }
            } else {
                // Preserve the existing explicit CLI install behavior.
                let _ = unsafe { registered.Run(&empty) };
            }
            Ok(format!("已注册登录自启计划任务 [{name_owned}]"))
        })
    }

    #[cfg(not(windows))]
    {
        let _ = (exe_path, config_path, name, setup);
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Setup may only remove a task targeting this installation and config.
pub fn remove_for_setup(
    exe: &Path,
    config: &Path,
    task_name: Option<&str>,
) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;
    #[cfg(windows)]
    {
        let (exe, config, name) = (exe.to_owned(), config.to_owned(), name.to_owned());
        run_com_task(move |folder| {
            use windows::core::BSTR;
            let task_name = BSTR::from(name.as_str());
            // SAFETY: all COM interfaces stay in the worker apartment.
            let task = match unsafe { folder.GetTask(&task_name) } {
                Ok(task) => task,
                Err(e) if logon::lookup_error(e.code()) == logon::Logon::Missing => {
                    return Ok("未找到登录任务".to_owned())
                }
                Err(_) => return Err("登录任务查询失败，已保留原任务".to_owned()),
            };
            if logon::target(&task, &config, Some(&exe)).ok() != Some(logon::Logon::Enabled) {
                return Err("同名任务不属于此安装或无法核实，已保留原任务".to_owned());
            }
            unsafe { folder.DeleteTask(&task_name, 0) }
                .map_err(|_| "无法注销匹配的登录任务".to_owned())?;
            Ok("已注销本安装的登录任务".to_owned())
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, config, name);
        Err("Windows Task Scheduler is only supported on Windows".to_owned())
    }
}

/// Removes the Windows autostart task cleanly via native `ITaskService` COM.
pub fn uninstall_autostart(task_name: Option<&str>) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        let name_owned = name.to_string();
        run_com_task(move |folder| {
            use windows::core::BSTR;

            let bstr = BSTR::from(name_owned.as_str());
            // SAFETY: COM is initialized on this dedicated thread.
            if let Ok(task) = unsafe { folder.GetTask(&bstr) } {
                let _ = unsafe { task.Stop(0) };
            }
            unsafe { folder.DeleteTask(&bstr, 0) }.map_err(|e| format!("注销计划任务失败: {e}"))?;
            Ok(format!("已注销计划任务 [{name_owned}]"))
        })
    }

    #[cfg(not(windows))]
    {
        let _ = name;
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Stops (if running) and starts the scheduled task via native `ITaskService` COM.
pub fn restart_autostart(task_name: Option<&str>) -> Result<String, String> {
    let name = resolve_task_name(task_name)?;

    #[cfg(windows)]
    {
        let name_owned = name.to_string();
        run_com_task(move |folder| {
            use windows::core::BSTR;
            use windows::Win32::System::Variant::VARIANT;

            let bstr = BSTR::from(name_owned.as_str());
            // SAFETY: COM is initialized on this dedicated thread.
            let task =
                unsafe { folder.GetTask(&bstr) }.map_err(|e| format!("重启计划任务失败: {e}"))?;
            let _ = unsafe { task.Stop(0) };
            let empty = VARIANT::default();
            unsafe { task.Run(&empty) }.map_err(|e| format!("重启计划任务失败: {e}"))?;
            Ok(format!("已触发计划任务重启 [{name_owned}]"))
        })
    }

    #[cfg(not(windows))]
    {
        let _ = name;
        Err("Windows Task Scheduler is only supported on Windows".to_string())
    }
}

/// Queries the current state and target command of the autostart task via native `ITaskService` COM.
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
        let name_owned = name.to_string();
        match run_com_task(move |folder| {
            use windows::core::{Interface, BSTR};
            use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
            use windows::Win32::System::TaskScheduler::{
                IExecAction, TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY,
                TASK_STATE_RUNNING,
            };

            let bstr = BSTR::from(name_owned.as_str());
            // SAFETY: COM is initialized on this dedicated thread.
            let task = match unsafe { folder.GetTask(&bstr) } {
                Ok(t) => t,
                Err(err) => {
                    let hr = err.code();
                    let missing = hr == ERROR_FILE_NOT_FOUND.to_hresult()
                        || hr == ERROR_PATH_NOT_FOUND.to_hresult();
                    return Ok(TaskStatus {
                        exists: false,
                        state: if missing { "MISSING" } else { "ERROR" }.to_string(),
                        target: None,
                        detail: err.to_string(),
                    });
                }
            };

            let state = match unsafe { task.State() } {
                Ok(s) if s == TASK_STATE_RUNNING => "Running",
                Ok(s) if s == TASK_STATE_READY => "Ready",
                Ok(s) if s == TASK_STATE_DISABLED => "Disabled",
                Ok(s) if s == TASK_STATE_QUEUED => "Queued",
                _ => "UNKNOWN",
            }
            .to_string();

            let mut target = None;
            if let Ok(def) = unsafe { task.Definition() } {
                if let Ok(actions) = unsafe { def.Actions() } {
                    let mut count = 0i32;
                    if unsafe { actions.Count(&mut count) }.is_ok() && count > 0 {
                        if let Ok(action) = unsafe { actions.get_Item(1) } {
                            if let Ok(exec) = action.cast::<IExecAction>() {
                                let mut p = BSTR::new();
                                let mut a = BSTR::new();
                                let _ = unsafe { exec.Path(&mut p) };
                                let _ = unsafe { exec.Arguments(&mut a) };
                                let combined = format!("{p} {a}").trim().to_string();
                                if !combined.is_empty() {
                                    target = Some(combined);
                                }
                            }
                        }
                    }
                }
            }

            Ok(TaskStatus {
                exists: true,
                state,
                target,
                detail: "ok".to_string(),
            })
        }) {
            Ok(status) => status,
            Err(err) => TaskStatus {
                exists: false,
                state: "ERROR".to_string(),
                target: None,
                detail: err,
            },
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

#[cfg(windows)]
fn run_com_task<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&windows::Win32::System::TaskScheduler::ITaskFolder) -> Result<T, String>
        + Send
        + 'static,
{
    std::thread::spawn(move || {
        use windows::core::BSTR;
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        };
        use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
        use windows::Win32::System::Variant::VARIANT;

        // SAFETY: Dedicated worker thread initializes MTA COM and releases all COM interfaces before CoUninitialize.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let initialized = hr.is_ok();
        if !initialized {
            return Err(format!("COM initialization failed: {hr:?}"));
        }

        let outcome = (|| {
            let service: ITaskService =
                unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| format!("TaskScheduler COM create failed: {e}"))?;
            let empty = VARIANT::default();
            unsafe { service.Connect(&empty, &empty, &empty, &empty) }
                .map_err(|e| format!("TaskScheduler connect failed: {e}"))?;
            let folder = unsafe { service.GetFolder(&BSTR::from(r"\")) }
                .map_err(|e| format!("TaskScheduler root folder failed: {e}"))?;
            f(&folder)
        })();

        // SAFETY: All COM interfaces created inside the closure above have been dropped.
        unsafe { CoUninitialize() };
        outcome
    })
    .join()
    .map_err(|_| "Task Scheduler COM worker panicked".to_string())?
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
