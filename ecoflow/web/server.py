from __future__ import annotations

import hmac
import json
import logging
import socket
import threading
import time
from datetime import datetime
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlsplit

from ecoflow.storage import history

logger = logging.getLogger("ecoflow.web")


class StatusBus:
    """监控线程与网页线程之间的数据共享总线。"""

    def __init__(self, cfg: Any):
        self.cfg = cfg
        self.lock = threading.Lock()
        self.data: dict[str, Any] = {
            "ts": 0, "device": "", "source": "", "grid": None, "soc": None,
            "out_w": None, "in_w": None, "remain_min": None, "temp": None,
            "grid_text": "未知", "updated": "", "history": [],
        }

    def update(self, machine: Any, metrics: Any, source: str, device: str, *, offline: bool = False) -> None:
        offline = offline or metrics is None
        grid = None if offline else machine.grid_on
        grid_text = "市电正常" if grid is True else ("停电中（电池供电）" if grid is False else "未知")
        ts = time.time()
        soc = None if offline else metrics.soc
        out_w = None if offline else metrics.out_w or metrics.ac_in_w
        with self.lock:
            self.data.update({
                "ts": ts,
                "device": device,
                "source": source,
                "grid": grid if isinstance(grid, bool) else None,
                "grid_text": "通信中断" if offline else grid_text,
                "soc": soc,
                "out_w": out_w,
                "in_w": None if offline else metrics.in_sum_w or metrics.ac_in_w,
                "remain_min": None if offline else metrics.remain_min,
                "temp": None if offline else (metrics.raw or {}).get("bms_max_cell_temp"),
                "updated": datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
            })
            if offline:
                return
            hist = self.data["history"]
            hist.append({"ts": ts, "soc": soc, "out_w": out_w})
            if len(hist) > 720:
                del hist[: len(hist) - 720]

    def snapshot(self) -> dict[str, Any]:
        with self.lock:
            return {**self.data, "history": self.data["history"].copy()}


def render_page(data: dict[str, Any], series_data: dict[str, Any] | None = None) -> str:
    soc = data.get("soc")
    soc_text = "—" if soc is None else f"{float(soc):.0f}%"
    out_w = data.get("out_w")
    in_w = data.get("in_w")
    remain = data.get("remain_min")
    temp = data.get("temp")
    state = str(data.get("grid_text") or "未知")
    color = "#2f855a" if state == "市电正常" else ("#c53030" if "停电" in state else "#4a5568")
    state = escape(state, quote=True)
    source = escape(str(data.get("source") or "—"), quote=True)
    device = escape(str(data.get("device") or "—"), quote=True)
    updated = escape(str(data.get("updated") or "—"), quote=True)
    points = (series_data or {}).get("points") or []
    chart_json = (
        json.dumps(points, ensure_ascii=False)
        .replace("</", r"<\/")
        .replace("\u2028", r"\u2028")
        .replace("\u2029", r"\u2029")
    )

    return f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>睿3 供电监控 V2</title>
