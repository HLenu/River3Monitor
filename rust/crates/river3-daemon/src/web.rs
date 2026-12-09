//! Embedded Precision Instrument web dashboard (`axum` + SSE + constant-time token auth).

use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use river3_ipc::{
    DaemonStatus, EventRecord, HistoryPoint, HistoryResponse, HistorySummary, PushEvent,
    ShutdownStatus, UptimeSlot,
};
use river3_storage::sqlite::HistoryStore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, watch, RwLock};

const INDEX_HTML: &str = include_str!("web_ui.html");
const LOGIN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>睿3 供电监控 V3 · 登录</title>
<style>
  body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#09090b;color:#f4f4f5;font-family:"Segoe UI","Microsoft YaHei UI",sans-serif}
  .box{width:min(360px,92vw);background:#111113;border:1px solid #2f2f35;border-radius:12px;padding:22px}
  h1{margin:0 0 6px;font-size:18px}
  p{margin:0 0 16px;font-size:12px;color:#a1a1aa}
  input{width:100%;box-sizing:border-box;padding:10px 12px;border-radius:8px;border:1px solid #2f2f35;background:#18181b;color:#f4f4f5;font-size:14px;margin-bottom:12px}
  button{width:100%;padding:10px;border:0;border-radius:8px;background:#53cda2;color:#09090b;font-weight:700;font-size:14px;cursor:pointer}
  .err{color:#ff91a6;font-size:12px;min-height:16px;margin-top:8px}
</style></head><body>
<div class="box">
  <h1>睿3 供电监控 V3</h1>
  <p>请输入访问口令（web.token）以查看状态面板</p>
  <form method="post" action="/api/login">
    <input type="password" name="token" placeholder="访问口令" autocomplete="current-password" required autofocus>
    <button type="submit">进入监控面板</button>
  </form>
</div></body></html>"#;

const CSP_HEADER: &str = "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'";
const COOKIE_NAME: &str = "r3_token";

/// Shared state for the embedded web dashboard router.
#[derive(Clone)]
pub struct WebState {
    pub status: Arc<RwLock<DaemonStatus>>,
    pub push_tx: broadcast::Sender<PushEvent>,
    pub history: Arc<Mutex<HistoryStore>>,
    pub token: String,
    pub stop_rx: watch::Receiver<bool>,
}

fn never_stop_rx() -> watch::Receiver<bool> {
    static TX: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
    TX.get_or_init(|| watch::channel(false).0).subscribe()
}

impl WebState {
    pub fn new(
        status: Arc<RwLock<DaemonStatus>>,
        push_tx: broadcast::Sender<PushEvent>,
        history: Arc<Mutex<HistoryStore>>,
        token: impl Into<String>,
    ) -> Self {
        Self {
            status,
            push_tx,
            history,
            token: token.into(),
            stop_rx: never_stop_rx(),
        }
    }

    pub fn with_stop(mut self, stop_rx: watch::Receiver<bool>) -> Self {
        self.stop_rx = stop_rx;
        self
    }
}

/// Builds the complete `axum::Router` with constant-time auth and security headers.
pub fn build_router(state: WebState) -> Router {
    Router::new()
        .route("/", get(index_handler))
        .route("/index.html", get(index_handler))
        .route("/login", get(login_page_handler))
        .route("/api/login", post(api_login_handler))
        .route("/api/status", get(api_status_handler))
        .route("/api/history", get(api_history_handler))
        .route("/api/events", get(api_events_handler))
        .route("/api/events/stream", get(api_events_stream_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(middleware::from_fn(security_headers_middleware))
        .with_state(state)
}

/// Serves the web dashboard until `stop_rx` transitions to `true`.
pub async fn serve_web(
    listener: tokio::net::TcpListener,
    mut state: WebState,
    mut stop_rx: watch::Receiver<bool>,
) -> std::io::Result<()> {
    state.stop_rx = stop_rx.clone();
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            while !*stop_rx.borrow() {
                if stop_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
}

async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CSP_HEADER),
    );
    if is_api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

async fn auth_middleware(State(state): State<WebState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let bypass = state.token.is_empty()
        || (*req.method() == Method::GET && path == "/login")
        || (*req.method() == Method::POST && path == "/api/login");
    if bypass {
        return next.run(req).await;
    }

    if request_authorized(&req, &state.token) {
        next.run(req).await
    } else {
        (
            StatusCode::FORBIDDEN,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "403 Forbidden（请提供有效访问口令或访问 /login）\n",
        )
            .into_response()
    }
}

fn request_authorized(req: &Request, expected_token: &str) -> bool {
    let headers = req.headers();

    if let Some(val) = headers.get("x-access-token").and_then(|v| v.to_str().ok()) {
        if constant_time_token_eq(val, expected_token) {
            return true;
        }
    }

    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some((scheme, bearer)) = auth.split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer")
                && constant_time_token_eq(bearer.trim(), expected_token)
            {
                return true;
            }
        }
    }

    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for pair in cookie_hdr.split(';') {
            if let Some((k, v)) = pair.trim().split_once('=') {
                if k.trim() == COOKIE_NAME {
                    let decoded = percent_decode(v.trim());
                    if constant_time_token_eq(&decoded, expected_token) {
                        return true;
                    }
                }
            }
        }
    }

    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "t" {
                    let decoded = percent_decode(v);
                    if constant_time_token_eq(&decoded, expected_token) {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Constant-time token comparison over fixed-size SHA-256 digests so token length is not leaked.
fn constant_time_token_eq(candidate: &str, expected: &str) -> bool {
    let cand_hash = Sha256::digest(candidate.as_bytes());
    let exp_hash = Sha256::digest(expected.as_bytes());
    cand_hash.ct_eq(&exp_hash).into()
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn login_page_handler() -> Html<&'static str> {
    Html(LOGIN_HTML)
}

#[derive(Deserialize)]
struct LoginJson {
    token: String,
}

async fn api_login_handler(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

    let submitted = if is_json {
        serde_json::from_slice::<LoginJson>(&body)
            .map(|p| p.token)
            .unwrap_or_default()
    } else {
        parse_form_token(&String::from_utf8_lossy(&body)).unwrap_or_default()
    };

    if !state.token.is_empty() && !constant_time_token_eq(&submitted, &state.token) {
        return (
            StatusCode::FORBIDDEN,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "403 Forbidden（口令错误）\n",
        )
            .into_response();
    }

    let cookie_val = percent_encode(&submitted);
    let set_cookie = format!("{COOKIE_NAME}={cookie_val}; HttpOnly; SameSite=Strict; Path=/");

    let mut resp = if is_json {
        (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
    } else {
        (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, HeaderValue::from_static("/"))],
            "",
        )
            .into_response()
    };

    if let Ok(hv) = HeaderValue::from_str(&set_cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

#[derive(Clone, Debug, Serialize)]
struct ApiStatusResponse {
    ts: f64,
    device: String,
    source: String,
    grid: Option<bool>,
    grid_text: String,
    soc: Option<f64>,
    out_w: Option<f64>,
    in_w: Option<f64>,
    ac_in_w: Option<f64>,
    pv_w: Option<f64>,
    voltage: Option<f64>,
    remain_min: Option<f64>,
    temp: Option<f64>,
    updated: String,
    offline: bool,
    outage_confirmed: bool,
    shutdown: ShutdownStatus,
    history: Vec<HistoryPoint>,
    series: Option<HistoryResponse>,
    uptime_slots: Vec<UptimeSlot>,
    uptime_pct: Option<f64>,
}

async fn api_status_handler(State(state): State<WebState>) -> Response {
    let daemon_status = state.status.read().await.clone();
    let device_filter = (!daemon_status.primary.device_id.trim().is_empty())
        .then(|| daemon_status.primary.device_id.clone());
    let now_epoch = current_epoch_secs();
    let history_arc = Arc::clone(&state.history);

    let series = tokio::task::spawn_blocking(move || {
        let store = history_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.query_history(device_filter.as_deref(), 6.0, 120, now_epoch)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .map(sanitize_history_response);

    let payload = build_status_payload(&daemon_status, series);
    Json(payload).into_response()
}

#[derive(Deserialize)]
struct HistoryQuery {
    hours: Option<f64>,
    max_points: Option<usize>,
    device: Option<String>,
}

async fn api_history_handler(
    State(state): State<WebState>,
    Query(q): Query<HistoryQuery>,
) -> Response {
    let hours = q
        .hours
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(24.0)
        .clamp(0.1, 2160.0);
    let max_points = q.max_points.unwrap_or(240).clamp(1, 2000);
    let device = q.device.filter(|s| !s.trim().is_empty());
    let now_epoch = current_epoch_secs();
    let history_arc = Arc::clone(&state.history);

    let res = tokio::task::spawn_blocking(move || {
        let store = history_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.query_history(device.as_deref(), hours, max_points, now_epoch)
    })
    .await;

    match res {
        Ok(Ok(resp)) => Json(sanitize_history_response(resp)).into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("history query failed: {err}"),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("history task failed: {err}"),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    limit: Option<usize>,
    device: Option<String>,
}

async fn api_events_handler(
    State(state): State<WebState>,
    Query(q): Query<EventsQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let device = q.device.filter(|s| !s.trim().is_empty());
    let history_arc = Arc::clone(&state.history);

    let res = tokio::task::spawn_blocking(move || {
        let store = history_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.query_events(device.as_deref(), limit)
    })
    .await;

    match res {
        Ok(Ok(events)) => {
            let sanitized: Vec<EventRecord> = events
                .into_iter()
                .map(|mut ev| {
                    ev.ts_epoch = finite_or_zero(ev.ts_epoch);
                    ev
                })
                .collect();
            Json(sanitized).into_response()
        }
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("events query failed: {err}"),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("events task failed: {err}"),
        )
            .into_response(),
    }
}

async fn api_events_stream_handler(
    State(state): State<WebState>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.push_tx.subscribe();
    let stop_rx = state.stop_rx.clone();
    let stream = stream::unfold((rx, stop_rx), |(mut rx, mut stop_rx)| async move {
        loop {
            if *stop_rx.borrow() {
                return None;
            }
            let msg = tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        return None;
                    }
                    continue;
                }
                res = rx.recv() => res,
            };
            match msg {
                Ok(PushEvent::StatusUpdate(status)) => {
                    let payload = build_status_payload(&status, None);
                    if let Ok(json) = serde_json::to_string(&payload) {
                        let ev = Event::default().event("status").data(json);
                        return Some((Ok::<Event, Infallible>(ev), (rx, stop_rx)));
                    }
                }
                Ok(PushEvent::DeviceEvent(mut ev_rec)) => {
                    ev_rec.ts_epoch = finite_or_zero(ev_rec.ts_epoch);
                    if let Ok(json) = serde_json::to_string(&ev_rec) {
                        let ev = Event::default().event("event").data(json);
                        return Some((Ok::<Event, Infallible>(ev), (rx, stop_rx)));
                    }
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

fn build_status_payload(
    status: &DaemonStatus,
    series: Option<HistoryResponse>,
) -> ApiStatusResponse {
    let p = &status.primary;
    let offline = p.offline;
    let device = if !p.device_name.trim().is_empty() {
        p.device_name.clone()
    } else {
        p.device_id.clone()
    };
    let source = if !status.active_source.trim().is_empty() {
        status.active_source.clone()
    } else {
        p.source.label().to_string()
    };
    let grid = if offline { None } else { p.grid.as_bool() };
    let grid_text = if offline {
        "通信中断".to_string()
    } else if !p.grid_text.trim().is_empty() {
        p.grid_text.clone()
    } else {
        p.grid.zh_text().to_string()
    };

    let shutdown = ShutdownStatus {
        armed: status.shutdown.armed,
        dry_run: status.shutdown.dry_run,
        active_deadline_epoch: finite_opt(status.shutdown.active_deadline_epoch),
        grace_seconds: status.shutdown.grace_seconds,
        cancel_available: status.shutdown.cancel_available,
        last_error: status.shutdown.last_error.clone(),
    };

    let history_points = series
        .as_ref()
        .map(|s| s.points.clone())
        .unwrap_or_default();
    let uptime_slots = series
        .as_ref()
        .map(|s| s.uptime_slots.clone())
        .unwrap_or_default();
    let uptime_pct = series.as_ref().and_then(|s| finite_opt(s.uptime_pct));

    ApiStatusResponse {
        ts: finite_or_zero(p.ts_epoch),
        device,
        source,
        grid,
        grid_text,
        soc: if offline { None } else { finite_opt(p.soc) },
        out_w: if offline { None } else { finite_opt(p.out_w) },
        in_w: if offline { None } else { finite_opt(p.in_w) },
        ac_in_w: if offline { None } else { finite_opt(p.ac_in_w) },
        pv_w: if offline { None } else { finite_opt(p.pv_w) },
        voltage: if offline { None } else { finite_opt(p.voltage) },
        remain_min: if offline {
            None
        } else {
            finite_opt(p.remain_min)
        },
        temp: if offline { None } else { finite_opt(p.temp_c) },
        updated: p.updated_local.clone(),
        offline,
        outage_confirmed: p.outage_confirmed,
        shutdown,
        history: history_points,
        series,
        uptime_slots,
        uptime_pct,
    }
}

fn sanitize_history_response(mut resp: HistoryResponse) -> HistoryResponse {
    resp.summary = HistorySummary {
        rows: resp.summary.rows,
        hours: finite_or_zero(resp.summary.hours),
        outages: resp.summary.outages,
        outage_minutes: finite_or_zero(resp.summary.outage_minutes),
        soc_min: finite_opt(resp.summary.soc_min),
        soc_last: finite_opt(resp.summary.soc_last),
        out_w_avg: finite_opt(resp.summary.out_w_avg),
        out_w_max: finite_opt(resp.summary.out_w_max),
        est_wh: finite_opt(resp.summary.est_wh),
        first_time: resp.summary.first_time,
        last_time: resp.summary.last_time,
    };
    for pt in &mut resp.points {
        pt.ts_epoch = finite_or_zero(pt.ts_epoch);
        pt.soc = finite_opt(pt.soc);
        pt.out_w = finite_opt(pt.out_w);
        pt.in_w = finite_opt(pt.in_w);
    }
    for slot in &mut resp.uptime_slots {
        slot.start_epoch = finite_or_zero(slot.start_epoch);
        slot.end_epoch = finite_or_zero(slot.end_epoch);
    }
    resp.uptime_pct = finite_opt(resp.uptime_pct);
    resp
}

fn finite_opt(val: Option<f64>) -> Option<f64> {
    val.filter(|v| v.is_finite())
}

fn finite_or_zero(val: f64) -> f64 {
    if val.is_finite() {
        val
    } else {
        0.0
    }
}

fn current_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn parse_form_token(body: &str) -> Option<String> {
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" {
                return Some(percent_decode(v));
            }
        }
    }
    None
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0F));
        }
    }
    out
}

fn hex_digit(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
