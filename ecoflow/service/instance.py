"""One monitor per configuration, independent of the entry point."""
from __future__ import annotations

import errno
import json
import os
from contextlib import contextmanager
from pathlib import Path

from ecoflow.storage.config import Config, atomic_write_text


@contextmanager
def monitor_instance(config_path: Path):
    path = config_path.resolve().with_suffix(config_path.suffix + ".monitor.lock")
    with path.open("a+b") as handle:
        handle.seek(0)
        if os.name == "nt":
            import msvcrt
            acquire = lambda: msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            release = lambda: msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl
            acquire = lambda: fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            release = lambda: fcntl.flock(handle, fcntl.LOCK_UN)
        try:
            acquire()
        except OSError as exc:
            if exc.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK):
                raise
            yield False
            return
        try:
            yield True
        finally:
            handle.seek(0)
            release()


def instance_active(config_path: Path) -> bool:
    with monitor_instance(config_path) as acquired:
        return not acquired


def config_revision(path: Path) -> tuple[int, int]:
    stat = path.stat()
    return stat.st_mtime_ns, stat.st_size


def _applied_path(path: Path) -> Path:
    return path.resolve().with_suffix(path.suffix + ".safety-applied.json")


def clear_applied(path: Path) -> None:
    _applied_path(path).unlink(missing_ok=True)


def publish_applied(cfg: Config, error: str = "") -> None:
    if cfg.revision is not None:
        atomic_write_text(_applied_path(cfg.config_path), json.dumps({
            "revision": cfg.revision, "error": error,
        }, ensure_ascii=False))


def applied_safety(path: Path, revision: tuple[int, int]) -> str | None:
    """None = not acknowledged; empty string = applied; otherwise application error."""
    try:
        record = json.loads(_applied_path(path).read_text(encoding="utf-8"))
        if record["revision"] == list(revision):
            return str(record["error"])
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return None