<style>
 body{{margin:0;background:#f2f4f8;color:#1a202c;font-family:-apple-system,"Microsoft YaHei UI",sans-serif}}
 .wrap{{max-width:680px;margin:0 auto;padding:18px}}
 h1{{font-size:19px;margin:0 0 4px}}
 .sub{{color:#718096;font-size:12px;margin-bottom:14px}}
 .pill{{display:inline-block;padding:6px 14px;border-radius:20px;background:{color};color:#fff;font-weight:600;font-size:14px}}
 .cards{{display:flex;flex-wrap:wrap;gap:10px;margin:16px 0}}
 .card{{flex:1 1 45%;background:#fff;border:1px solid #dfe4ec;border-radius:12px;padding:12px 14px}}
 .card .k{{color:#718096;font-size:12px}}
 .card .v{{font-size:26px;font-weight:700;margin-top:4px}}
 .foot{{color:#718096;font-size:12px;margin-top:10px}}
 canvas{{width:100%;height:170px;background:#fff;border:1px solid #dfe4ec;border-radius:12px}}
</style></head><body><div class="wrap">
 <h1>睿3 供电监控 V2</h1>
 <div class="sub">EcoFlow RIVER 3 · 只读状态页 · 通道 <span id="source">{source}</span></div>
 <div class="pill" id="grid">{state}</div>
 <div class="cards">
   <div class="card"><div class="k">电池电量</div><div class="v" id="soc">{soc_text}</div></div>
   <div class="card"><div class="k">输出功率</div><div class="v" id="out_w">{'—' if out_w is None else f'{float(out_w):.0f} W'}</div></div>
   <div class="card"><div class="k">市电输入</div><div class="v" id="in_w">{'—' if in_w is None else f'{float(in_w):.0f} W'}</div></div>
   <div class="card"><div class="k">预计可用</div><div class="v" id="remain_min">{'—' if remain is None else f'{float(remain):.0f} 分'}</div></div>
 </div>
 <canvas id="c" width="680" height="170"></canvas>
 <div class="foot">设备：<span id="device">{device}</span>　温度：<span id="temp">{'—' if temp is None else f'{float(temp):.0f}℃'}</span>　
   最后更新：<span id="updated">{updated}</span><br>只读状态页 · 每 5 秒自动刷新（<span id="ago">—</span>）</div>
</div>
<script>
const pts = {chart_json};
function draw(rows) {{
  const c = document.getElementById('c'), ctx = c.getContext('2d');
  ctx.clearRect(0,0,c.width,c.height);
  const soc = rows.map(r => r.soc).filter(v => v !== null);
  const out = rows.map(r => r.out_w).filter(v => v !== null);
  if (!soc.length) {{ ctx.fillStyle='#a0aec0'; ctx.font='14px sans-serif'; ctx.fillText('暂无历史数据',16,40); return; }}
  const n = soc.length, maxOut = Math.max(10, ...out), pad = 22;
  ctx.strokeStyle = '#2b6cb0'; ctx.lineWidth = 2; ctx.beginPath();
  soc.forEach((v,i) => {{
    const x = pad + i * (c.width - pad*2) / Math.max(1, n-1);
    const y = pad + (100 - v) * (c.height - pad*2) / 100;
    i ? ctx.lineTo(x,y) : ctx.moveTo(x,y);
  }});
  ctx.stroke();
  ctx.fillStyle = 'rgba(183,121,31,0.35)';
  out.forEach((v,i) => {{
    const w = (c.width - pad*2) / Math.max(1, n) * 0.6;
    const x = pad + i * (c.width - pad*2) / Math.max(1, n-1) - w/2;
    const h = v / maxOut * (c.height - pad*2);
    ctx.fillRect(x, c.height - pad - h, w, h);
  }});
  ctx.fillStyle = '#718096'; ctx.font = '11px sans-serif';
  ctx.fillText('电量 0~100%（蓝线）　输出功率（黄柱，峰值 ' + maxOut.toFixed(0) + ' W）', pad, 14);
}}
draw(pts);
let sampledAt = {json.dumps(data.get("ts") or 0)};
function setText(id, value) {{
  document.getElementById(id).textContent = value;
}}
function metric(value, unit) {{
  return value == null ? '—' : Number(value).toFixed(0) + unit;
}}
function refreshAge() {{
  setText('ago', sampledAt > 0
    ? Math.max(0, Math.floor(Date.now() / 1000 - sampledAt)) + ' 秒前采样'
    : '暂无采样');
}}
function updateStatus(d) {{
  const state = d.grid_text || '未知';
  setText('grid', state);
  document.getElementById('grid').style.background = state === '市电正常'
    ? '#2f855a' : (state.includes('停电') ? '#c53030' : '#4a5568');
  setText('soc', metric(d.soc, '%'));
  setText('out_w', metric(d.out_w, ' W'));
  setText('in_w', metric(d.in_w, ' W'));
  setText('remain_min', metric(d.remain_min, ' 分'));
  setText('temp', metric(d.temp, '℃'));
  setText('source', d.source || '—');
  setText('device', d.device || '—');
  setText('updated', d.updated || '—');
  sampledAt = d.ts;
  refreshAge();
}}
refreshAge();
setInterval(async () => {{
  refreshAge();
  try {{
    const response = await fetch('api/status' + location.search);
    if (!response.ok) return;
    const d = await response.json();
    if (!Number.isFinite(d.ts) || d.ts <= 0 || d.ts < sampledAt) return;
    updateStatus(d);
    if (d.series && d.series.points) draw(d.series.points);
  }} catch (_) {{}}
}}, 5000);
</script></body></html>"""


def start_server(bus: StatusBus, cfg: Any, log_fn: Any = None, base_dir: Path | None = None) -> ThreadingHTTPServer:
    port = int(cfg.get("web.port", 8765))
    token = str(cfg.get("web.token", "") or "")
    bind_ip = str(cfg.get("web.bind", "127.0.0.1") or "127.0.0.1")
    b_dir = base_dir or cfg.base_dir
    token_bytes = token.encode("utf-8")
    if bind_ip not in ("127.0.0.1", "::1", "localhost") and not token:
        warning = "状态页绑定到非回环地址且未启用口令保护，请设置 web.token"
        if log_fn:
            log_fn(warning, "WARN")
        else:
            logger.warning(warning)

    cache_lock = threading.Lock()
    cached_key = None
    cached_series: dict[str, Any] = {}

    def get_series() -> dict[str, Any]:
        nonlocal cached_key, cached_series
        with cache_lock:
            csv_path = history.history_path(b_dir, cfg)
            try:
                info = csv_path.stat()
                key = (csv_path, info.st_mtime_ns, info.st_size)
            except FileNotFoundError:
                key = (csv_path, None, None)
            if key != cached_key:
                cached_series = history.series(b_dir, cfg, hours=6, max_points=120)
                cached_key = key
            return cached_series

    class Handler(BaseHTTPRequestHandler):
        def setup(self) -> None:
            self.request.settimeout(10.0)
            super().setup()

        def _allowed(self) -> bool:
            if not token_bytes:
                return True
            scheme, _, bearer = self.headers.get("Authorization", "").partition(" ")
            candidates = [self.headers.get("X-Access-Token", "")]
            if scheme.lower() == "bearer":
                candidates.append(bearer)
            try:
                candidates.extend(parse_qs(urlsplit(self.path).query).get("t", []))
            except ValueError:
                return False
            return any(hmac.compare_digest(value.encode("utf-8"), token_bytes) for value in candidates)

        def _send(self, body: str, ctype: str = "text/html; charset=utf-8", code: int = 200) -> None:
            raw = body.encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:
            if not self._allowed():
                self._send("403 Forbidden（请在 URL 后附带 ?t=口令）\n", "text/plain; charset=utf-8", 403)
                return
            path_only = self.path.split("?", 1)[0]
            if path_only in ("/", "/index.html"):
                data = bus.snapshot()
                series_data = get_series()
                self._send(render_page(data, series_data))
            elif path_only == "/api/status":
                data = bus.snapshot()
                data["series"] = get_series()
                self._send(json.dumps(data, ensure_ascii=False), "application/json; charset=utf-8")
            else:
                self._send("404 Not Found\n", "text/plain; charset=utf-8", 404)

        def log_message(self, format: str, *args: Any) -> None:
            pass

    class Server(ThreadingHTTPServer):
        address_family = socket.AF_INET6 if ":" in bind_ip else socket.AF_INET

    server = Server((bind_ip, port), Handler)
    th = threading.Thread(target=server.serve_forever, name="web-server", daemon=True)
    th.start()
    if log_fn:
        url_host = f"[{bind_ip}]" if ":" in bind_ip else bind_ip
        log_fn(
            f"局域网状态页已启动：http://{url_host}:{server.server_port}/" + ("（已启用口令保护）" if token else ""),
            "INFO",
        )
    return server
