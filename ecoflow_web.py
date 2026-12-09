"""局域网只读状态页外观（重定向到 ecoflow.web.server）"""
import time
from pathlib import Path
from ecoflow.storage.config import Config
from ecoflow.web.server import StatusBus, render_page, start_server

__all__ = ["StatusBus", "render_page", "start_server"]

if __name__ == "__main__":
    cfg = Config.load(Path(__file__).resolve().parent / "config.toml")
    bus = StatusBus(cfg)
    server = start_server(bus, cfg, log_fn=lambda message, level: print(message), base_dir=cfg.base_dir)
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        server.shutdown()
        server.server_close()
