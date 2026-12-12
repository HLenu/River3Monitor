//! Read-only verification of the registration created by build_task_xml.
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logon {
    Enabled,
    Missing,
    Disabled,
    NoTrigger,
    WrongTarget,
    Unknown,
    NotChecked,
}

#[cfg(windows)]
pub(super) fn lookup_error(code: windows::core::HRESULT) -> Logon {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    if code == ERROR_FILE_NOT_FOUND.to_hresult() || code == ERROR_PATH_NOT_FOUND.to_hresult() {
        Logon::Missing
    } else {
        Logon::Unknown
    }
}

/// Query by exact name. Only GetTask's file/path-not-found means missing.
pub fn check_logon(name: &str, config: &Path) -> Logon {
    #[cfg(windows)]
    {
        use windows::core::BSTR;

        let name = name.to_owned();
        let config = config.to_owned();
        super::run_com_task(move |folder| {
            // SAFETY: the caller owns this COM apartment until all interfaces are dropped.
            let result = match unsafe { folder.GetTask(&BSTR::from(name.as_str())) } {
                Ok(task) => inspect(&task, &config).unwrap_or(Logon::Unknown),
                Err(e) => lookup_error(e.code()),
            };
            Ok(result)
        })
        .unwrap_or(Logon::Unknown)
    }
    #[cfg(not(windows))]
    {
        let _ = (name, config);
        Logon::NotChecked
    }
}

/// Do not block the caller indefinitely if Task Scheduler is unavailable.
pub fn check_bounded(name: &str, config: &Path) -> Logon {
    let (tx, rx) = std::sync::mpsc::channel();
    let (name, config) = (name.to_owned(), config.to_owned());
    let worker = std::thread::Builder::new()
        .name("river3-logon-check".into())
        .spawn(move || {
            let _ = tx.send(check_logon(&name, &config));
        });
    if worker.is_err() {
        return Logon::Unknown;
    }
    rx.recv_timeout(std::time::Duration::from_secs(3))
        .unwrap_or(Logon::Unknown)
}

#[cfg(any(test, windows))]
fn matches_name(name: &str, current: &str) -> bool {
    let user = current.rsplit('\\').next().unwrap_or("");
    !user.is_empty()
        && (name.eq_ignore_ascii_case(current)
            || (!name.contains('\\') && name.eq_ignore_ascii_case(user)))
}

#[cfg(windows)]
fn current_account(value: &str) -> Option<bool> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::{
        Authorization::ConvertStringSidToSidW, EqualSid, LookupAccountNameW, SECURITY_MAX_SID_SIZE,
    };
    let current = super::current_windows_user();
    if current.is_empty() || value.trim().is_empty() {
        return None;
    }
    let value = value.trim();
    if !value.starts_with("S-1-") {
        return Some(matches_name(value, &current));
    }
    // Task Scheduler can normalize an account name to a SID. Resolve only our own account.
    let mut sid = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
    let mut size = SECURITY_MAX_SID_SIZE;
    let mut domain = [0u16; 256];
    let mut chars = domain.len() as u32;
    let mut kind = 0;
    let current = current.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let task_id = value.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut task_sid = std::ptr::null_mut();
    // SAFETY: buffers are aligned, their lengths are in bytes and UTF-16 units respectively.
    // The SID returned by ConvertStringSidToSidW is released exactly once with LocalFree.
    unsafe {
        if LookupAccountNameW(
            std::ptr::null(),
            current.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut size,
            domain.as_mut_ptr(),
            &mut chars,
            &mut kind,
        ) == 0
        {
            return None;
        }
        if ConvertStringSidToSidW(task_id.as_ptr(), &mut task_sid) == 0 {
            return None;
        }
        let equal = EqualSid(sid.as_mut_ptr().cast(), task_sid) != 0;
        LocalFree(task_sid);
        Some(equal)
    }
}

