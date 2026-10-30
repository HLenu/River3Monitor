"""历史数据模块外观（重定向到 ecoflow.storage.history）"""
from pathlib import Path
from ecoflow.storage.history import (
    CSV_HEADER,
    append_sample,
    cleanup,
    digest_text,
    history_path,
    load_rows,
    series,
    summarize,
)

__all__ = [
    "CSV_HEADER",
    "history_path",
    "append_sample",
    "load_rows",
    "series",
    "summarize",
    "digest_text",
    "cleanup",
]

if __name__ == "__main__":
    base = Path(__file__).resolve().parent
    print(digest_text(base))
