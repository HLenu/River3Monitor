//! Priority notification dispatcher with dedup, per-device throttling, obsolete-retry
//! cancellation, per-channel partial retry, audit ring + broadcast, and graceful shutdown.

use crate::channels::{
    build_audit_record, normalize_channels, ChannelResult, DeliveryBackend, DeliveryOutcome,
    HttpChannelSender,
};
use river3_core::alerts::{Notice, NoticeKind};
use river3_ipc::NotifyAuditRecord;
use river3_storage::config::PushConfig;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const DEFAULT_CAPACITY: usize = 64;
const DEFAULT_URGENT_RESERVE: usize = 8;
const DEFAULT_MAX_ATTEMPTS: usize = 3;
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(5);
const DEFAULT_THROTTLE_COOLDOWN: Duration = Duration::from_secs(3);
const DEFAULT_AUDIT_RING_CAPACITY: usize = 100;
const THROTTLE_CACHE_LIMIT: usize = 256;
const THROTTLE_PRUNE_AGE: Duration = Duration::from_secs(60);

/// Optional synchronous callback invoked whenever an attempt completes and produces an audit record.
pub type AuditHook = Arc<dyn Fn(NotifyAuditRecord) + Send + Sync>;

/// Tunable parameters for [`NotificationDispatcher`].
#[derive(Clone, Debug)]
pub struct DispatcherConfig {
    pub capacity: usize,
    pub urgent_reserve: usize,
    pub max_attempts: usize,
    pub retry_delay: Duration,
    pub throttle_cooldown: Duration,
    pub audit_ring_capacity: usize,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_CAPACITY,
            urgent_reserve: DEFAULT_URGENT_RESERVE,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_delay: DEFAULT_RETRY_DELAY,
            throttle_cooldown: DEFAULT_THROTTLE_COOLDOWN,
            audit_ring_capacity: DEFAULT_AUDIT_RING_CAPACITY,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct JobKey {
    scope: String,
    kind: NoticeKind,
    title: String,
    body: String,
    urgent: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct ThrottleKey {
    scope: String,
    kind: NoticeKind,
    title: String,
}

#[derive(Clone, Debug)]
struct ActiveEntry {
    scope: String,
    kind: NoticeKind,
    cancel_retry: bool,
}

#[derive(Clone, Debug)]
struct QueuedJob {
    key: JobKey,
    notice: Notice,
    attempt: usize,
    channels: Option<Vec<String>>,
    due: Instant,
    serial: u64,
}

struct QueueState {
    closing: bool,
    serial: u64,
    queue: Vec<QueuedJob>,
    active: HashMap<JobKey, ActiveEntry>,
    last_event_ts: HashMap<ThrottleKey, Instant>,
}

struct SharedDispatcher {
    cfg: DispatcherConfig,
    backend: Arc<dyn DeliveryBackend>,
    push_cfg: RwLock<(PushConfig, Vec<String>)>,
    state: Mutex<QueueState>,
    wakeup: Notify,
    abort_tx: watch::Sender<bool>,
    audits: Mutex<VecDeque<NotifyAuditRecord>>,
    audit_tx: broadcast::Sender<NotifyAuditRecord>,
    audit_hook: Option<AuditHook>,
}

impl SharedDispatcher {
    fn record_audit(&self, record: NotifyAuditRecord) {
        {
            let mut ring = self.audits.lock().unwrap_or_else(|e| e.into_inner());
            ring.push_back(record.clone());
            while ring.len() > self.cfg.audit_ring_capacity {
                ring.pop_front();
            }
        }
        let _ = self.audit_tx.send(record.clone());
        if let Some(hook) = &self.audit_hook {
            hook(record);
        }
    }
}

/// Decoupled async Tokio notification dispatcher.
pub struct NotificationDispatcher {
    shared: Arc<SharedDispatcher>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl NotificationDispatcher {
    pub fn new(push_cfg: PushConfig, effective_channels: Vec<String>) -> Self {
        Self::with_config(push_cfg, effective_channels, DispatcherConfig::default())
    }

    pub fn with_config(
        push_cfg: PushConfig,
        effective_channels: Vec<String>,
        config: DispatcherConfig,
    ) -> Self {
        Self::with_backend(
            push_cfg,
            effective_channels,
            config,
            Arc::new(HttpChannelSender::new()),
            None,
        )
    }

    pub fn with_backend(
        push_cfg: PushConfig,
        effective_channels: Vec<String>,
        mut config: DispatcherConfig,
        backend: Arc<dyn DeliveryBackend>,
        audit_hook: Option<AuditHook>,
    ) -> Self {
        config.capacity = config.capacity.max(1);
        config.max_attempts = config.max_attempts.max(1);
        config.audit_ring_capacity = config.audit_ring_capacity.max(1);

        let (abort_tx, _abort_rx) = watch::channel(false);
        let (audit_tx, _audit_rx) = broadcast::channel(config.audit_ring_capacity.max(16));
        let norm_channels = normalize_channels(&effective_channels);

        let shared = Arc::new(SharedDispatcher {
            cfg: config,
            backend,
            push_cfg: RwLock::new((push_cfg, norm_channels)),
            state: Mutex::new(QueueState {
                closing: false,
                serial: 0,
                queue: Vec::new(),
                active: HashMap::new(),
                last_event_ts: HashMap::new(),
            }),
            wakeup: Notify::new(),
            abort_tx,
            audits: Mutex::new(VecDeque::new()),
            audit_tx,
            audit_hook,
        });

        let worker_shared = Arc::clone(&shared);
        let handle = tokio::spawn(run_worker(worker_shared));
        Self {
            shared,
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Hot-reloads push settings and effective channel list without restarting the worker.
    pub fn update_config(&self, push_cfg: PushConfig, effective_channels: Vec<String>) {
        let norm_channels = normalize_channels(&effective_channels);
        let mut guard = self
            .shared
            .push_cfg
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = (push_cfg, norm_channels);
    }

    /// Subscribes to live [`NotifyAuditRecord`] updates emitted on every delivery attempt.
    pub fn subscribe_audits(&self) -> broadcast::Receiver<NotifyAuditRecord> {
        self.shared.audit_tx.subscribe()
    }

    /// Returns a snapshot of the in-memory audit ring (oldest to newest).
    pub fn recent_audits(&self) -> Vec<NotifyAuditRecord> {
        self.shared
            .audits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Returns the number of queued jobs awaiting delivery or retry.
    pub fn pending_count(&self) -> usize {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .len()
    }

    /// Returns the number of active (queued + in-flight) jobs.
    pub fn active_count(&self) -> usize {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .len()
    }

    /// Enqueues `notice` respecting deduplication, per-device cooldown, priority, and capacity.
    pub fn submit(&self, notice: Notice) -> bool {
        let key = JobKey {
            scope: notice.scope.clone(),
            kind: notice.kind,
            title: notice.title.clone(),
            body: notice.body.clone(),
            urgent: notice.urgent,
        };
        let throttle_key = ThrottleKey {
            scope: notice.scope.clone(),
            kind: notice.kind,
            title: notice.title.clone(),
        };

        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closing {
            tracing::warn!(title = %notice.title, "notice not queued: dispatcher closing");
            return false;
        }
        if state.active.contains_key(&key) {
            return true;
        }

        let now = Instant::now();
        if !notice.urgent {
            if let Some(prev) = state.last_event_ts.get(&throttle_key) {
                if now.saturating_duration_since(*prev) < self.shared.cfg.throttle_cooldown {
                    return true;
                }
            }
        }

        cancel_obsolete_retries(&mut state, &notice);

        if state.active.len() >= self.shared.cfg.capacity {
            if notice.urgent {
                if let Some((evict_idx, _)) = state
                    .queue
                    .iter()
                    .enumerate()
                    .filter(|(_, j)| !j.notice.urgent)
                    .min_by_key(|(_, j)| j.serial)
                {
                    let evicted = state.queue.swap_remove(evict_idx);
                    state.active.remove(&evicted.key);
                    state.last_event_ts.remove(&ThrottleKey {
                        scope: evicted.notice.scope.clone(),
                        kind: evicted.notice.kind,
                        title: evicted.notice.title.clone(),
                    });
                    tracing::warn!(
                        evicted = %evicted.notice.title,
                        urgent = %notice.title,
                        "urgent notice evicted queued normal notice"
                    );
                }
            }
            let max_allowed = if notice.urgent {
                self.shared
                    .cfg
                    .capacity
                    .saturating_add(self.shared.cfg.urgent_reserve)
            } else {
                self.shared.cfg.capacity
            };
            if state.active.len() >= max_allowed {
                tracing::warn!(title = %notice.title, "notice not queued: queue is full");
                return false;
            }
        }

        state.serial += 1;
        let serial = state.serial;
        state.active.insert(
            key.clone(),
            ActiveEntry {
                scope: notice.scope.clone(),
                kind: notice.kind,
                cancel_retry: false,
            },
        );
        state.queue.push(QueuedJob {
            key,
            notice: notice.clone(),
            attempt: 1,
            channels: None,
            due: now,
            serial,
        });

        if !notice.urgent {
            state.last_event_ts.insert(throttle_key, now);
            if state.last_event_ts.len() > THROTTLE_CACHE_LIMIT {
                state
                    .last_event_ts
                    .retain(|_, ts| now.saturating_duration_since(*ts) <= THROTTLE_PRUNE_AGE);
                if state.last_event_ts.len() > THROTTLE_CACHE_LIMIT {
                    if let Some(oldest_key) = state
                        .last_event_ts
                        .iter()
                        .min_by_key(|(_, ts)| *ts)
                        .map(|(k, _)| k.clone())
                    {
                        state.last_event_ts.remove(&oldest_key);
                    }
                }
            }
        }

        drop(state);
        self.shared.wakeup.notify_one();
        true
    }

    /// Drops queued retries, drains active first attempts up to `timeout`, and exits cleanly.
    pub async fn shutdown(&self, timeout: Duration) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            let mut dropped = Vec::new();
            let mut kept = Vec::with_capacity(state.queue.len());
            for job in state.queue.drain(..) {
                if job.attempt > 1 {
                    dropped.push(job.key);
                    tracing::warn!(
                        title = %job.notice.title,
                        "cancelled queued notification retry during shutdown"
                    );
                } else {
                    kept.push(job);
                }
            }
            state.queue = kept;
            for key in dropped {
                state.active.remove(&key);
            }
        }
        self.shared.wakeup.notify_one();

        let maybe_handle = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(mut handle) = maybe_handle else {
            return;
        };

        if tokio::time::timeout(timeout, &mut handle).await.is_err() {
            let dropped_count = {
                let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let inner = &mut *state;
                let count = inner.queue.len();
                for job in inner.queue.drain(..) {
                    inner.active.remove(&job.key);
                }
                count
            };
            tracing::warn!(
                dropped = dropped_count,
                "notification dispatcher shutdown timed out; aborting remaining work"
            );
            let _ = self.shared.abort_tx.send(true);
            self.shared.wakeup.notify_one();
            let _ = handle.await;
        }
    }
}

impl Drop for NotificationDispatcher {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            state.queue.clear();
            state.active.clear();
        }
        let _ = self.shared.abort_tx.send(true);
        self.shared.wakeup.notify_one();
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

fn cancel_obsolete_retries(state: &mut QueueState, notice: &Notice) {
    let obsolete: &[NoticeKind] = match notice.kind {
        NoticeKind::Recovery => &[NoticeKind::Outage, NoticeKind::LowBattery],
        NoticeKind::Outage => &[NoticeKind::Recovery],
        _ => &[],
    };
    if obsolete.is_empty() {
        return;
    }

    for entry in state.active.values_mut() {
        if entry.scope == notice.scope && obsolete.contains(&entry.kind) {
            entry.cancel_retry = true;
        }
    }

    let mut dropped_keys = Vec::new();
    let mut kept = Vec::with_capacity(state.queue.len());
    for job in state.queue.drain(..) {
        let should_drop = job.attempt > 1
            && state
                .active
                .get(&job.key)
                .is_some_and(|e| e.cancel_retry);
        if should_drop {
            tracing::info!(
                scope = %job.notice.scope,
                title = %job.notice.title,
                "cancelled obsolete queued retry"
            );
            dropped_keys.push(job.key);
        } else {
            kept.push(job);
        }
    }
    state.queue = kept;
    for key in dropped_keys {
        state.active.remove(&key);
    }
}

enum NextAction {
    WaitForever,
    WaitUntil(Instant),
    Run(QueuedJob),
}

async fn run_worker(shared: Arc<SharedDispatcher>) {
    loop {
        let action = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.queue.is_empty() {
                if state.closing {
                    return;
                }
                NextAction::WaitForever
            } else {
                let now = Instant::now();
                let best_due_idx = state
                    .queue
                    .iter()
                    .enumerate()
                    .filter(|(_, j)| j.due <= now)
                    .min_by_key(|(_, j)| {
                        (
                            if j.notice.urgent { 0u8 } else { 1u8 },
                            j.due,
                            j.serial,
                        )
                    })
                    .map(|(i, _)| i);

                if let Some(idx) = best_due_idx {
                    let job = state.queue.swap_remove(idx);
                    NextAction::Run(job)
                } else {
                    let earliest = state.queue.iter().map(|j| j.due).min().unwrap();
                    NextAction::WaitUntil(earliest)
                }
            }
        };

        match action {
            NextAction::WaitForever => {
                shared.wakeup.notified().await;
            }
            NextAction::WaitUntil(deadline) => {
                tokio::select! {
                    biased;
                    _ = shared.wakeup.notified() => {}
                    _ = tokio::time::sleep_until(deadline) => {}
                }
            }
            NextAction::Run(mut job) => {
                let retry_channels = deliver_job(&shared, &job).await;
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let cancelled = state
                    .active
                    .get(&job.key)
                    .is_some_and(|e| e.cancel_retry);

                if !retry_channels.is_empty() && !state.closing && !cancelled {
                    if job.attempt < shared.cfg.max_attempts
                        && state.queue.len() < shared.cfg.capacity
                    {
                        let shift = u32::try_from(job.attempt.saturating_sub(1))
                            .unwrap_or(16)
                            .min(16);
                        let delay = shared.cfg.retry_delay.saturating_mul(1u32 << shift);
                        job.attempt += 1;
                        job.channels = Some(retry_channels);
                        job.due = Instant::now() + delay;
                        state.serial += 1;
                        job.serial = state.serial;
                        tracing::warn!(
                            attempt = job.attempt,
                            title = %job.notice.title,
                            channels = ?job.channels,
                            "scheduling notification retry"
                        );
                        state.queue.push(job);
                        continue;
                    }
                    tracing::warn!(
                        attempt = job.attempt,
                        title = %job.notice.title,
                        "stopping notification retries"
                    );
                }

                state.active.remove(&job.key);
            }
        }
    }
}

async fn deliver_job(shared: &SharedDispatcher, job: &QueuedJob) -> Vec<String> {
    let (push_cfg, effective_channels) = {
        let guard = shared
            .push_cfg
            .read()
            .unwrap_or_else(|e| e.into_inner());
        (guard.0.clone(), guard.1.clone())
    };
    let target_channels = match &job.channels {
        Some(ch) => ch.clone(),
        None => effective_channels,
    };

    let mut abort_rx = shared.abort_tx.subscribe();
    let mut results = Vec::with_capacity(target_channels.len());
    for channel in &target_channels {
        if *abort_rx.borrow() {
            results.push(ChannelResult::timeout(
                channel.as_str(),
                "UNKNOWN: aborted during shutdown",
            ));
            continue;
        }
        let res = tokio::select! {
            biased;
            _ = abort_rx.wait_for(|&v| v) => {
                ChannelResult::timeout(channel.as_str(), "UNKNOWN: aborted during shutdown")
            }
            r = shared.backend.send_channel(&push_cfg, channel, &job.notice) => r,
        };
        log_channel_result(&res, &job.notice);
        results.push(res);
    }

    let record = build_audit_record(&job.notice, &results);
    shared.record_audit(record);

    results
        .iter()
        .filter(|r| r.should_retry())
        .map(|r| r.channel.clone())
        .collect()
}

fn log_channel_result(res: &ChannelResult, notice: &Notice) {
    match res.outcome {
        DeliveryOutcome::Ok => {
            tracing::info!(
                channel = %res.channel,
                title = %notice.title,
                detail = %res.detail,
                "notification channel delivered"
            );
        }
        DeliveryOutcome::FailedRetryable
        | DeliveryOutcome::FailedTerminal
        | DeliveryOutcome::AmbiguousTimeout => {
            tracing::warn!(
                channel = %res.channel,
                outcome = ?res.outcome,
                title = %notice.title,
                detail = %res.detail,
                "notification channel delivery failed"
            );
        }
    }
}
