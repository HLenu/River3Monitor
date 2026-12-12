//! SQLite WAL telemetry history, device events, notification audit, V2 CSV migration & export.

use crate::error::StorageError;
use crate::lease::atomic_write;
use chrono::{Local, TimeZone};
use river3_core::grid::Grid;
use river3_core::monitor::LiveSnapshot;
use river3_ipc::{
    ChannelDelivery, EventRecord, HistoryPoint, HistoryResponse, HistorySummary, NotifyAuditRecord,
    UptimeSlot,
};
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

const UPTIME_SLOT_COUNT: usize = 48;
const CSV_HEADER: &str = "ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp";

/// Thread-safe SQLite WAL store for telemetry samples, events, and notification audit logs.
pub struct HistoryStore {
    conn: Mutex<Connection>,
}

/// Aggregate counts only. Padding is counted even on duplicate rows during a retry.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct V2Import {
    pub inserted: usize,
    pub padded_timestamps: usize,
}

/// Raw sample row for direct insertion/testing.
#[derive(Clone, Debug)]
pub struct SampleRow {
    pub ts_ms: i64,
    pub device_id: String,
    pub device_name: String,
    pub source: String,
    pub grid: Grid,
    pub soc: Option<f64>,
    pub out_w: Option<f64>,
    pub in_w: Option<f64>,
    pub ac_in_w: Option<f64>,
    pub pv_w: Option<f64>,
    pub voltage: Option<f64>,
    pub remain_min: Option<f64>,
    pub temp_c: Option<f64>,
}

impl HistoryStore {
    /// Opens (or creates) a SQLite WAL database at `path`.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens a read-only SQLite connection (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`)
    /// so concurrent readers never contend on the writer's schema/write lock.
    pub fn open_reader(path: &Path) -> Result<Self, StorageError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an isolated in-memory SQLite database (useful for tests).
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, StorageError> {
        self.conn
            .lock()
            .map_err(|_| StorageError::InvalidData("SQLite connection mutex poisoned".into()))
    }

    /// Inserts a `LiveSnapshot` sample into `samples`.
    pub fn insert_sample(&self, snap: &LiveSnapshot) -> Result<(), StorageError> {
        let ts_ms = (snap.ts_epoch * 1000.0).round() as i64;
        let row = SampleRow {
            ts_ms,
            device_id: snap.device_id.clone(),
            device_name: snap.device_name.clone(),
            source: snap.source.label().to_string(),
            grid: snap.grid,
            soc: snap.soc,
            out_w: snap.out_w,
            in_w: snap.in_w,
            ac_in_w: snap.ac_in_w,
            pv_w: snap.pv_w,
            voltage: snap.voltage,
            remain_min: snap.remain_min,
            temp_c: snap.temp_c,
        };
        self.insert_sample_row(&row)
    }

