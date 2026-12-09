//! Cross-process single-instance guard (Windows Named Mutex + V2-compatible `.monitor.lock`).

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Errors returned while acquiring the single-instance lock.
#[derive(Debug, Error)]
pub enum InstanceError {
    #[error("another River3Monitor instance is already running for this config")]
    AlreadyRunning,
    #[error("instance lock I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Computes the canonicalized config path string used for mutex naming and lock derivation.
fn canonical_config_string(config_path: &Path) -> String {
    let resolved = resolve_config_path(config_path);
    let mut normalized = resolved.to_string_lossy().into_owned();
    if cfg!(windows) {
        if let Some(stripped) = normalized.strip_prefix(r"\\?\") {
            normalized = stripped.to_owned();
        }
        normalized = normalized.to_lowercase();
    }
    normalized
}

fn resolve_config_path(config_path: &Path) -> PathBuf {
    fs::canonicalize(config_path).unwrap_or_else(|_| {
        if config_path.is_absolute() {
            config_path.to_path_buf()
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(config_path)
        } else {
            config_path.to_path_buf()
        }
    })
}

/// Returns the V2-compatible lock file path `<config_path>.monitor.lock`.
pub fn lock_path_for(config_path: &Path) -> PathBuf {
    let resolved = resolve_config_path(config_path);
    let mut os = resolved.into_os_string();
    os.push(".monitor.lock");
    PathBuf::from(os)
}

/// Computes the deterministic Windows Named Mutex name `Local\River3MonitorV3_<12hex>`.
pub fn mutex_name_for_config(config_path: &Path) -> String {
    let normalized = canonical_config_string(config_path);
    let digest = Sha256::digest(normalized.as_bytes());
    let hex = format!("{digest:x}");
    format!(r"Local\River3MonitorV3_{}", &hex[..12])
}

/// RAII single-instance lock holding both the Windows Named Mutex and `.monitor.lock`.
#[derive(Debug)]
pub struct InstanceGuard {
    lock_file: File,
    #[cfg(windows)]
    #[allow(dead_code)]
    mutex: WinMutexHandle,
    #[cfg(not(windows))]
    lock_path: PathBuf,
}

impl InstanceGuard {
    /// Acquires exclusive ownership for `config_path`, returning `AlreadyRunning` if held.
    pub fn try_acquire(config_path: &Path) -> Result<Self, InstanceError> {
        let lock_path = lock_path_for(config_path);
        acquire_platform(config_path, &lock_path)
    }

    /// Non-destructively probes whether an instance is currently active for `config_path`.
    pub fn is_instance_active(config_path: &Path) -> bool {
        is_active_platform(config_path)
    }
}

#[cfg(windows)]
#[derive(Debug)]
struct WinMutexHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: A Win32 Mutex handle created with `bInitialOwner = 0` has no thread-affinity
// requirement for `CloseHandle`; it only keeps the kernel object alive until `Drop`.
unsafe impl Send for WinMutexHandle {}

#[cfg(windows)]
// SAFETY: `WinMutexHandle` exposes no mutable operations after creation and is only closed in `Drop`.
unsafe impl Sync for WinMutexHandle {}

#[cfg(windows)]
impl Drop for WinMutexHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned valid HANDLE obtained from `CreateMutexW`.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn acquire_platform(config_path: &Path, lock_path: &Path) -> Result<InstanceGuard, InstanceError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, ERROR_LOCK_VIOLATION, HANDLE,
    };
    use windows_sys::Win32::Storage::FileSystem::LockFile;
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let mutex_name = mutex_name_for_config(config_path);
    let wide = to_wide_null(&mutex_name);

    // SAFETY: `wide` is NUL-terminated UTF-16; `lpMutexAttributes` is null.
    let raw_mutex = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
    if raw_mutex.is_null() {
        let code = unsafe { GetLastError() };
        return Err(InstanceError::Io(std::io::Error::from_raw_os_error(
            code as i32,
        )));
    }
    let last_err = unsafe { GetLastError() };
    let mutex = WinMutexHandle(raw_mutex);
    if last_err == ERROR_ALREADY_EXISTS {
        drop(mutex);
        return Err(InstanceError::AlreadyRunning);
    }

    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;

    let raw_file = lock_file.as_raw_handle() as HANDLE;
    // SAFETY: `raw_file` is a valid open file handle; locking byte `[0, 1)` is non-blocking
    // and interoperable with V2 Python's `msvcrt.locking(..., LK_NBLCK, 1)`.
    // We already own the brand-new V3 Named Mutex, so retry briefly on transient
    // `ERROR_LOCK_VIOLATION` in case a concurrent `is_instance_active()` probe is
    // momentarily testing the lock file.
    let mut locked = 0;
    let mut last_lock_err = 0;
    for attempt in 0..5 {
        locked = unsafe { LockFile(raw_file, 0, 0, 1, 0) };
        if locked != 0 {
            break;
        }
        last_lock_err = unsafe { GetLastError() };
        if last_lock_err != ERROR_LOCK_VIOLATION || attempt == 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if locked == 0 {
        drop(lock_file);
        drop(mutex);
        if last_lock_err == ERROR_LOCK_VIOLATION {
            return Err(InstanceError::AlreadyRunning);
        }
        return Err(InstanceError::Io(std::io::Error::from_raw_os_error(
            last_lock_err as i32,
        )));
    }

    Ok(InstanceGuard { mutex, lock_file })
}

