//! Production OS shutdown safety executor with crash-safe lease recovery and cross-process locking.

use river3_core::alerts::{Notice, NoticeKind, NoticeLevel};
use river3_ipc::ShutdownStatus;
use river3_storage::config::SafetyConfig;
use river3_storage::lease::{
    active_deadline, clear_lease, lease_path_for, save_lease, LeaseState, ShutdownLease,
};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(25);
const SCHEDULE_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(15);
const MIN_GRACE_SECONDS: u64 = 10;
const MAX_PIPE_CAPTURE_BYTES: usize = 8 * 1024;
const PIPE_JOIN_DEADLINE: Duration = Duration::from_millis(500);

/// Result of executing an OS shutdown or cancel command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    pub exit_code: i32,
    pub output: String,
}

/// Abstraction over OS process execution for deterministic shutdown testing.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program_or_shell: &str,
        use_shell: bool,
        timeout: Duration,
    ) -> Result<CommandOutcome, String>;
}

/// Default OS process runner executing `shutdown.exe` directly or custom commands via `cmd /C` / `sh -c`.
#[derive(Debug, Default)]
pub struct OsCommandRunner;

impl CommandRunner for OsCommandRunner {
    fn run(
        &self,
        program_or_shell: &str,
        use_shell: bool,
        timeout: Duration,
    ) -> Result<CommandOutcome, String> {
        let mut cmd = build_os_command(program_or_shell, use_shell)?;
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let out_rx = spawn_bounded_pipe_reader(stdout_pipe);
        let err_rx = spawn_bounded_pipe_reader(stderr_pipe);

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out_rx.recv_timeout(PIPE_JOIN_DEADLINE);
                        let _ = err_rx.recv_timeout(PIPE_JOIN_DEADLINE);
                        return Err(format!("command timed out after {}s", timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = out_rx.recv_timeout(PIPE_JOIN_DEADLINE);
                    let _ = err_rx.recv_timeout(PIPE_JOIN_DEADLINE);
                    return Err(format!("wait failed: {e}"));
                }
            }
        };

        let stdout = out_rx.recv_timeout(PIPE_JOIN_DEADLINE).unwrap_or_default();
        let stderr = err_rx.recv_timeout(PIPE_JOIN_DEADLINE).unwrap_or_default();
        let combined = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };

        Ok(CommandOutcome {
            exit_code: status.code().unwrap_or(-1),
            output: truncate_chars(&combined, 120),
        })
    }
}

fn spawn_bounded_pipe_reader<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let text = read_pipe_bounded(pipe);
        let _ = tx.send(text);
    });
    rx
}

fn read_pipe_bounded<R: Read>(pipe: Option<R>) -> String {
    let Some(mut reader) = pipe else {
        return String::new();
    };
    let mut captured = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if captured.len() < MAX_PIPE_CAPTURE_BYTES {
                    let remaining = MAX_PIPE_CAPTURE_BYTES - captured.len();
                    let take = n.min(remaining);
                    captured.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    String::from_utf8_lossy(&captured).into_owned()
}

fn build_os_command(program_or_shell: &str, use_shell: bool) -> Result<Command, String> {
    let trimmed = program_or_shell.trim();
    if trimmed.is_empty() {
        return Err("empty command".to_string());
    }
    if use_shell {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("cmd");
            cmd.arg("/C").arg(trimmed);
            return Ok(cmd);
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(trimmed);
            return Ok(cmd);
        }
    }

    let args = split_command_args(trimmed);
    let Some((prog, rest)) = args.split_first() else {
        return Err("empty command".to_string());
    };
    let mut cmd = Command::new(prog);
    cmd.args(rest);
    Ok(cmd)
}

/// Splits a command string on whitespace while preserving `"..."` quoted segments.
fn split_command_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

/// Returns the cross-process lock path `<state_file>.shutdown.lock`.
pub fn shutdown_lock_path_for(state_file: &Path) -> PathBuf {
    let mut os = state_file.as_os_str().to_os_string();
    os.push(".shutdown.lock");
    PathBuf::from(os)
}