    /// Inserts a `SampleRow` into `samples`.
    pub fn insert_sample_row(&self, row: &SampleRow) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO samples (
                ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                ac_in_w, pv_w, voltage, remain_min, temp_c
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                row.ts_ms,
                row.device_id,
                row.device_name,
                row.source,
                grid_to_sql(row.grid),
                finite_opt(row.soc),
                finite_opt(row.out_w),
                finite_opt(row.in_w),
                finite_opt(row.ac_in_w),
                finite_opt(row.pv_w),
                finite_opt(row.voltage),
                finite_opt(row.remain_min),
                finite_opt(row.temp_c),
            ],
        )?;
        Ok(())
    }

    /// Inserts multiple `SampleRow` entries in a single transaction.
    pub fn insert_sample_rows(&self, rows: &[SampleRow]) -> Result<usize, StorageError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO samples (
                    ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                    ac_in_w, pv_w, voltage, remain_min, temp_c
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.ts_ms,
                    row.device_id,
                    row.device_name,
                    row.source,
                    grid_to_sql(row.grid),
                    finite_opt(row.soc),
                    finite_opt(row.out_w),
                    finite_opt(row.in_w),
                    finite_opt(row.ac_in_w),
                    finite_opt(row.pv_w),
                    finite_opt(row.voltage),
                    finite_opt(row.remain_min),
                    finite_opt(row.temp_c),
                ])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// Inserts a device/system event and returns the persisted `EventRecord`.
    pub fn insert_event(
        &self,
        device_id: &str,
        kind: &str,
        level: &str,
        title: &str,
        body: &str,
        ts_ms: i64,
    ) -> Result<EventRecord, StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO events (ts_ms, device_id, kind, level, title, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ts_ms, device_id, kind, level, title, body],
        )?;
        let id = conn.last_insert_rowid();
        Ok(EventRecord {
            id,
            ts_epoch: ts_ms as f64 / 1000.0,
            time_local: format_local_ms(ts_ms),
            device_id: device_id.to_string(),
            kind: kind.to_string(),
            level: level.to_string(),
            title: title.to_string(),
            body: body.to_string(),
        })
    }

    /// Inserts a notification audit record and returns its row ID.
    pub fn insert_notify_audit(&self, rec: &NotifyAuditRecord) -> Result<i64, StorageError> {
        let conn = self.lock_conn()?;
        let ts_ms = (rec.ts_epoch * 1000.0).round() as i64;
        let results_json = serde_json::to_string(&rec.results)?;
        conn.execute(
            "INSERT INTO notify_audit (ts_ms, event_type, title, body, level, success, results_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                ts_ms,
                rec.event_type,
                rec.title,
                rec.body,
                rec.level,
                if rec.success { 1i64 } else { 0i64 },
                results_json,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Queries history summary, downsampled points, and 48-slot uptime bar in a single streaming pass.
    pub fn query_history(
        &self,
        device_id: Option<&str>,
        hours: f64,
        max_points: usize,
        now_epoch: f64,
    ) -> Result<HistoryResponse, StorageError> {
        let conn = self.lock_conn()?;
        let dev = device_id.map(str::trim).filter(|s| !s.is_empty());
        let cutoff_ms = (hours > 0.0 && now_epoch.is_finite())
            .then(|| ((now_epoch - hours * 3600.0) * 1000.0).round() as i64);

        let (total_rows_i64, min_ts_ms, max_ts_ms): (i64, Option<i64>, Option<i64>) =
            match (dev, cutoff_ms) {
                (Some(dev_id), Some(cut)) => conn.query_row(
                    "SELECT COUNT(*), MIN(ts_ms), MAX(ts_ms)
                     FROM samples WHERE device_id = ?1 AND ts_ms >= ?2",
                    params![dev_id, cut],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?,
                (Some(dev_id), None) => conn.query_row(
                    "SELECT COUNT(*), MIN(ts_ms), MAX(ts_ms)
                     FROM samples WHERE device_id = ?1",
                    params![dev_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?,
                (None, Some(cut)) => conn.query_row(
                    "SELECT COUNT(*), MIN(ts_ms), MAX(ts_ms)
                     FROM samples WHERE ts_ms >= ?1",
                    params![cut],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?,
                (None, None) => conn.query_row(
                    "SELECT COUNT(*), MIN(ts_ms), MAX(ts_ms) FROM samples",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?,
            };

        let total_rows = usize::try_from(total_rows_i64.max(0)).unwrap_or(0);
        if total_rows == 0 {
            let uptime_slots = if hours > 0.0 && now_epoch.is_finite() {
                finalize_uptime_slots(
                    &[(false, false, 0); UPTIME_SLOT_COUNT],
                    now_epoch - hours * 3600.0,
                    now_epoch,
                )
            } else {
                Vec::new()
            };
            return Ok(HistoryResponse {
                summary: HistorySummary {
                    rows: 0,
                    hours,
                    outages: 0,
                    outage_minutes: 0.0,
                    soc_min: None,
                    soc_last: None,
                    out_w_avg: None,
                    out_w_max: None,
                    est_wh: None,
                    first_time: None,
                    last_time: None,
                },
                points: Vec::new(),
                uptime_slots,
                uptime_pct: None,
            });
        }

        let (win_start, win_end) = if hours > 0.0 && now_epoch.is_finite() {
            (now_epoch - hours * 3600.0, now_epoch)
        } else {
            let first = min_ts_ms.map_or(now_epoch, |ms| ms as f64 / 1000.0);
            let last = max_ts_ms.map_or(now_epoch, |ms| ms as f64 / 1000.0);
            (first, last.max(first + 1.0))
        };

        let mut acc = HistoryStreamAcc::new(hours, max_points, total_rows, win_start, win_end);

        match (dev, cutoff_ms) {
            (Some(dev_id), Some(cut)) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, grid, soc, out_w, in_w
                     FROM samples
                     WHERE device_id = ?1 AND ts_ms >= ?2
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query(params![dev_id, cut])?;
                while let Some(row) = rows.next()? {
                    acc.push_row(row)?;
                }
            }
            (Some(dev_id), None) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, grid, soc, out_w, in_w
                     FROM samples
                     WHERE device_id = ?1
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query(params![dev_id])?;
                while let Some(row) = rows.next()? {
                    acc.push_row(row)?;
                }
            }
            (None, Some(cut)) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, grid, soc, out_w, in_w
                     FROM samples
                     WHERE ts_ms >= ?1
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query(params![cut])?;
                while let Some(row) = rows.next()? {
                    acc.push_row(row)?;
                }
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, grid, soc, out_w, in_w
                     FROM samples
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    acc.push_row(row)?;
                }
            }
        }

        Ok(acc.finish())
    }

    /// Queries most recent events (newest first), optionally scoped by `device_id`.
    pub fn query_events(
        &self,
        device_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let dev = device_id.map(str::trim).filter(|s| !s.is_empty());
        let lim = i64::try_from(limit).unwrap_or(i64::MAX);

        let mut out = Vec::new();
        if let Some(dev_id) = dev {
            let mut stmt = conn.prepare(
                "SELECT id, ts_ms, device_id, kind, level, title, body
                 FROM events WHERE device_id = ?1
                 ORDER BY ts_ms DESC, id DESC LIMIT ?2",
            )?;
            let iter = stmt.query_map(params![dev_id, lim], row_to_event)?;
            for item in iter {
                out.push(item?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, ts_ms, device_id, kind, level, title, body
                 FROM events
                 ORDER BY ts_ms DESC, id DESC LIMIT ?1",
            )?;
            let iter = stmt.query_map(params![lim], row_to_event)?;
            for item in iter {
                out.push(item?);
            }
        }
        Ok(out)
    }

    /// Queries most recent notification audit entries (newest first).
    pub fn query_notify_audit(&self, limit: usize) -> Result<Vec<NotifyAuditRecord>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let lim = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = conn.prepare(
            "SELECT id, ts_ms, event_type, title, body, level, success, results_json
             FROM notify_audit
             ORDER BY ts_ms DESC, id DESC LIMIT ?1",
        )?;
        let iter = stmt.query_map(params![lim], |row| {
            let id: i64 = row.get(0)?;
            let ts_ms: i64 = row.get(1)?;
            let event_type: String = row.get(2)?;
            let title: String = row.get(3)?;
            let body: String = row.get(4)?;
            let level: String = row.get(5)?;
            let success_i: i64 = row.get(6)?;
            let results_json: String = row.get(7)?;
            let results: Vec<ChannelDelivery> =
                serde_json::from_str(&results_json).unwrap_or_default();
            Ok(NotifyAuditRecord {
                id,
                ts_epoch: ts_ms as f64 / 1000.0,
                time_local: format_local_ms(ts_ms),
                event_type,
                title,
                body,
                level,
                success: success_i != 0,
                results,
            })
        })?;

        let mut out = Vec::new();
        for item in iter {
            out.push(item?);
        }
        Ok(out)
    }

    /// Idempotently imports a V2 CSV history file (`ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp`).
    ///
    /// Deduplicates by `(ts_ms, device_id)` and records `v2_csv_imported` in `meta`.
    /// Returns the number of newly inserted rows.
    pub fn import_v2_csv(&self, csv_path: &Path) -> Result<usize, StorageError> {
        self.import_v2_csv_inner(csv_path, false)
            .map(|report| report.inserted)
    }

    /// An installer must not declare a partial history import a successful upgrade.
    /// Interactive history queries keep the legacy best-effort reader.
    pub fn import_v2_csv_for_upgrade(&self, csv_path: &Path) -> Result<V2Import, StorageError> {
        self.import_v2_csv_inner(csv_path, true)
    }

    fn import_v2_csv_inner(&self, csv_path: &Path, strict: bool) -> Result<V2Import, StorageError> {
        let raw = fs::read_to_string(csv_path)?;
        let records = parse_csv(&raw, strict)?;
        if records.is_empty() {
            return Ok(V2Import::default());
        }
        let header = &records[0];
        if strict && header.iter().any(|field| field.contains('\0')) {
            return Err(StorageError::InvalidData("V2 CSV damaged header".into()));
        }
        let canonical_v2 = header.iter().map(String::as_str).eq(CSV_HEADER.split(','));
        let col_idx: HashMap<String, usize> = header
            .iter()
            .enumerate()
            .map(|(i, h)| (h.trim().to_ascii_lowercase(), i))
            .collect();

        if strict && col_idx.len() != header.len() {
            return Err(StorageError::InvalidData("V2 CSV duplicate column".into()));
        }
        let Some(&ts_col) = col_idx.get("ts") else {
            return Err(StorageError::InvalidData(
                "V2 CSV missing required 'ts' column".into(),
            ));
        };

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut report = V2Import::default();

        {
            let mut exists_stmt =
                tx.prepare("SELECT 1 FROM samples WHERE device_id = ?1 AND ts_ms = ?2 LIMIT 1")?;
            let mut insert_stmt = tx.prepare(
                "INSERT INTO samples (
                    ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                    ac_in_w, pv_w, voltage, remain_min, temp_c
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, NULL, NULL, ?9, ?10)",
            )?;

            for row in records.iter().skip(1) {
                let raw_ts = row.get(ts_col).map(String::as_str).unwrap_or("");
                // Some V2 logs have a gap of NUL bytes immediately before a
                // complete ten-digit Unix timestamp. Never splice digits, fix a
                // short row, touch the source file or accept a damaged device ID.
                let unpadded = raw_ts.trim_start_matches('\0');
                let padded = unpadded.len() != raw_ts.len();
                let invalid_gap = padded
                    && (!canonical_v2
                        || row.len() != header.len()
                        || unpadded.len() != 10
                        || unpadded.starts_with('0')
                        || !unpadded.bytes().all(|b| b.is_ascii_digit()));
                if invalid_gap
                    || ((strict || padded)
                        && row
                            .iter()
                            .enumerate()
                            .any(|(i, value)| i != ts_col && value.contains('\0')))
                {
                    if strict {
                        return Err(StorageError::InvalidData("V2 CSV invalid padding".into()));
                    }
                    continue;
                }
                let ts_secs = unpadded.trim().parse::<f64>().unwrap_or(f64::NAN);
                let timestamp = (ts_secs * 1000.0).round();
                if strict
                    && (row.len() != header.len()
                        || !timestamp.is_finite()
                        || chrono::DateTime::from_timestamp_millis(timestamp as i64).is_none())
                {
                    return Err(StorageError::InvalidData(
                        "V2 CSV row has an invalid timestamp or column count".into(),
                    ));
                }
                if !ts_secs.is_finite() {
                    continue;
                }
                report.padded_timestamps += usize::from(padded);
                let ts_ms = timestamp as i64;
                let device = col_str(row, &col_idx, "device");
                let source = col_str(row, &col_idx, "source");
                let grid_sql = parse_v2_grid_str(&col_str(row, &col_idx, "grid"));
                let soc = col_f64(row, &col_idx, "soc");
                let out_w = col_f64(row, &col_idx, "out_w");
                let in_w = col_f64(row, &col_idx, "in_w");
                let remain_min = col_f64(row, &col_idx, "remain_min");
                let temp_c = col_f64(row, &col_idx, "temp");

                let already_exists =
                    match exists_stmt.query_row(params![&device, ts_ms], |_| Ok(())) {
                        Ok(()) => true,
                        Err(rusqlite::Error::QueryReturnedNoRows) => false,
                        Err(err) => return Err(StorageError::Sqlite(err)),
                    };
                if already_exists {
                    continue;
                }

                insert_stmt.execute(params![
                    ts_ms, &device, &device, &source, grid_sql, soc, out_w, in_w, remain_min,
                    temp_c,
                ])?;
                report.inserted += 1;
            }
        }

        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('v2_csv_imported', ?1)",
            params![csv_path.to_string_lossy().as_ref()],
        )?;
        tx.commit()?;
        Ok(report)
    }

    /// Exports samples to a V2-compatible CSV file atomically, returning the row count written.
    pub fn export_csv(
        &self,
        out_path: &Path,
        device_id: Option<&str>,
        hours: Option<f64>,
    ) -> Result<usize, StorageError> {
        let now_epoch = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
        let window = hours.filter(|h| *h > 0.0).map(|h| (h, now_epoch));
        let rows = self.load_sample_rows(device_id, window)?;

        let mut buf = String::with_capacity(rows.len().saturating_mul(64) + 64);
        buf.push_str(CSV_HEADER);
        buf.push('\n');

        for row in &rows {
            let ts_secs = row.ts_ms / 1000;
            let time_local = format_local_ms(row.ts_ms);
            let dev = if row.device_name.is_empty() {
                &row.device_id
            } else {
                &row.device_name
            };
            let grid_s = match row.grid {
                Grid::Online => "1",
                Grid::Offline => "0",
                Grid::Unknown => "",
            };
            let soc_s = row.soc.map(|v| format!("{v:.1}")).unwrap_or_default();
            let out_s = row.out_w.map(|v| format!("{v:.0}")).unwrap_or_default();
            let in_s = row.in_w.map(|v| format!("{v:.0}")).unwrap_or_default();
            let rem_s = row
                .remain_min
                .map(|v| format!("{v:.0}"))
                .unwrap_or_default();
            let tmp_s = row.temp_c.map(|v| format!("{v:.0}")).unwrap_or_default();

            let fields = [
                ts_secs.to_string(),
                time_local,
                dev.to_string(),
                row.source.clone(),
                grid_s.to_string(),
                soc_s,
                out_s,
                in_s,
                rem_s,
                tmp_s,
            ];
            for (idx, field) in fields.iter().enumerate() {
                if idx > 0 {
                    buf.push(',');
                }
                push_csv_field(&mut buf, field);
            }
            buf.push('\n');
        }

        atomic_write(out_path, buf.as_bytes())?;
        Ok(rows.len())
    }

    /// Deletes samples, events, and notification audit entries older than `retention_days`.
    /// Returns total deleted rows across all three tables.
    pub fn prune_older_than(
        &self,
        retention_days: u32,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        let cutoff_ms = now_ms.saturating_sub(i64::from(retention_days) * 86_400_000);
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut total = 0usize;
        total += tx.execute("DELETE FROM samples WHERE ts_ms < ?1", params![cutoff_ms])?;
        total += tx.execute("DELETE FROM events WHERE ts_ms < ?1", params![cutoff_ms])?;
        total += tx.execute(
            "DELETE FROM notify_audit WHERE ts_ms < ?1",
            params![cutoff_ms],
        )?;
        tx.commit()?;
        Ok(total)
    }

    /// Deletes up to `batch_size` expired rows across `samples`, `events`, and `notify_audit`
    /// in one short transaction so concurrent telemetry sampling is never stalled.
    /// Returns the number of rows deleted in this batch (`0` means pruning is complete).
    pub fn prune_older_than_batch(
        &self,
        retention_days: u32,
        now_ms: i64,
        batch_size: usize,
    ) -> Result<usize, StorageError> {
        let budget = batch_size.max(1);
        let cutoff_ms = now_ms.saturating_sub(i64::from(retention_days) * 86_400_000);
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut remaining = budget;
        let mut deleted = 0usize;

        for sql in [
            "DELETE FROM samples WHERE id IN (
                SELECT id FROM samples WHERE ts_ms < ?1 ORDER BY ts_ms ASC LIMIT ?2
             )",
            "DELETE FROM events WHERE id IN (
                SELECT id FROM events WHERE ts_ms < ?1 ORDER BY ts_ms ASC LIMIT ?2
             )",
            "DELETE FROM notify_audit WHERE id IN (
                SELECT id FROM notify_audit WHERE ts_ms < ?1 ORDER BY ts_ms ASC LIMIT ?2
             )",
        ] {
            if remaining == 0 {
                break;
            }
            let limit = i64::try_from(remaining).unwrap_or(i64::MAX);
            let n = tx.execute(sql, params![cutoff_ms, limit])?;
            deleted += n;
            remaining = remaining.saturating_sub(n);
        }

        tx.commit()?;
        Ok(deleted)
    }

    /// Returns `EXPLAIN QUERY PLAN` detail lines for `sql` (used to verify index utilization).
    pub fn explain_query_plan(&self, sql: &str) -> Result<Vec<String>, StorageError> {
        let conn = self.lock_conn()?;
        let explain = format!("EXPLAIN QUERY PLAN {sql}");
        let mut stmt = conn.prepare(&explain)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(3))?;
        let mut details = Vec::new();
        for item in rows {
            details.push(item?);
        }
        Ok(details)
    }

    /// Generates V2-compatible daily digest summary text.
    pub fn digest_text(
        &self,
        device_id: Option<&str>,
        hours: f64,
        now_epoch: f64,
    ) -> Result<String, StorageError> {
        let resp = self.query_history(device_id, hours, 0, now_epoch)?;
        let s = &resp.summary;
        if s.rows == 0 {
            return Ok("最近 24 小时没有采样记录（监控可能没在运行）。".to_string());
        }
        let soc_min = match s.soc_min {
            Some(v) => format!("{v:.0}%"),
            None => "未知".to_string(),
        };
        let soc_last = match s.soc_last {
            Some(v) => format!("{v:.0}%"),
            None => "未知".to_string(),
        };
        let out_avg = match s.out_w_avg {
            Some(v) => format!("{v}"),
            None => "None".to_string(),
        };
        let out_max = match s.out_w_max {
            Some(v) => format!("{v}"),
            None => "None".to_string(),
        };
        let mut lines = vec![
            format!(
                "统计区间：{} ~ {}（{} 条采样）",
                s.first_time.as_deref().unwrap_or(""),
                s.last_time.as_deref().unwrap_or(""),
                s.rows
            ),
            format!("市电中断：{} 次，合计 {} 分钟", s.outages, s.outage_minutes),
            format!("最低电量：{soc_min}　当前电量：{soc_last}"),
            format!("输出功率：平均 {out_avg} W，峰值 {out_max} W"),
        ];
        if let Some(wh) = s.est_wh {
            if wh > 0.0 {
                lines.push(format!("估算用电：约 {wh} Wh"));
            }
        }
        Ok(lines.join("\n"))
    }

    /// Reads a key from the `meta` table (useful for diagnostics/tests).
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.lock_conn()?;
        match conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        ) {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(StorageError::Sqlite(err)),
        }
    }

    fn load_sample_rows(
        &self,
        device_id: Option<&str>,
        window: Option<(f64, f64)>,
    ) -> Result<Vec<SampleRow>, StorageError> {
        let conn = self.lock_conn()?;
        let dev = device_id.map(str::trim).filter(|s| !s.is_empty());
        let cutoff_ms =
            window.map(|(hours, now_epoch)| ((now_epoch - hours * 3600.0) * 1000.0).round() as i64);

        let mut out = Vec::new();
        match (dev, cutoff_ms) {
            (Some(dev_id), Some(cut)) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                            ac_in_w, pv_w, voltage, remain_min, temp_c
                     FROM samples
                     WHERE device_id = ?1 AND ts_ms >= ?2
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let iter = stmt.query_map(params![dev_id, cut], row_to_sample)?;
                for item in iter {
                    out.push(item?);
                }
            }
            (Some(dev_id), None) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                            ac_in_w, pv_w, voltage, remain_min, temp_c
                     FROM samples
                     WHERE device_id = ?1
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let iter = stmt.query_map(params![dev_id], row_to_sample)?;
                for item in iter {
                    out.push(item?);
                }
            }
            (None, Some(cut)) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                            ac_in_w, pv_w, voltage, remain_min, temp_c
                     FROM samples
                     WHERE ts_ms >= ?1
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let iter = stmt.query_map(params![cut], row_to_sample)?;
                for item in iter {
                    out.push(item?);
                }
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT ts_ms, device_id, device_name, source, grid, soc, out_w, in_w,
                            ac_in_w, pv_w, voltage, remain_min, temp_c
                     FROM samples
                     ORDER BY ts_ms ASC, id ASC",
                )?;
                let iter = stmt.query_map([], row_to_sample)?;
                for item in iter {
                    out.push(item?);
                }
            }
        }
        Ok(out)
    }
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS samples (
            id INTEGER PRIMARY KEY,
            ts_ms INTEGER NOT NULL,
            device_id TEXT NOT NULL,
            device_name TEXT NOT NULL,
            source TEXT NOT NULL,
            grid INTEGER,
            soc REAL,
            out_w REAL,
            in_w REAL,
            ac_in_w REAL,
            pv_w REAL,
            voltage REAL,
            remain_min REAL,
            temp_c REAL
        );
        CREATE INDEX IF NOT EXISTS idx_samples_dev_ts ON samples(device_id, ts_ms);
        CREATE INDEX IF NOT EXISTS idx_samples_ts ON samples(ts_ms);

        CREATE TABLE IF NOT EXISTS events (
            id INTEGER PRIMARY KEY,
            ts_ms INTEGER NOT NULL,
            device_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            level TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_events_ts ON events(ts_ms DESC);

        CREATE TABLE IF NOT EXISTS notify_audit (
            id INTEGER PRIMARY KEY,
            ts_ms INTEGER NOT NULL,
            event_type TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            level TEXT NOT NULL,
            success INTEGER NOT NULL,
            results_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_notify_audit_ts ON notify_audit(ts_ms);

        CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    )
}