#[cfg(windows)]
fn is_active_platform(config_path: &Path) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_LOCK_VIOLATION, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{LockFile, UnlockFile};
    use windows_sys::Win32::System::Threading::OpenMutexW;

    let mutex_name = mutex_name_for_config(config_path);
    let wide = to_wide_null(&mutex_name);
    // `SYNCHRONIZE` access right = 0x0010_0000. Read-only check; never creates the mutex.
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let existing = unsafe { OpenMutexW(0x0010_0000, 0, wide.as_ptr()) };
    if !existing.is_null() {
        // SAFETY: `existing` is a valid opened HANDLE.
        unsafe { CloseHandle(existing) };
        return true;
    }

    // Also probe V2 `.monitor.lock` without creating the V3 Named Mutex so concurrent
    // `is_instance_active()` calls can never steal the mutex from a starting daemon.
    let lock_path = lock_path_for(config_path);
    let Ok(lock_file) = OpenOptions::new().read(true).open(&lock_path) else {
        return false;
    };
    let raw_file = lock_file.as_raw_handle() as HANDLE;
    // SAFETY: `raw_file` is a valid open file handle.
    let locked = unsafe { LockFile(raw_file, 0, 0, 1, 0) };
    if locked != 0 {
        // SAFETY: immediately release the byte lock we just tested.
        unsafe {
            UnlockFile(raw_file, 0, 0, 1, 0);
        }
        false
    } else {
        let code = unsafe { GetLastError() };
        code == ERROR_LOCK_VIOLATION
    }
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::UnlockFile;

        let raw_file = self.lock_file.as_raw_handle() as HANDLE;
        // SAFETY: unlocks the 1-byte region locked in `acquire_platform` prior to closing `lock_file` and `mutex`.
        unsafe {
            UnlockFile(raw_file, 0, 0, 1, 0);
        }
    }
}

#[cfg(not(windows))]
fn process_locks() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static LOCKS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

#[cfg(not(windows))]
fn acquire_platform(_config_path: &Path, lock_path: &Path) -> Result<InstanceGuard, InstanceError> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;

    let key = lock_path.to_path_buf();
    let mut guard = process_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !guard.insert(key.clone()) {
        return Err(InstanceError::AlreadyRunning);
    }

    Ok(InstanceGuard {
        lock_file,
        lock_path: key,
    })
}

#[cfg(not(windows))]
fn is_active_platform(config_path: &Path) -> bool {
    let key = lock_path_for(config_path);
    let guard = process_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.contains(&key)
}

#[cfg(not(windows))]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = &self.lock_file;
        let mut guard = process_locks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&self.lock_path);
    }
}
