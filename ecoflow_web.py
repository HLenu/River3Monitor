"""局域网只读状态页外观（重定向到 ecoflow.web.server）"""
import time
from pathlib import Path
from ecoflow.web.server import StatusBus, render_page, start_server

__all__ = ["StatusBus", "render_page", "start_server"]

if __name__ == "__main__":
    bus = StatusBus()
    server = start_server(bus, port=8765, base_dir=Path(__file__).resolve().parent)
    print("Web server running at http://127.0.0.1:8765/ (Press Ctrl+C to stop)")
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        server.shutdown()