fn in_process_lock_for(lock_path: &Path) -> Arc<Mutex<()>> {
    static PATH_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = PATH_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(lock_path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn with_shutdown_lock<T>(
    state_file: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let lock_path = shutdown_lock_path_for(state_file);
    let path_mutex = in_process_lock_for(&lock_path);
    let _in_proc = path_mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create lock dir failed: {e}"))?;
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("open shutdown lock failed: {e}"))?;

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_LOCK_VIOLATION, HANDLE};
        use windows_sys::Win32::Storage::FileSystem::{LockFile, UnlockFile};

        let handle = file.as_raw_handle() as HANDLE;
        let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
        loop {
            // SAFETY: `handle` is an open file handle; locking byte `[0, 1)` matches V2 `msvcrt.locking`.
            let locked = unsafe { LockFile(handle, 0, 0, 1, 0) };
            if locked != 0 {
                break;
            }
            let code = unsafe { GetLastError() };
            if code != ERROR_LOCK_VIOLATION || Instant::now() >= deadline {
                return Err(format!("acquire shutdown lock failed (Win32 error {code})"));
            }
            std::thread::sleep(LOCK_RETRY_INTERVAL);
        }

        let result = f();
        // SAFETY: `handle` holds the lock acquired immediately above.
        unsafe {
            UnlockFile(handle, 0, 0, 1, 0);
        }
        result
    }

    #[cfg(not(windows))]
    {
        let _ = file;
        let _ = (LOCK_RETRY_INTERVAL, LOCK_WAIT_TIMEOUT);
        f()
    }
}

#[derive(Clone, Debug, Default)]
struct DeadlineState {
    latched: bool,
    shutdown_deadline: Option<Instant>,
    deadline_epoch: Option<f64>,
    owned_lease: Option<ShutdownLease>,
    lease_persisted: bool,
    cancel_command: String,
    cancel_shell: bool,
}

impl DeadlineState {
    fn clear(&mut self) {
        self.latched = false;
        self.shutdown_deadline = None;
        self.deadline_epoch = None;
        self.owned_lease = None;
        self.lease_persisted = false;
    }

    fn expire_if_elapsed(&mut self) -> bool {
        // Running countdown expiry is strictly monotonic so wall-clock NTP jumps cannot drop ownership.
        if self
            .shutdown_deadline
            .is_some_and(|dl| Instant::now() >= dl)
        {
            self.clear();
            true
        } else {
            false
        }
    }
}

/// Crash-hardened OS shutdown executor matching the V2 safety contract.
pub struct ShutdownExecutor {
    state_file: PathBuf,
    cfg: SafetyConfig,
    runner: Arc<dyn CommandRunner>,
    configured_cancel: String,
    configured_cancel_shell: bool,
    apply_error: String,
    state: Mutex<DeadlineState>,
}

impl ShutdownExecutor {
    /// Constructs a new executor, recovering any valid persisted lease and reconciling config.
    pub fn new(state_file: PathBuf, cfg: SafetyConfig, runner: Arc<dyn CommandRunner>) -> Self {
        let (configured_cancel, configured_cancel_shell) = configured_cancel_from(&cfg);
        let initial_state = DeadlineState {
            cancel_command: configured_cancel.clone(),
            cancel_shell: configured_cancel_shell,
            ..DeadlineState::default()
        };

        let mut exec = Self {
            state_file,
            cfg,
            runner,
            configured_cancel,
            configured_cancel_shell,
            apply_error: String::new(),
            state: Mutex::new(initial_state),
        };
        exec.restore_lease();
        let _ = exec.reconcile_config();
        exec
    }

