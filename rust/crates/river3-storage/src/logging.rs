//! Rotating log file writer (5 MiB -> `.1`), live ring/hook stream, and tracing init.

use crate::error::StorageError;
use chrono::Utc;
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Default rotation threshold: 5 MiB.
pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Default capacity for the in-memory live log ring buffer.
pub const DEFAULT_RING_CAPACITY: usize = 512;

/// Structured log event emitted to optional live GUI/IPC hooks.
#[derive(Clone, Debug)]
pub struct LogEvent {
    pub ts_epoch: f64,
    pub level: String,
    pub target: String,
    pub message: String,
}

pub type LogHook = Arc<dyn Fn(&LogEvent) + Send + Sync>;

/// Thread-safe bounded ring buffer and optional callback hook for live log streaming.
#[derive(Clone)]
pub struct LogStream {
    inner: Arc<Mutex<LogStreamInner>>,
}

struct LogStreamInner {
    capacity: usize,
    ring: VecDeque<LogEvent>,
    hooks: Vec<LogHook>,
}

impl LogStream {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LogStreamInner {
                capacity: capacity.max(1),
                ring: VecDeque::with_capacity(capacity.min(1024)),
                hooks: Vec::new(),
            })),
        }
    }

    pub fn add_hook(&self, hook: LogHook) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.hooks.push(hook);
        }
    }

    pub fn push(&self, event: LogEvent) {
        let hooks = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if guard.ring.len() >= guard.capacity {
                guard.ring.pop_front();
            }
            guard.ring.push_back(event.clone());
            guard.hooks.clone()
        };
        for hook in hooks {
            hook(&event);
        }
    }

    pub fn snapshot(&self) -> Vec<LogEvent> {
        self.inner
            .lock()
            .map(|guard| guard.ring.iter().cloned().collect())
            .unwrap_or_default()
    }
}

impl Default for LogStream {
    fn default() -> Self {
        Self::new(DEFAULT_RING_CAPACITY)
    }
}

/// Thread-safe size-rotating file writer (`path` -> `path.1` at `max_bytes`).
#[derive(Clone)]
pub struct RotatingFileWriter {
    inner: Arc<Mutex<RotatingInner>>,
}

struct RotatingInner {
    path: PathBuf,
    max_bytes: u64,
    current_bytes: u64,
    file: Option<File>,
}

impl RotatingFileWriter {
    /// Opens (or creates) `path` for appending and tracks its current byte size.
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> Result<Self, StorageError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            inner: Arc::new(Mutex::new(RotatingInner {
                path,
                max_bytes: max_bytes.max(1),
                current_bytes,
                file: Some(file),
            })),
        })
    }

    /// Opens `path` with the default 5 MiB rotation cap.
    pub fn open_default(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open(path, DEFAULT_MAX_BYTES)
    }

    pub fn path(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.path.clone())
            .unwrap_or_default()
    }

    pub fn backup_path(path: &Path) -> PathBuf {
        let mut os = path.as_os_str().to_os_string();
        os.push(".1");
        PathBuf::from(os)
    }
}

impl RotatingInner {
    fn rotate_if_needed(&mut self, incoming_len: usize) -> io::Result<()> {
        if self.current_bytes == 0
            || self.current_bytes.saturating_add(incoming_len as u64) <= self.max_bytes
        {
            return Ok(());
        }
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        let backup = RotatingFileWriter::backup_path(&self.path);
        let _ = fs::remove_file(&backup);
        match fs::rename(&self.path, &backup) {
            Ok(()) => {
                // Reset size immediately so a subsequent open failure never retries renaming a moved file.
                self.current_bytes = 0;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.current_bytes = 0;
            }
            Err(err) => return Err(err),
        }
        let new_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        self.file = Some(new_file);
        self.current_bytes = 0;
        Ok(())
    }

    fn ensure_open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            self.current_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(f);
        }
        Ok(self.file.as_mut().expect("file opened"))
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log writer mutex poisoned"))?;
        guard.rotate_if_needed(buf.len())?;
        let file = guard.ensure_open()?;
        let written = file.write(buf)?;
        guard.current_bytes = guard.current_bytes.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log writer mutex poisoned"))?;
        if let Some(file) = guard.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for RotatingFileWriter {
    type Writer = RotatingFileWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

struct MessageVisitor {
    message: String,
    extras: Vec<String>,
}

impl MessageVisitor {
    fn new() -> Self {
        Self {
            message: String::new(),
            extras: Vec::new(),
        }
    }

    fn into_text(self) -> String {
        if self.extras.is_empty() {
            self.message
        } else if self.message.is_empty() {
            self.extras.join(" ")
        } else {
            format!("{} {}", self.message, self.extras.join(" "))
        }
    }
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
            if self.message.starts_with('"')
                && self.message.ends_with('"')
                && self.message.len() >= 2
            {
                self.message = self.message[1..self.message.len() - 1].to_string();
            }
        } else {
            self.extras.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.extras.push(format!("{}={value}", field.name()));
        }
    }
}

struct StreamLayer {
    stream: LogStream,
}

impl<S: Subscriber> Layer<S> for StreamLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = MessageVisitor::new();
        event.record(&mut visitor);
        let meta = event.metadata();
        let now = Utc::now();
        let ts_epoch = now.timestamp() as f64 + f64::from(now.timestamp_subsec_nanos()) / 1e9;
        self.stream.push(LogEvent {
            ts_epoch,
            level: meta.level().to_string(),
            target: meta.target().to_string(),
            message: visitor.into_text(),
        });
    }
}

/// Initializes global `tracing` logging (stderr + optional 5 MiB rotating file + live `LogStream`).
///
/// Safe to call multiple times: if a global subscriber is already set, returns the `LogStream`.
pub fn init_logging(log_file: Option<&Path>, verbose: bool) -> Result<LogStream, StorageError> {
    let stream = LogStream::default();
    init_logging_with_stream(log_file, verbose, stream.clone())?;
    Ok(stream)
}

/// Initializes global `tracing` logging using a caller-supplied `LogStream`.
pub fn init_logging_with_stream(
    log_file: Option<&Path>,
    verbose: bool,
    stream: LogStream,
) -> Result<(), StorageError> {
    let default_level = if verbose { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let file_writer = match log_file {
        Some(path) => Some(RotatingFileWriter::open_default(path)?),
        None => None,
    };

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_target(true)
        .with_ansi(false);

    let file_layer = file_writer.map(|writer| {
        tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_target(true)
            .with_ansi(false)
    });

    let stream_layer = StreamLayer { stream };

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(stderr_layer)
        .with(file_layer)
        .with(stream_layer)
        .try_init();

    Ok(())
}