#[cfg(windows)]
pub(super) fn inspect(
    task: &windows::Win32::System::TaskScheduler::IRegisteredTask,
    config: &Path,
) -> windows::core::Result<Logon> {
    use windows::core::{Interface, BSTR};
    use windows::Win32::System::TaskScheduler::{ILogonTrigger, TASK_TRIGGER_LOGON};

    // SAFETY: all interfaces stay on the dedicated COM thread, with valid out pointers.
    unsafe {
        if !task.Enabled()?.as_bool() {
            return Ok(Logon::Disabled);
        }
        let def = task.Definition()?;
        let triggers = def.Triggers()?;
        let mut count = 0;
        triggers.Count(&mut count)?;
        let mut enabled = false;
        for index in 1..=count {
            let t = triggers.get_Item(index)?;
            let mut kind = Default::default();
            t.Type(&mut kind)?;
            if kind == TASK_TRIGGER_LOGON {
                let mut flag = Default::default();
                t.Enabled(&mut flag)?;
                if flag.as_bool() {
                    let mut owner = BSTR::new();
                    t.cast::<ILogonTrigger>()?.UserId(&mut owner)?;
                    let matches = if owner.is_empty() {
                        Some(true)
                    } else {
                        current_account(&owner.to_string())
                    };
                    match matches {
                        Some(true) => {
                            enabled = true;
                            break;
                        }
                        Some(false) => continue,
                        None => return Ok(Logon::Unknown),
                    }
                }
            }
        }
        if !enabled {
            return Ok(Logon::NoTrigger);
        }
        target(task, config, None)
    }
}

#[cfg(windows)]
pub(super) fn target(
    task: &windows::Win32::System::TaskScheduler::IRegisteredTask,
    config: &Path,
    expected: Option<&Path>,
) -> windows::core::Result<Logon> {
    use windows::core::{Interface, BSTR};
    use windows::Win32::System::TaskScheduler::{IExecAction, TASK_ACTION_EXEC};
    // SAFETY: called by the owner of the live COM apartment. No task mutation.
    unsafe {
        let definition = task.Definition()?;
        let principal = definition.Principal()?;
        let mut account = BSTR::new();
        let mut logon = Default::default();
        principal.UserId(&mut account)?;
        principal.LogonType(&mut logon)?;
        if logon != windows::Win32::System::TaskScheduler::TASK_LOGON_INTERACTIVE_TOKEN {
            return Ok(Logon::WrongTarget);
        }
        match current_account(&account.to_string()) {
            Some(true) => {}
            Some(false) => return Ok(Logon::WrongTarget),
            None => return Ok(Logon::Unknown),
        }
        let actions = definition.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Ok(Logon::WrongTarget);
        }
        let action = actions.get_Item(1)?;
        let mut kind = Default::default();
        action.Type(&mut kind)?;
        if kind != TASK_ACTION_EXEC {
            return Ok(Logon::WrongTarget);
        }
        let exec = action.cast::<IExecAction>()?;
        let (mut exe, mut args) = (BSTR::new(), BSTR::new());
        exec.Path(&mut exe)?;
        exec.Arguments(&mut args)?;
        let exe = exe.to_string();
        if let Some(expected) = expected {
            let path = Path::new(exe.trim().trim_matches('"'));
            if !same_file(path, expected) {
                return Ok(Logon::WrongTarget);
            }
        }
        Ok(check_target(&exe, &args.to_string(), config))
    }
}