fn grid_to_sql(grid: Grid) -> Option<i64> {
    match grid {
        Grid::Online => Some(1),
        Grid::Offline => Some(0),
        Grid::Unknown => None,
    }
}

fn sql_to_grid(val: Option<i64>) -> Grid {
    match val {
        Some(1) => Grid::Online,
        Some(0) => Grid::Offline,
        _ => Grid::Unknown,
    }
}

fn finite_opt(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

fn row_to_sample(row: &rusqlite::Row<'_>) -> Result<SampleRow, rusqlite::Error> {
    Ok(SampleRow {
        ts_ms: row.get(0)?,
        device_id: row.get(1)?,
        device_name: row.get(2)?,
        source: row.get(3)?,
        grid: sql_to_grid(row.get(4)?),
        soc: row.get(5)?,
        out_w: row.get(6)?,
        in_w: row.get(7)?,
        ac_in_w: row.get(8)?,
        pv_w: row.get(9)?,
        voltage: row.get(10)?,
        remain_min: row.get(11)?,
        temp_c: row.get(12)?,
    })
}

fn row_to_event(row: &rusqlite::Row<'_>) -> Result<EventRecord, rusqlite::Error> {
    let id: i64 = row.get(0)?;
    let ts_ms: i64 = row.get(1)?;
    Ok(EventRecord {
        id,
        ts_epoch: ts_ms as f64 / 1000.0,
        time_local: format_local_ms(ts_ms),
        device_id: row.get(2)?,
        kind: row.get(3)?,
        level: row.get(4)?,
        title: row.get(5)?,
        body: row.get(6)?,
    })
}

fn format_local_ms(ts_ms: i64) -> String {
    match Local.timestamp_millis_opt(ts_ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => String::new(),
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

struct HistoryStreamAcc {
    hours: f64,
    max_points: usize,
    total_rows: usize,
    row_idx: usize,
    sample_k: usize,
    points: Vec<HistoryPoint>,
    outages: u64,
    outage_seconds: f64,
    prev_grid: Grid,
    outage_start: Option<f64>,
    soc_min: Option<f64>,
    soc_last: Option<f64>,
    out_w_sum: f64,
    out_w_cnt: u64,
    out_w_max: Option<f64>,
    est_wh: Option<f64>,
    prev_power: Option<(f64, f64)>,
    first_ts_ms: Option<i64>,
    last_ts_ms: Option<i64>,
    win_start: f64,
    win_end: f64,
    slot_dur: f64,
    slots: [(bool, bool, u32); UPTIME_SLOT_COUNT],
    online_count: u64,
    known_count: u64,
}

impl HistoryStreamAcc {
    fn new(hours: f64, max_points: usize, total_rows: usize, win_start: f64, win_end: f64) -> Self {
        let span = (win_end - win_start).max(1.0);
        Self {
            hours,
            max_points,
            total_rows,
            row_idx: 0,
            sample_k: 0,
            points: Vec::with_capacity(max_points.min(total_rows)),
            outages: 0,
            outage_seconds: 0.0,
            prev_grid: Grid::Unknown,
            outage_start: None,
            soc_min: None,
            soc_last: None,
            out_w_sum: 0.0,
            out_w_cnt: 0,
            out_w_max: None,
            est_wh: None,
            prev_power: None,
            first_ts_ms: None,
            last_ts_ms: None,
            win_start,
            win_end,
            slot_dur: span / UPTIME_SLOT_COUNT as f64,
            slots: [(false, false, 0); UPTIME_SLOT_COUNT],
            online_count: 0,
            known_count: 0,
        }
    }

    fn push_row(&mut self, row: &rusqlite::Row<'_>) -> Result<(), rusqlite::Error> {
        let ts_ms: i64 = row.get(0)?;
        let grid = sql_to_grid(row.get(1)?);
        let soc: Option<f64> = row.get(2)?;
        let out_w: Option<f64> = row.get(3)?;
        let in_w: Option<f64> = row.get(4)?;

        if self.first_ts_ms.is_none() {
            self.first_ts_ms = Some(ts_ms);
        }
        self.last_ts_ms = Some(ts_ms);

        let ts = ts_ms as f64 / 1000.0;
        if grid == Grid::Offline {
            if self.prev_grid != Grid::Offline {
                self.outages += 1;
                self.outage_start = Some(ts);
            }
        } else if self.prev_grid == Grid::Offline {
            if let Some(start) = self.outage_start.take() {
                self.outage_seconds += (ts - start).max(0.0);
            }
        }
        self.prev_grid = grid;

        if let Some(s) = soc.filter(|v| v.is_finite()) {
            self.soc_min = Some(self.soc_min.map_or(s, |m| m.min(s)));
            self.soc_last = Some(s);
        }
        if let Some(watts) = out_w.filter(|v| v.is_finite()) {
            self.out_w_sum += watts;
            self.out_w_cnt += 1;
            self.out_w_max = Some(self.out_w_max.map_or(watts, |m| m.max(watts)));
            if ts.is_finite() {
                if let Some((prev_ts, prev_watts)) = self.prev_power {
                    let acc = self.est_wh.get_or_insert(0.0);
                    let dt = ts - prev_ts;
                    if dt > 0.0 && dt <= 3600.0 {
                        *acc += prev_watts * dt / 3600.0;
                    }
                }
                self.prev_power = Some((ts, watts));
            }
        }

        if ts >= self.win_start && ts <= self.win_end {
            let raw_idx = ((ts - self.win_start) / self.slot_dur).floor() as isize;
            let idx = raw_idx.clamp(0, (UPTIME_SLOT_COUNT - 1) as isize) as usize;
            let entry = &mut self.slots[idx];
            entry.2 += 1;
            match grid {
                Grid::Online => entry.0 = true,
                Grid::Offline => entry.1 = true,
                Grid::Unknown => {}
            }
        }

        match grid {
            Grid::Online => {
                self.online_count += 1;
                self.known_count += 1;
            }
            Grid::Offline => {
                self.known_count += 1;
            }
            Grid::Unknown => {}
        }

        let take_point = if self.max_points == 0 {
            false
        } else if self.total_rows <= self.max_points {
            true
        } else if self.max_points == 1 {
            self.row_idx + 1 == self.total_rows
        } else {
            let last_idx = self.total_rows - 1;
            let denom = self.max_points - 1;
            let mut matched = false;
            while self.sample_k < self.max_points {
                let target = self.sample_k * last_idx / denom;
                if self.row_idx == target {
                    self.sample_k += 1;
                    matched = true;
                } else {
                    break;
                }
            }
            matched
        };

        if take_point {
            self.points.push(HistoryPoint {
                ts_epoch: ts,
                soc,
                out_w,
                in_w,
                grid,
            });
        }

        self.row_idx += 1;
        Ok(())
    }

    fn finish(mut self) -> HistoryResponse {
        if let (Some(start), Some(last_ms)) = (self.outage_start, self.last_ts_ms) {
            let last_ts = last_ms as f64 / 1000.0;
            self.outage_seconds += (last_ts - start).max(0.0);
        }

        let summary = HistorySummary {
            rows: self.row_idx as u64,
            hours: self.hours,
            outages: self.outages,
            outage_minutes: round1(self.outage_seconds / 60.0),
            soc_min: self.soc_min,
            soc_last: self.soc_last,
            out_w_avg: (self.out_w_cnt > 0).then(|| round1(self.out_w_sum / self.out_w_cnt as f64)),
            out_w_max: self.out_w_max,
            est_wh: self.est_wh.map(round1),
            first_time: self.first_ts_ms.map(format_local_ms),
            last_time: self.last_ts_ms.map(format_local_ms),
        };
        let uptime_slots = finalize_uptime_slots(&self.slots, self.win_start, self.win_end);
        let uptime_pct = (self.known_count > 0)
            .then(|| round2((self.online_count as f64 / self.known_count as f64) * 100.0));

        HistoryResponse {
            summary,
            points: self.points,
            uptime_slots,
            uptime_pct,
        }
    }
}

fn finalize_uptime_slots(
    slots: &[(bool, bool, u32); UPTIME_SLOT_COUNT],
    start_epoch: f64,
    end_epoch: f64,
) -> Vec<UptimeSlot> {
    let span = (end_epoch - start_epoch).max(1.0);
    let slot_dur = span / UPTIME_SLOT_COUNT as f64;
    (0..UPTIME_SLOT_COUNT)
        .map(|i| {
            let (has_online, has_offline, sample_count) = slots[i];
            let state = if has_offline {
                Grid::Offline
            } else if has_online {
                Grid::Online
            } else {
                Grid::Unknown
            };
            UptimeSlot {
                start_epoch: start_epoch + i as f64 * slot_dur,
                end_epoch: start_epoch + (i + 1) as f64 * slot_dur,
                state,
                sample_count,
            }
        })
        .collect()
}

fn parse_v2_grid_str(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "1" | "true" | "online" => Some(1),
        "0" | "false" | "offline" => Some(0),
        _ => match s {
            "正常" | "市电正常" => Some(1),
            "中断" | "市电中断" | "停电" => Some(0),
            _ => None,
        },
    }
}

fn col_str(row: &[String], col_idx: &HashMap<String, usize>, name: &str) -> String {
    col_idx
        .get(name)
        .and_then(|&idx| row.get(idx))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn col_f64(row: &[String], col_idx: &HashMap<String, usize>, name: &str) -> Option<f64> {
    let s = col_idx
        .get(name)
        .and_then(|&idx| row.get(idx))
        .map(|s| s.trim())?;
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn push_csv_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

/// RFC-4180 compliant CSV parser handling UTF-8 BOM, quoted multiline fields, and `""` escapes.
fn parse_csv(input: &str, strict: bool) -> Result<Vec<Vec<String>>, StorageError> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if !(row.len() == 1 && row[0].is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if !(row.len() == 1 && row[0].is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(ch),
            }
        }
    }

    if strict && in_quotes {
        return Err(StorageError::InvalidData("V2 CSV unclosed quote".into()));
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if !(row.len() == 1 && row[0].is_empty()) {
            rows.push(row);
        }
    }
    Ok(rows)
}
