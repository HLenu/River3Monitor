"""P1-1/2/4: actual process lock, running monitor config reload and owned shutdown lease."""
from multiprocessing import get_context
from pathlib import Path
from threading import Thread
import time
from unittest.mock import Mock, patch

import pytest

from ecoflow.models import Metrics
from ecoflow.service import monitor, safety
from ecoflow.service.instance import applied_safety, config_revision, instance_active, monitor_instance
from ecoflow.storage.config import Config, atomic_write_text


@pytest.fixture(autouse=True)
def shutdown_commands(monkeypatch):
    run = Mock(return_value=Mock(returncode=0, stdout="", stderr=""))
    monkeypatch.setattr(safety.subprocess, "run", run)
    return run


def _hold_instance(path, ready, release):
    with monitor_instance(Path(path)) as acquired:
        if acquired:
            ready.set()
            release.wait(30)


def _write_config(path, *, enabled=True, dry=False, threshold=10, cancel="old-cancel"):
    atomic_write_text(path,
        '[ecoflow]\nsource = "local"\n'
        '[monitor]\npoll_seconds = 300\nconfirm_samples = 1\ndigest_hour = -1\n'
        '[safety]\nauto_shutdown = ' + str(enabled).lower() + '\n'
        'dry_run = ' + str(dry).lower() + '\n'
        f'shutdown_at_soc = {threshold}\n'
        'grace_seconds = 120\ncancel_on_power_restored = false\n'
        'command = "old-shutdown {seconds}"\n'
        f'cancel_command = "{cancel}"\n')


def _wait_for(predicate, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.025)
    assert predicate(), "timed out waiting for monitor state"


def test_second_instance_refused_cross_process_and_gui_attaches(tmp_path, monkeypatch):
    monkeypatch.setenv("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    from app.core.context import AppContext

    app = QApplication.instance() or QApplication([])
    config = tmp_path / "config.toml"
    _write_config(config)
    mp = get_context("spawn")
    ready, release = mp.Event(), mp.Event()
    owner = mp.Process(target=_hold_instance, args=(str(config), ready, release))
    owner.start()
    try:
        assert ready.wait(15)
        assert instance_active(config)
        service = monitor.MonitorService(Config.load(config))
        with patch.object(service, "_run") as run:
            assert service.run_forever() == 1
            run.assert_not_called()
        ctx = AppContext(config_path=config)
        try:
            with patch.object(ctx.monitor_thread, "start") as start:
                ctx.start_monitor()
                start.assert_not_called()
            assert ctx.status.background_active
        finally:
            ctx._poll_timer.stop()
            ctx.deleteLater()
            app.processEvents()
    finally:
        release.set()
        owner.join(10)
        if owner.is_alive():
            owner.terminate()
            owner.join()
    assert owner.exitcode == 0
    assert not instance_active(config)
    service = monitor.MonitorService(Config.load(config))
    with patch.object(service, "_run", return_value=0) as run:
        assert service.run_forever() == 0
        run.assert_called_once()


@pytest.mark.parametrize("enabled,dry", [(False, False), (True, True)])
def test_running_monitor_reads_new_config_and_cancels_old_lease(
    tmp_path, monkeypatch, shutdown_commands, enabled, dry,
):
    config = tmp_path / "config.toml"
    _write_config(config)
    original = safety.SafetyGuard(Config.load(config))
    assert original.check(Metrics(ac_line=False, soc=5), False)
    assert shutdown_commands.call_args.args[0] == "old-shutdown 120"
    monkeypatch.setattr(monitor, "local_power_status", lambda: {"available": True})
    monkeypatch.setattr(monitor, "local_source_read", lambda: {"local_ac_line": 0, "soc": 5})
    monkeypatch.setattr(monitor, "Pusher", Mock())
    monkeypatch.setattr(monitor, "NotificationDispatcher", Mock())
    service = monitor.MonitorService(Config.load(config))
    results = []
    worker = Thread(target=lambda: results.append(service.run_forever()), daemon=True)
    worker.start()
    try:
        old_revision = config_revision(config)
        _wait_for(lambda: applied_safety(config, old_revision) == "" and service.current_snapshot is not None)
        assert service.guard.triggered
        _write_config(config, enabled=enabled, dry=dry, threshold=17, cancel="new-cancel")
        revision = config_revision(config)
        assert revision != old_revision
        _wait_for(lambda: applied_safety(config, revision) == "")
        assert service.guard.threshold == 17
        assert service.guard.enabled is enabled
        assert service.guard.dry_run is dry
        assert [call.args[0] for call in shutdown_commands.call_args_list] == ["old-shutdown 120", "old-cancel"]
        assert shutdown_commands.call_args.kwargs["shell"] is True
        assert safety._load_lease(service.cfg) is None
    finally:
        service.stop()
        worker.join(10)
    assert not worker.is_alive()
    assert results == [0]


@pytest.mark.parametrize("enabled,dry", [(False, False), (True, True)])
def test_restart_disarmed_without_lease_never_aborts(tmp_path, shutdown_commands, enabled, dry):
    config = tmp_path / "config.toml"
    _write_config(config, enabled=enabled, dry=dry)
    guard = safety.SafetyGuard(Config.load(config))
    assert not guard.apply_error
    guard.check(Metrics(ac_line=True), True)
    shutdown_commands.assert_not_called()


def test_restart_uses_recorded_cancel_command_and_preserves_new_command(tmp_path, shutdown_commands):
    config = tmp_path / "config.toml"
    _write_config(config)
    cfg = Config.load(config)
    assert safety.SafetyGuard(cfg).check(Metrics(ac_line=False, soc=5), False)
    _write_config(config, cancel="new-cancel")
    cfg = Config.load(config)
    cfg.data["safety"]["cancel_on_power_restored"] = True
    guard = safety.SafetyGuard(cfg)
    assert guard.triggered
    assert guard.check(Metrics(ac_line=True), True)
    assert guard.check(Metrics(ac_line=False, soc=5), False)
    assert guard.check(Metrics(ac_line=True), True)
    assert [call.args[0] for call in shutdown_commands.call_args_list] == [
        "old-shutdown 120", "old-cancel", "old-shutdown 120", "new-cancel",
    ]


@pytest.mark.parametrize("stderr,expected", [("denied", "denied"), ("", "退出码 1")])
def test_failed_abort_keeps_lease_and_reports_error(tmp_path, shutdown_commands, stderr, expected):
    config = tmp_path / "config.toml"
    _write_config(config)
    assert safety.SafetyGuard(Config.load(config)).check(Metrics(ac_line=False, soc=5), False)
    _write_config(config, enabled=False)
    shutdown_commands.return_value = Mock(returncode=1, stdout="", stderr=stderr)
    guard = safety.SafetyGuard(Config.load(config))
    assert guard.apply_error == expected
    assert safety._load_lease(guard.cfg) is not None
    shutdown_commands.return_value = Mock(returncode=0, stdout="", stderr="")
    assert guard.reconcile_config() == ""
    assert safety._load_lease(guard.cfg) is None


def test_removed_lease_is_not_used_to_abort_unrelated_shutdown(tmp_path, shutdown_commands):
    config = tmp_path / "config.toml"
    _write_config(config)
    cfg = Config.load(config)
    cfg.data["safety"]["cancel_on_power_restored"] = True
    guard = safety.SafetyGuard(cfg)
    assert guard.check(Metrics(ac_line=False, soc=5), False)
    safety._clear_lease(cfg)
    assert guard.check(Metrics(ac_line=True), True) is None
    assert shutdown_commands.call_count == 1
