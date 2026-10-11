#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# 局域网只读状态页：手机浏览器打开 http://<电脑IP>:8765 就能看电量/功率/状态/曲线。
# 只读、无写操作；可设 token（访问时要带 ?t=xxx）。在监控进程里以线程方式跑。

from __future__ import annotations

import json
import threading
import time
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class StatusBus:
    """监控线程与网页线程之间的共享状态。"""

    def __init__(self, cfg):
        self.cfg = cfg
        self.lock = threading.Lock()
        self.data: dict = {"ts": 0, "device": "", "source": "", "grid": None, "soc": None,
                           "out_w": None, "in_w": None, "remain_min": None, "temp": None,
                           "grid_text": "未知", "updated": "", "history": []}

    def update(self, machine, metrics, source: str, device: str) -> None:
        grid = machine.grid_on
        grid = grid if isinstance(grid, bool) else None  # JSON 边界保留原有 null 格式
        point = {"ts": time.time(), "soc": metrics.soc, "out_w": metrics.out_w or metrics.ac_in_w}
        with self.lock:
            self.data.update({
                "ts": time.time(),
                "device": device,
                "source": source,
                "grid": grid,
                "grid_text": "市电正常" if grid is True else ("停电中（电池供电）" if grid is False else "未知"),
                "soc": metrics.soc,
                "out_w": metrics.out_w or metrics.ac_in_w,
                "in_w": metrics.in_sum_w or metrics.ac_in_w,
                "remain_min": metrics.remain_min,
                "temp": (metrics.raw or {}).get("bms_max_cell_temp"),
                "updated": datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
            })
            history = self.data.setdefault("history", [])
            history.append(point)
            if len(history) > 720:  # 保留最近 720 个点（约 2 小时 @10s）
                del history[: len(history) - 720]
        del device

    def snapshot(self) -> dict:
        with self.lock:
            return dict(self.data)


def render_page(data: dict, series: dict | None = None) -> str:
    soc = data.get("soc")
    soc_text = "—" if soc is None else f"{float(soc):.0f}%"
    out_w = data.get("out_w")
    in_w = data.get("in_w")
    remain = data.get("remain_min")
    temp = data.get("temp")
    state = data.get("grid_text", "未知")
    color = "#2f855a" if state == "市电正常" else ("#c53030" if "停电" in state else "#4a5568")
    points = (series or {}).get("points") or []
    chart = json.dumps(points, ensure_ascii=False)
    return f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>睿3 供电监控</title>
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
 <h1>睿3 供电监控</h1>
 <div class="sub">EcoFlow RIVER 3 · 只读状态页 · 数据来自 {data.get('source') or '—'}</div>
 <div class="pill">{state}</div>
 <div class="cards">
   <div class="card"><div class="k">电池电量</div><div class="v">{soc_text}</div></div>
   <div class="card"><div class="k">输出功率</div><div class="v">{'—' if out_w is None else f'{float(out_w):.0f} W'}</div></div>
   <div class="card"><div class="k">市电输入</div><div class="v">{'—' if in_w is None else f'{float(in_w):.0f} W'}</div></div>
   <div class="card"><div class="k">预计可用</div><div class="v">{'—' if remain is None else f'{float(remain):.0f} 分'}</div></div>
 </div>
 <canvas id="c" width="680" height="170"></canvas>
 <div class="foot">设备：{data.get('device') or '—'}　温度：{'—' if temp is None else f'{float(temp):.0f}℃'}　
   更新：{data.get('updated') or '—'}<br>本页只读；每 5 秒自动刷新（<span id="ago"></span>）</div>
</div>
<script>
const pts = {chart};
function draw(rows) {{
  const c = document.getElementById('c'), ctx = c.getContext('2d');
  ctx.clearRect(0,0,c.width,c.height);
  const soc = rows.map(r => r.soc).filter(v => v !== null);
  const out = rows.map(r => r.out_w).filter(v => v !== null);
  if (!soc.length) {{ ctx.fillStyle='#a0aec0'; ctx.font='14px sans-serif'; ctx.fillText('暂无历史数据',16,40); return; }}
  const n = soc.length, maxOut = Math.max(10, ...out), pad = 22;
  // 电量折线（0~100%）
  ctx.strokeStyle = '#2b6cb0'; ctx.lineWidth = 2; ctx.beginPath();
  soc.forEach((v,i) => {{
    const x = pad + i * (c.width - pad*2) / Math.max(1, n-1);
    const y = pad + (100 - v) * (c.height - pad*2) / 100;
    i ? ctx.lineTo(x,y) : ctx.moveTo(x,y);
  }});
  ctx.stroke();
  // 输出功率柱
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
let ago = 0;
setInterval(() => {{
  ago += 5;
  document.getElementById('ago').textContent = ago + ' 秒前刷新';
  fetch('api/status' + location.search).then(r => r.json()).then(d => {{
    if (d.series && d.series.points) draw(d.series.points);
  }}).catch(() => {{}});
}}, 5000);
</script></body></html>"""


def start_server(bus: StatusBus, cfg, log, base_dir: Path | None = None) -> ThreadingHTTPServer:
    port = int(cfg.get("web.port", 8765))
    token = str(cfg.get("web.token", "") or "")
    bind = str(cfg.get("web.bind", "0.0.0.0") or "0.0.0.0")

    class Handler(BaseHTTPRequestHandler):
        def _allowed(self) -> bool:
            if not token:
                return True
            query = self.path.split("?", 1)[1] if "?" in self.path else ""
            return f"t={token}" in query

        def _send(self, body: str, ctype: str = "text/html; charset=utf-8", code: int = 200) -> None:
            raw = body.encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:  # noqa: N802
            if not self._allowed():
                self._send("需要访问口令：请在网址后加 ?t=你的token", code=403)
                return
            path = self.path.split("?", 1)[0]
            if path in ("/", "/index.html"):
                series = None
                try:
                    import ecoflow_history

                    series = ecoflow_history.series(base_dir or Path.cwd(), cfg, hours=6, max_points=240)
                except Exception:
                    series = None
                self._send(render_page(bus.snapshot(), series))
            elif path == "/api/status":
                series = None
                try:
                    import ecoflow_history

                    series = ecoflow_history.series(base_dir or Path.cwd(), cfg, hours=6, max_points=240)
                except Exception:
                    series = None
                payload = bus.snapshot()
                payload["series"] = series
                self._send(json.dumps(payload, ensure_ascii=False), "application/json; charset=utf-8")
            else:
                self._send("not found", code=404)

        def log_message(self, *args) -> None:  # 静音
            pass

    server = ThreadingHTTPServer((bind, port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    log(f"局域网状态页已启动：http://<本机IP>:{port}/"
        + (f"?t={token}" if token else "") + "（只读，手机浏览器可直接打开）")
    return server