#[cfg(any(test, windows))]
fn same_file(path: &Path, expected: &Path) -> bool {
    // A scheduled task must name the installed image itself, not merely a
    // file with the same basename. Do not resolve a broken path as a match.
    match (path.canonicalize(), expected.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(any(test, windows))]
fn check_target(exe: &str, args: &str, config: &Path) -> Logon {
    let path = Path::new(exe.trim().trim_matches('"'));
    let file = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let args = if file.eq_ignore_ascii_case("river3d.exe") {
        args.trim()
    } else if file.eq_ignore_ascii_case("river3.exe") {
        args.trim().strip_prefix("run ").unwrap_or("").trim_start()
    } else {
        return Logon::WrongTarget;
    };
    let Some(raw) = args.strip_prefix("--config ") else {
        return Logon::WrongTarget;
    };
    let raw = raw.trim();
    let target = match raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(s) if !s.contains('"') => s,
        None if !raw.contains(char::is_whitespace) && !raw.contains('"') => raw,
        _ => return Logon::WrongTarget,
    };
    if !path.is_absolute() || !Path::new(target).is_absolute() {
        return Logon::WrongTarget;
    }
    for item in [path, Path::new(target)] {
        match item.metadata() {
            Ok(info) if info.is_file() => {}
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Logon::Unknown,
            _ => return Logon::WrongTarget,
        }
    }
    // An adjacent installed image takes precedence over an old copy in another directory.
    // An explicitly external config directory may contain no binaries at all.
    let adjacent = config.with_file_name(file);
    match adjacent.try_exists() {
        Err(_) => return Logon::Unknown,
        Ok(true) if !same_file(path, &adjacent) => return Logon::WrongTarget,
        _ => {}
    }
    if river3_ipc::pipe_name_for_config(config)
        == river3_ipc::pipe_name_for_config(Path::new(target))
    {
        Logon::Enabled
    } else {
        Logon::WrongTarget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_user_and_domain_without_substring_matching() {
        assert!(matches_name("owner", r"PC\Owner"));
        assert!(matches_name(r"pc\Owner", r"PC\Owner"));
        assert!(!matches_name(r"OTHER\Owner", r"PC\Owner"));
        assert!(!matches_name("other-owner", r"PC\Owner"));
        assert!(!matches_name("", ""));
    }

    #[cfg(windows)]
    #[test]
    fn access_denied_is_not_a_missing_task() {
        use windows::Win32::Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, E_ACCESSDENIED,
        };
        assert_eq!(lookup_error(E_ACCESSDENIED), Logon::Unknown);
        assert_eq!(
            lookup_error(ERROR_FILE_NOT_FOUND.to_hresult()),
            Logon::Missing
        );
        assert_eq!(
            lookup_error(ERROR_PATH_NOT_FOUND.to_hresult()),
            Logon::Missing
        );
    }

    #[test]
    fn checks_both_generated_commands_and_rejects_a_different_config() {
        let dir = std::env::temp_dir().join(format!("river3 task {}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let config = dir.join("monitor.toml");
        std::fs::write(&config, "").unwrap();
        for (file, prefix) in [("river3d.exe", ""), ("river3.exe", "run ")] {
            let exe = dir.join(file);
            let args = format!("{prefix}--config \"{}\"", config.display());
            let path = exe.to_str().unwrap();
            assert_eq!(check_target(path, &args, &config), Logon::WrongTarget);
            std::fs::write(&exe, "").unwrap();
            assert_eq!(check_target(path, &args, &config), Logon::Enabled);
            let copy = dir.join("old");
            std::fs::create_dir(&copy).unwrap();
            let wrong = copy.join(file);
            std::fs::write(&wrong, "").unwrap();
            assert_eq!(
                check_target(wrong.to_str().unwrap(), &args, &config),
                Logon::WrongTarget
            );
            std::fs::remove_file(wrong).unwrap();
            std::fs::remove_dir(copy).unwrap();
            assert!(same_file(&exe, &exe));
            assert!(!same_file(&exe, &config));
            assert!(!same_file(&exe, &dir.join("elsewhere").join(file)));
            assert_eq!(
                check_target(path, &args, &dir.join("other.toml")),
                Logon::WrongTarget
            );
            assert_eq!(check_target(path, "--help", &config), Logon::WrongTarget);
            std::fs::remove_file(exe).unwrap();
        }
        std::fs::remove_file(config).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
