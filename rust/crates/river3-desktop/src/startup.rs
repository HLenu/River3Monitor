//! One in-flight, read-only Task Scheduler query. Never block the UI thread.
use eframe::egui;
use river3_daemon::task_sched::{
    logon::{check_logon, Logon},
    DEFAULT_TASK_NAME,
};
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

pub const REGISTERED: &str = "自启已注册";
const RECHECK: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Startup {
    result: Option<Logon>,
    pending: Option<Receiver<Logon>>,
    started: Option<Instant>,
}

impl Startup {
    pub fn update(&mut self, ctx: &egui::Context, path: &Path, hwnd: Option<isize>) {
        self.query(ctx, path, DEFAULT_TASK_NAME, hwnd);
    }

    // A timed-out query is still the single in-flight query. Its eventual
    // completion wakes the parent without scheduling a stream of retries.
    pub fn remaining(&self) -> Option<Duration> {
        let elapsed = self.started?.elapsed();
        if self.busy() {
            TIMEOUT.checked_sub(elapsed)
        } else {
            Some(RECHECK.saturating_sub(elapsed))
        }
    }

    pub fn query(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        task_name: &str,
        hwnd: Option<isize>,
    ) {
        let interval = RECHECK;
        let timeout = TIMEOUT;
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(value) => {
                    self.result = Some(value);
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.result = Some(Logon::Unknown);
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {
                    let elapsed = self.started.unwrap().elapsed();
                    if elapsed >= timeout {
                        self.result = Some(Logon::Unknown);
                    } else {
                        ctx.request_repaint_after(timeout - elapsed);
                    }
                    return;
                }
            }
        }
        if let Some(remaining) = self.started.and_then(|t| interval.checked_sub(t.elapsed())) {
            ctx.request_repaint_after(remaining);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let path = path.to_owned();
        let task_name = task_name.to_owned();
        self.started = Some(Instant::now());
        self.pending = Some(rx);
        ctx.request_repaint_after(timeout);
        let repaint = ctx.clone();
        let launch = std::thread::Builder::new()
            .name("river3-startup-status".into())
            .spawn(move || {
                let _ = tx.send(check_logon(&task_name, &path));
                crate::tray::wake_root(&repaint, hwnd);
            });
        if launch.is_err() {
            self.pending = None;
            self.result = Some(Logon::Unknown);
            ctx.request_repaint_after(interval);
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn refresh(&mut self) {
        if self.pending.is_none() {
            self.result = None;
            self.started = None;
        }
    }

    pub fn state(&self) -> Option<Logon> {
        self.result
    }

    pub fn label(&self) -> &'static str {
        match self.result {
            Some(Logon::Enabled) => REGISTERED,
            Some(Logon::Missing) => "自启缺失",
            Some(Logon::NoTrigger | Logon::Disabled | Logon::WrongTarget) => "自启失效",
            Some(Logon::Unknown | Logon::NotChecked) => "自启未知",
            None => "检查自启",
        }
    }

    pub fn healthy(&self) -> bool {
        self.result == Some(Logon::Enabled)
    }

    pub fn detail(&self) -> &'static str {
        match self.result {
            Some(Logon::Enabled) => {
                "当前用户的登录任务已启用，命令与配置匹配。下次登录是否启动仍需验证"
            }
            Some(Logon::Missing) => "未找到登录任务，下次登录可能无法自动启动",
            Some(Logon::Disabled) => "登录任务已禁用",
            Some(Logon::NoTrigger) => "没有适用于当前用户的登录触发器",
            Some(Logon::WrongTarget) => "请检查任务账户、启动命令、可执行文件和配置路径",
            Some(Logon::Unknown | Logon::NotChecked) => {
                "无法核实登录任务，请检查任务计划程序和访问权限"
            }
            None => "正在核对登录任务",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_invalidates_the_cached_result() {
        let mut state = Startup {
            result: Some(Logon::Enabled),
            started: Some(Instant::now()),
            ..Default::default()
        };
        state.refresh();
        assert!(!state.healthy());
        assert_eq!(state.label(), "检查自启");
        assert!(!state.busy());
        assert!(state.started.is_none());
    }

    #[test]
    fn registration_states_are_distinct() {
        for (result, label) in [
            (Logon::Missing, "自启缺失"),
            (Logon::Disabled, "自启失效"),
            (Logon::NoTrigger, "自启失效"),
            (Logon::WrongTarget, "自启失效"),
            (Logon::Unknown, "自启未知"),
            (Logon::Enabled, "自启已注册"),
        ] {
            let state = Startup {
                result: Some(result),
                ..Default::default()
            };
            assert_eq!(state.label(), label);
            assert_eq!(state.healthy(), result == Logon::Enabled);
        }
    }
}