    fn restore_lease(&mut self) {
        let grace = self.effective_grace();
        let now_epoch = current_epoch_secs();
        match read_lease_classified(&self.state_file) {
            LeaseRead::Found(lease) => {
                if !lease.is_complete() {
                    tracing::warn!(
                        state = ?lease.state,
                        "clearing incomplete shutdown lease without cancelling OS shutdowns to avoid interfering with unrelated system tasks"
                    );
                    let _ = clear_lease(&self.state_file);
                    return;
                }
                if let Some(dl_epoch) = active_deadline(&lease, grace, now_epoch) {
                    let remaining = (dl_epoch - now_epoch).max(0.0);
                    let state_kind = lease.state;
                    let mut st = self.lock_state();
                    st.latched = true;
                    st.cancel_command = lease.cancel_command.clone();
                    st.cancel_shell = lease.cancel_shell;
                    st.deadline_epoch = Some(dl_epoch);
                    st.shutdown_deadline =
                        Some(Instant::now() + Duration::from_secs_f64(remaining));
                    st.owned_lease = Some(lease);
                    st.lease_persisted = true;
                    match state_kind {
                        LeaseState::Active => tracing::warn!(
                            remaining_secs = remaining as u64,
                            "restored active pre-restart shutdown countdown lease"
                        ),
                        LeaseState::Pending => tracing::warn!(
                            remaining_secs = remaining as u64,
                            "restored pending pre-crash shutdown intent lease; treating countdown as recoverable"
                        ),
                    }
                } else {
                    let _ = clear_lease(&self.state_file);
                }
            }
            LeaseRead::Missing => {}
            LeaseRead::Corrupt(err) => {
                tracing::warn!(
                    error = %err,
                    "clearing corrupt shutdown lease without cancelling OS shutdowns to avoid interfering with unrelated system tasks"
                );
                let _ = clear_lease(&self.state_file);
            }
            LeaseRead::IoError(err) => {
                tracing::warn!(
                    error = %err,
                    "unreadable shutdown lease on startup; refusing to cancel unrelated OS shutdowns"
                );
            }
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, DeadlineState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn effective_grace(&self) -> u64 {
        self.cfg.grace_seconds.max(MIN_GRACE_SECONDS)
    }

    fn expire_state(&self, st: &mut DeadlineState) {
        if st.expire_if_elapsed() {
            let _ = clear_lease(&self.state_file);
        }
    }

    /// Returns whether an in-memory shutdown trigger or dry-run drill is latched.
    pub fn is_latched(&self) -> bool {
        let mut st = self.lock_state();
        self.expire_state(&mut st);
        st.latched
    }

    /// Returns the last configuration disarm error, if any.
    pub fn apply_error(&self) -> &str {
        &self.apply_error
    }

    /// Reconciles active owned countdowns against current config (cancels real lease when disarmed).
    pub fn reconcile_config(&mut self) -> Option<Notice> {
        let has_active_deadline = {
            let mut st = self.lock_state();
            self.expire_state(&mut st);
            st.shutdown_deadline.is_some()
        };

        self.apply_error.clear();
        if (!self.cfg.auto_shutdown || self.cfg.dry_run) && has_active_deadline {
            let notice = self.cancel_pending("安全关机配置已停用或切换为演练", "");
            if let Some(ref n) = notice {
                if n.level == NoticeLevel::Error {
                    self.apply_error = if n.body.is_empty() {
                        n.title.clone()
                    } else {
                        n.body.clone()
                    };
                }
            }
            return notice;
        }
        None
    }

    /// Updates `SafetyConfig`, preserving active owned deadlines if still armed or cancelling if disarmed.
    pub fn update_config(&mut self, cfg: SafetyConfig) -> Option<Notice> {
        let (configured_cancel, configured_cancel_shell) = configured_cancel_from(&cfg);
        self.cfg = cfg;
        self.configured_cancel = configured_cancel.clone();
        self.configured_cancel_shell = configured_cancel_shell;

        {
            let mut st = self.lock_state();
            self.expire_state(&mut st);
            if st.shutdown_deadline.is_none() {
                st.cancel_command = configured_cancel;
                st.cancel_shell = configured_cancel_shell;
                if self.cfg.dry_run || !self.cfg.auto_shutdown {
                    st.latched = false;
                }
            }
        }

        self.reconcile_config()
    }

    /// Schedules an OS shutdown (or logs a dry-run simulation) after executing `preflight` under lock.
    pub fn schedule_shutdown(
        &mut self,
        soc: f64,
        scope: &str,
        preflight: impl FnOnce() -> bool,
    ) -> Option<Notice> {
        {
            let mut st = self.lock_state();
            self.expire_state(&mut st);
            if st.latched {
                return None;
            }
        }

        let grace = self.effective_grace();
        let custom_cmd = self.cfg.command.trim();
        let use_shell = !custom_cmd.is_empty();
        let command = if use_shell {
            custom_cmd.replace("{seconds}", &grace.to_string())
        } else {
            format!(r#"shutdown /s /t {grace} /c "RIVER 3 battery low ({soc:.0}%)""#)
        };
        let display_command = redacted_command_label(use_shell, &command, grace);

        let mut preflight = Some(preflight);
        let outcome = with_shutdown_lock(&self.state_file, || {
            if let Some(check) = preflight.take() {
                if !check() {
                    return Ok(ScheduleResult::Aborted);
                }
            }

            if self.cfg.dry_run {
                tracing::info!(command = %display_command, "[DRY-RUN] simulated shutdown command");
                let mut st = self.lock_state();
                st.latched = true;
                return Ok(ScheduleResult::DryRun);
            }

            let cancel_cmd = self.configured_cancel.clone();
            let cancel_shell = self.configured_cancel_shell;
            let started_instant = Instant::now();
            let started_epoch = current_epoch_secs();

            // Phase 1 (write-ahead): persist a recoverable Pending intent BEFORE invoking the OS
            // command so a crash or Phase 2 write failure cannot orphan an active OS countdown.
            let pending_window = Duration::from_secs(grace) + SCHEDULE_TIMEOUT;
            let pending_lease = ShutdownLease {
                deadline_epoch: started_epoch + pending_window.as_secs_f64(),
                command: command.clone(),
                cancel_command: cancel_cmd.clone(),
                grace,
                cancel_shell,
                state: LeaseState::Pending,
            };
            let pre_write_ok = match save_lease(&self.state_file, &pending_lease) {
                Ok(()) => true,
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        "failed to persist write-ahead pending shutdown lease; proceeding with OS shutdown"
                    );
                    false
                }
            };

            match self.runner.run(&command, use_shell, SCHEDULE_TIMEOUT) {
                Ok(out) if out.exit_code == 0 => {
                    let dl_epoch = started_epoch + grace as f64;
                    let dl_instant = started_instant + Duration::from_secs(grace);
                    let active_lease = ShutdownLease {
                        deadline_epoch: dl_epoch,
                        command: command.clone(),
                        cancel_command: cancel_cmd.clone(),
                        grace,
                        cancel_shell,
                        state: LeaseState::Active,
                    };
                    // Phase 2: promote write-ahead Pending lease to confirmed Active lease.
                    // If promotion fails, `atomic_write` leaves any Phase 1 Pending lease intact.
                    let (lease_warn, lease_persisted) = match save_lease(
                        &self.state_file,
                        &active_lease,
                    ) {
                        Ok(()) => (None, true),
                        Err(err) => {
                            tracing::error!(
                                error = %err,
                                pending_preserved = pre_write_ok,
                                "failed to promote shutdown lease to active; retaining ownership"
                            );
                            (Some(err.to_string()), pre_write_ok)
                        }
                    };
                    let persisted = match read_lease_classified(&self.state_file) {
                        LeaseRead::Found(disk) if disk.is_complete() => disk,
                        _ if pre_write_ok && lease_warn.is_some() => pending_lease,
                        _ => active_lease,
                    };
                    let mut st = self.lock_state();
                    st.latched = true;
                    st.shutdown_deadline = Some(dl_instant);
                    st.deadline_epoch = Some(dl_epoch);
                    st.cancel_command = cancel_cmd;
                    st.cancel_shell = cancel_shell;
                    st.owned_lease = Some(persisted);
                    st.lease_persisted = lease_persisted;
                    Ok(ScheduleResult::Scheduled(lease_warn))
                }
                Ok(out) => {
                    if pre_write_ok {
                        let _ = clear_lease(&self.state_file);
                    }
                    let detail = if out.output.is_empty() {
                        format!("退出码 {}", out.exit_code)
                    } else {
                        out.output
                    };
                    Ok(ScheduleResult::Failed(detail))
                }
                Err(err) if is_definitive_pre_exec_error(&err) => {
                    if pre_write_ok {
                        let _ = clear_lease(&self.state_file);
                    }
                    Ok(ScheduleResult::Failed(err))
                }
                Err(err) => {
                    // Post-spawn ambiguous error (e.g. command timed out): OS may have armed
                    // the countdown, so keep the write-ahead Pending lease and adopt ownership.
                    let persisted = match read_lease_classified(&self.state_file) {
                        LeaseRead::Found(disk) if disk.is_complete() => disk,
                        _ => pending_lease.clone(),
                    };
                    let mut st = self.lock_state();
                    st.latched = true;
                    st.shutdown_deadline = Some(started_instant + pending_window);
                    st.deadline_epoch = Some(pending_lease.deadline_epoch);
                    st.cancel_command = cancel_cmd;
                    st.cancel_shell = cancel_shell;
                    st.owned_lease = Some(persisted);
                    st.lease_persisted = pre_write_ok;
                    Ok(ScheduleResult::Ambiguous(err))
                }
            }
        });

        match outcome {
            Ok(ScheduleResult::Aborted) => None,
            Ok(ScheduleResult::DryRun) => Some(Notice {
                scope: scope.to_string(),
                kind: NoticeKind::Shutdown,
                level: NoticeLevel::Warning,
                title: "⏻ 低电量关机演练".to_string(),
                body: format!("模拟命令：{display_command}"),
                urgent: true,
            }),
            Ok(ScheduleResult::Scheduled(lease_warn)) => {
                self.apply_error.clear();
                tracing::warn!(grace, command = %display_command, "OS shutdown scheduled");
                let mut body = format!(
                    "剩余电量：{soc:.0}%（阈值 {}%）\n已发出关机命令：{display_command}\n倒计时：{grace} 秒\n想取消：在电脑上执行 river3 cancel-shutdown（或 shutdown /a）\n提示：电脑将在电池耗尽前平稳关机，避免硬断电丢失工作数据。",
                    self.cfg.shutdown_at_soc
                );
                if let Some(warn) = lease_warn {
                    body.push_str(&format!(
                        "\n⚠️ 警告：关机倒计时状态写入磁盘失败（{warn}），已保留内存倒计时控制权。"
                    ));
                }
                Some(Notice {
                    scope: scope.to_string(),
                    kind: NoticeKind::Shutdown,
                    level: NoticeLevel::Error,
                    title: format!("⏻ 电量低，{grace} 秒后自动关机"),
                    body,
                    urgent: true,
                })
            }
            Ok(ScheduleResult::Ambiguous(info)) => {
                tracing::error!(
                    error = %info,
                    command = %display_command,
                    "OS shutdown command outcome ambiguous; retaining pending ownership"
                );
                Some(Notice {
                    scope: scope.to_string(),
                    kind: NoticeKind::Shutdown,
                    level: NoticeLevel::Error,
                    title: "⏻ 关机命令状态不确定（已保留待恢复撤防记录）".to_string(),
                    body: format!(
                        "剩余电量：{soc:.0}%（阈值 {}%）\n关机命令执行异常：{info}\n系统可能已启动关机倒计时；已保留预写租约，若市电恢复或手动撤防将尝试取消。",
                        self.cfg.shutdown_at_soc
                    ),
                    urgent: true,
                })
            }
            Ok(ScheduleResult::Failed(info)) | Err(info) => {
                tracing::error!(error = %info, command = %display_command, "OS shutdown execution failed");
                Some(Notice {
                    scope: scope.to_string(),
                    kind: NoticeKind::Shutdown,
                    level: NoticeLevel::Error,
                    title: "⏻ 低电量安全关机执行失败".to_string(),
                    body: format!(
                        "剩余电量：{soc:.0}%（阈值 {}%）\n关机命令执行失败：{info}\n未确认关机倒计时已启动。下一份新鲜停电采样会重新检查。",
                        self.cfg.shutdown_at_soc
                    ),
                    urgent: true,
                })
            }
        }
    }

    /// Triggers a non-destructive drill notice without mutating leases or executing OS commands.
    pub fn trigger_manual_drill(&self, soc: Option<f64>, scope: &str) -> Notice {
        let grace = self.effective_grace();
        let display_soc = soc.unwrap_or(self.cfg.shutdown_at_soc);
        let use_shell = !self.cfg.command.trim().is_empty();
        let native_cmd =
            format!(r#"shutdown /s /t {grace} /c "RIVER 3 battery low ({display_soc:.0}%)""#);
        let display_command = redacted_command_label(use_shell, &native_cmd, grace);
        Notice {
            scope: scope.to_string(),
            kind: NoticeKind::Shutdown,
            level: NoticeLevel::Warning,
            title: "⏻ 低电量关机演练".to_string(),
            body: format!("模拟命令：{display_command}"),
            urgent: true,
        }
    }

    /// Cancels an active owned OS shutdown countdown while guarding against external manual cancellation.
    pub fn cancel_pending(&mut self, reason: &str, scope: &str) -> Option<Notice> {
        let (deadline, owned_lease, lease_persisted, cancel_cmd, cancel_shell) = {
            let mut st = self.lock_state();
            if st.shutdown_deadline.is_none() {
                if st.latched && self.cfg.dry_run {
                    st.latched = false;
                }
                return None;
            }
            (
                st.shutdown_deadline,
                st.owned_lease.clone(),
                st.lease_persisted,
                st.cancel_command.clone(),
                st.cancel_shell,
            )
        };
        let dl = deadline?;

        let result = with_shutdown_lock(&self.state_file, || {
            match read_lease_classified(&self.state_file) {
                LeaseRead::Missing => {
                    if lease_persisted {
                        let mut st = self.lock_state();
                        st.clear();
                        return Ok(CancelResult::AlreadyCleared);
                    }
                    tracing::warn!(
                        "shutdown lease was never persisted to disk; retaining in-memory ownership and attempting OS cancel"
                    );
                }
                LeaseRead::Found(disk_lease) => {
                    if owned_lease.as_ref() != Some(&disk_lease) {
                        let mut st = self.lock_state();
                        st.clear();
                        return Ok(CancelResult::AlreadyCleared);
                    }
                }
                LeaseRead::Corrupt(err) | LeaseRead::IoError(err) => {
                    tracing::warn!(
                        error = %err,
                        "unreadable shutdown lease during cancel; retaining ownership and attempting OS cancel"
                    );
                }
            }

            if Instant::now() < dl {
                let trimmed_cancel = cancel_cmd.trim();
                if trimmed_cancel.is_empty() {
                    return Ok(CancelResult::Failed("原关机记录没有取消命令".to_string()));
                }

                match self
                    .runner
                    .run(trimmed_cancel, cancel_shell, CANCEL_TIMEOUT)
                {
                    Ok(out) if is_cancel_success(trimmed_cancel, cancel_shell, out.exit_code) => {
                        let mut st = self.lock_state();
                        st.clear();
                        let _ = clear_lease(&self.state_file);
                        Ok(CancelResult::Cancelled)
                    }
                    Ok(out) => {
                        let detail = if out.output.is_empty() {
                            format!("退出码 {}", out.exit_code)
                        } else {
                            out.output
                        };
                        Ok(CancelResult::Failed(detail))
                    }
                    Err(err) => Ok(CancelResult::Failed(err)),
                }
            } else {
                let mut st = self.lock_state();
                st.clear();
                let _ = clear_lease(&self.state_file);
                Ok(CancelResult::Expired)
            }
        });

        match result {
            Ok(CancelResult::AlreadyCleared) | Ok(CancelResult::Expired) => None,
            Ok(CancelResult::Cancelled) => {
                tracing::warn!(reason = %reason, "cleared pending shutdown countdown");
                Some(Notice {
                    scope: scope.to_string(),
                    kind: NoticeKind::Shutdown,
                    level: NoticeLevel::Info,
                    title: format!("⏻ {reason}，已清除关机倒计时"),
                    body: String::new(),
                    urgent: false,
                })
            }
            Ok(CancelResult::Failed(info)) | Err(info) => {
                tracing::error!(reason = %reason, error = %info, "failed to cancel shutdown countdown");
                Some(Notice {
                    scope: scope.to_string(),
                    kind: NoticeKind::Shutdown,
                    level: NoticeLevel::Error,
                    title: format!("⏻ {reason}，取消关机失败"),
                    body: info,
                    urgent: true,
                })
            }
        }
    }

    /// Returns current `ShutdownStatus`, expiring only on monotonic elapsed deadline.
    pub fn status(&self, _now_epoch: f64) -> ShutdownStatus {
        let mut st = self.lock_state();
        st.expire_if_elapsed();
        let active_deadline_epoch = if st.shutdown_deadline.is_some() {
            st.deadline_epoch.filter(|dl| dl.is_finite())
        } else {
            None
        };
        ShutdownStatus {
            armed: self.cfg.auto_shutdown,
            dry_run: self.cfg.dry_run,
            active_deadline_epoch,
            grace_seconds: self.effective_grace(),
            cancel_available: !st.cancel_command.trim().is_empty(),
            last_error: (!self.apply_error.is_empty()).then(|| self.apply_error.clone()),
        }
    }
}

/// Standalone manual cancellation for CLI `cancel-shutdown`.
///
/// Clears the persisted lease on exit code `0` or `1116` (for `shutdown /a`),
/// and returns `Ok(...)` only on exit code `0`.
pub fn cancel_shutdown_manual(
    state_file: &Path,
    cfg: &SafetyConfig,
    runner: &dyn CommandRunner,
) -> Result<String, String> {
    let custom = cfg.cancel_command.trim();
    let (cmd, use_shell) = if !custom.is_empty() {
        (custom, true)
    } else {
        ("shutdown /a", false)
    };

    with_shutdown_lock(state_file, || {
        let outcome = runner.run(cmd, use_shell, CANCEL_TIMEOUT)?;
        if is_cancel_success(cmd, use_shell, outcome.exit_code) {
            let _ = clear_lease(state_file);
        }
        if outcome.exit_code == 0 {
            Ok(if outcome.output.is_empty() {
                "OK".to_string()
            } else {
                outcome.output
            })
        } else {
            Err(if outcome.output.is_empty() {
                format!("exit code {}", outcome.exit_code)
            } else {
                outcome.output
            })
        }
    })
}

enum LeaseRead {
    Missing,
    Found(ShutdownLease),
    Corrupt(String),
    IoError(String),
}

fn read_lease_classified(state_file: &Path) -> LeaseRead {
    let path = lease_path_for(state_file);
    match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<ShutdownLease>(&bytes) {
            Ok(lease) => LeaseRead::Found(lease),
            Err(err) => LeaseRead::Corrupt(format!("corrupt shutdown lease JSON: {err}")),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => LeaseRead::Missing,
        Err(err) => LeaseRead::IoError(err.to_string()),
    }
}

fn is_definitive_pre_exec_error(err: &str) -> bool {
    err.starts_with("spawn failed:") || err == "empty command"
}

enum ScheduleResult {
    Aborted,
    DryRun,
    Scheduled(Option<String>),
    Ambiguous(String),
    Failed(String),
}

fn redacted_command_label(use_shell: bool, native_cmd: &str, grace: u64) -> String {
    if use_shell {
        format!("custom shutdown command ({grace}s)")
    } else {
        native_cmd.to_string()
    }
}

enum CancelResult {
    AlreadyCleared,
    Expired,
    Cancelled,
    Failed(String),
}

fn configured_cancel_from(cfg: &SafetyConfig) -> (String, bool) {
    let custom_cancel = cfg.cancel_command.trim();
    if !custom_cancel.is_empty() {
        (custom_cancel.to_string(), true)
    } else if cfg.command.trim().is_empty() {
        ("shutdown /a".to_string(), false)
    } else {
        (String::new(), false)
    }
}

fn is_cancel_success(cancel_cmd: &str, cancel_shell: bool, exit_code: i32) -> bool {
    exit_code == 0 || (!cancel_shell && cancel_cmd == "shutdown /a" && exit_code == 1116)
}

fn current_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
