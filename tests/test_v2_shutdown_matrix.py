"""模拟供电、收包和倒计时，断言通过生产入口发出的关机命令。"""

from concurrent.futures import ThreadPoolExecutor
from threading import Event
from types import SimpleNamespace
from unittest.mock import Mock

import pytest

from ecoflow.models import GridState, Metrics
from ecoflow.service import monitor, safety
from ecoflow.sources.app_mqtt import MQTT_PUBLISH, AppMqttSource, MqttClient, _mqtt_str
from ecoflow.sources import base
from ecoflow.sources.base import TelemetrySample
from ecoflow.sources.ble import BleSource
from ecoflow.state_machine import MonitorMachine
from ecoflow.storage.config import Config


ONLINE = {"local_ac_line": 1, "soc": 80}
OFFLINE = {"local_ac_line": 0, "soc": 80}
LOW = {"local_ac_line": 0, "soc": 10}
RESTORED = {"local_ac_line": 1}  # 恢复和取消不依赖电量字段。


@pytest.fixture
def shutdown_commands(monkeypatch):
    command = Mock(return_value=Mock(returncode=0, stdout="", stderr=""))
    monkeypatch.setattr(safety.subprocess, "run", command)
    return command


class Clock:
    now = 1000.0

    def monotonic(self):
        return self.now

    def time(self):
        return 1700000000 + self.now


@pytest.fixture
def simulate(tmp_path, monkeypatch, shutdown_commands):
    config = tmp_path / "config.toml"
    config.write_text(
        '[ecoflow]\nsource = "app"\napp_email = "test@invalid"\napp_password = "test"\n'
        'device_sn = "SIM"\n[monitor]\npoll_seconds = 3\ndigest_hour = -1\n'
        'notify_device_offline_after = 2\n[heartbeat]\nenabled = false\n[safety]\nauto_shutdown = true\n',
        encoding="utf-8",
    )
    cfg = Config.load(config)
    clock = Clock()
    monkeypatch.setattr(monitor, "time", clock)
    monkeypatch.setattr(safety, "time", clock)
    source = Mock()
    notifier = Mock()
    monkeypatch.setattr(monitor, "AppMqttSource", Mock(return_value=source))
    monkeypatch.setattr(monitor, "PublicOpenApiSource", Mock(return_value=source))
    monkeypatch.setattr(base, "time", clock)
    monkeypatch.setattr(monitor, "NotificationDispatcher", Mock(return_value=notifier))

    def run(rows, *, cached_state=None, heartbeat=None, stop_during_read=False, source_mode="app", latest=None):
        cfg.data["ecoflow"]["source"] = source_mode
        if cached_state is not None:
            monitor.state.save_state(cfg, cached_state)
        if heartbeat is not None:
            cfg.data["heartbeat"]["enabled"] = True
            monkeypatch.setattr(monitor, "HeartbeatListener", Mock(return_value=heartbeat))
        service = monitor.MonitorService(cfg)
        snapshots = []
        inputs = iter(rows)

        def receive(**_):
            row = next(inputs)
            if stop_during_read and len(snapshots) == len(rows) - 1:
                service.stop()
            if row is None:
                return None
            if isinstance(row, TelemetrySample):
                return row
            data, ages = row if isinstance(row, tuple) else (row, {})
            sample = TelemetrySample(data, {key: clock.now - ages.get(key, 0) for key in data})
            source.read_sample.return_value = sample
            return sample

        source.peek_sample.side_effect = lambda **_: (
            TelemetrySample.polled(latest) if latest is not None else source.read_sample.return_value
        )

        def observe(snapshot):
            snapshots.append(snapshot)
            if len(snapshots) >= (len(rows) if heartbeat is None else (len(rows) - 1) * 3 + 1):
                service.stop()

        def advance(seconds):
            clock.now += seconds

        source.read_sample.side_effect = receive
        source.read.side_effect = lambda: next(inputs)
        service.add_observer(observe)
        monkeypatch.setattr(service._stop_event, "wait", advance)
        assert service.run_forever() == 0
        if source_mode == "app":
            assert source.stop.call_count == 1
        return service, snapshots, [call.args[0] for call in notifier.submit.call_args_list]

    return run


def commands(mock):
    return [call.args[0].split()[1] for call in mock.call_args_list]


@pytest.mark.parametrize(
    "rows, expected",
    [
        ([ONLINE, LOW, RESTORED, LOW, RESTORED], []),
        ([ONLINE, LOW, LOW, LOW], ["/s"]),
        ([LOW], []),
        ([LOW, LOW], ["/s"]),
        ([ONLINE, OFFLINE, OFFLINE, LOW, LOW], ["/s"]),
        ([ONLINE, OFFLINE, OFFLINE, LOW, OFFLINE, LOW], []),
        ([ONLINE, {**LOW, "soc": 10.01}, LOW], []),
        ([ONLINE, LOW, None, LOW, LOW], ["/s"]),
        ([ONLINE, LOW, {"soc": 10}, LOW], []),
        ([ONLINE, LOW, (LOW, {"local_ac_line": 3, "soc": 3}), LOW], ["/s"]),
        ([ONLINE, LOW, (LOW, {"local_ac_line": 3, "soc": 3})], []),
        ([ONLINE, (LOW, {"soc": 30.01}), (LOW, {"soc": 33.01})], []),
        ([ONLINE, (LOW, {"local_ac_line": 31}), (LOW, {"local_ac_line": 34})], []),
        ([ONLINE, (LOW, {"soc": -1}), (LOW, {"soc": -1})], []),
        ([ONLINE, {**LOW, "soc": float("nan")}, {**LOW, "soc": -1}], []),
        ([ONLINE, {"ac_in_w": 0, "soc": 10}, {"ac_in_w": 0, "soc": 10}], []),
        ([ONLINE, {"ac_in_vol": 0, "ac_in_w": 75, "soc": 10}] * 2, []),
        ([ONLINE, LOW, RESTORED, LOW], []),
        ([ONLINE, LOW, LOW, RESTORED, LOW], ["/s"]),
        ([ONLINE, LOW, LOW, RESTORED, RESTORED, LOW, LOW], ["/s", "/a", "/s"]),
        ([ONLINE, LOW, LOW, None, None, LOW, LOW], ["/s"]),
        ([ONLINE, LOW, ({"local_ac_line": 0, "soc": 10, "w": 9}, {"local_ac_line": 3, "soc": 3}),
          (LOW, {"soc": 6})], []),
        ([ONLINE, LOW, (LOW, {"soc": 3}), (LOW, {"local_ac_line": 3})], ["/s"]),
    ],
    ids=[
        "mains-bounce", "threshold-and-dedup", "startup-one", "startup-outage", "battery-falls",
        "soc-spike", "above-threshold", "loss-and-reconfirm", "missing-grid", "repeat-then-new",
        "duplicate-snapshot", "expired-soc", "expired-grid", "future-soc", "invalid-soc",
        "ambiguous-idle", "conflicting-ac", "online-veto-while-pending", "recovery-bounce",
        "recover-cancel-and-rearm", "disconnect-after-schedule", "irrelevant-packet-and-cached-soc",
        "split-grid-and-soc",
    ],
)
def test_supply_matrix(simulate, shutdown_commands, rows, expected):
    simulate(rows)
    assert commands(shutdown_commands) == expected


def test_auxiliary_heartbeat_silence_does_not_make_cached_data_fresh(simulate, shutdown_commands):
    hb = Mock()
    hb.observation.return_value = (False, 990.0)
    hb.status.return_value = False
    _, snapshots, _ = simulate([ONLINE, LOW, (LOW, {"local_ac_line": 3, "soc": 3})], heartbeat=hb)
    assert [s.fresh for s in snapshots] == [True, False, False, True, False, False, False]
    shutdown_commands.assert_not_called()


def test_heartbeat_recovers_while_device_source_is_disconnected(simulate, shutdown_commands):
    hb = Mock()
    hb.observation.side_effect = [(None, None)] * 9 + [(True, 1009), (True, 1010)] + [(True, 1010)] * 2
    hb.status.return_value = None
    simulate([ONLINE, LOW, LOW, None, None], heartbeat=hb)
    assert commands(shutdown_commands) == ["/s", "/a"]


def test_saved_grid_does_not_count_as_outage_confirmation(simulate, shutdown_commands):
    service, _, _ = simulate([LOW], cached_state={
        "grid_on": False, "sn": "SIM", "source": "app", "updated_ts": 1700000999,
    })
    assert service.machine.grid_on is False
    assert not service.machine.outage_confirmed
    shutdown_commands.assert_not_called()


def test_reconnect_without_an_intervening_failed_read_restarts_confirmation(simulate, shutdown_commands):
    new_connection = TelemetrySample(LOW, {"local_ac_line": 1006, "soc": 1006}, generation=1)
    simulate([ONLINE, LOW, new_connection])
    shutdown_commands.assert_not_called()


@pytest.mark.parametrize("latest", [ONLINE, OFFLINE, {}])
def test_newer_recovery_high_soc_or_disconnect_vetoes_at_execution(simulate, shutdown_commands, latest):
    simulate([ONLINE, LOW, LOW], latest=latest)
    shutdown_commands.assert_not_called()


def test_openapi_quota_polling_cannot_prove_device_freshness(simulate, shutdown_commands):
    _, snapshots, notices = simulate([ONLINE, LOW, LOW, LOW], source_mode="public")
    assert snapshots[-1].grid is False
    assert any(notice.kind == "outage" for notice in notices)
    shutdown_commands.assert_not_called()


def test_connectivity_failure_is_reported_once_and_recovers(simulate):
    service, snapshots, notices = simulate([ONLINE, None, {}, None, ONLINE, None, None])
    assert [n.kind for n in notices].count("device_offline") == 2
    assert snapshots[4].grid is True
    assert service.machine.offline_streak == 2


def test_stop_while_source_read_is_in_flight(simulate, shutdown_commands):
    simulate([ONLINE, LOW, LOW], stop_during_read=True)
    shutdown_commands.assert_not_called()


def test_schedule_and_cancel_failures_retry_on_fresh_evidence(simulate, shutdown_commands):
    error = Mock(returncode=1, stdout="", stderr="test failure")
    ok = Mock(returncode=0, stdout="", stderr="")
    shutdown_commands.side_effect = [error, ok, error, ok]
    _, _, notices = simulate([ONLINE, LOW, LOW, LOW, RESTORED, RESTORED, RESTORED])
    assert commands(shutdown_commands) == ["/s", "/s", "/a", "/a"]
    assert sum("失败" in n.title for n in notices if n.kind == "shutdown") == 2


def test_manual_cancel_waits_for_schedule_and_same_outage_stays_latched(shutdown_commands):
    executing = Event()
    release = Event()
    cancelling = Event()

    def run(command, **_):
        if command.startswith("shutdown /s"):
            executing.set()
            assert release.wait(2)
        return Mock(returncode=0, stdout="", stderr="")

    def cancel():
        cancelling.set()
        return safety.cancel_shutdown()

    shutdown_commands.side_effect = run
    guard = safety.SafetyGuard({"safety.auto_shutdown": True, "monitor.confirm_samples": 1})
    sample = Metrics(ac_line=False, soc=10)
    with ThreadPoolExecutor(3) as pool:
        pending = pool.submit(guard.check, sample, False)
        assert executing.wait(2)
        concurrent_check = pool.submit(guard.check, sample, False)
        abort = pool.submit(cancel)
        assert cancelling.wait(2)
        assert commands(shutdown_commands) == ["/s"]
        release.set()
        assert pending.result(timeout=2).kind == "shutdown"
        assert concurrent_check.result(timeout=2) is None
        assert abort.result(timeout=2) == 0
    assert guard.check(sample, False) is None
    assert commands(shutdown_commands) == ["/s", "/a"]


@pytest.mark.parametrize("config", [{"safety.dry_run": True}, {"safety.auto_shutdown": False}])
def test_disabled_guard_and_configured_dry_run_never_spawn_process(config, shutdown_commands):
    guard = safety.SafetyGuard({"safety.auto_shutdown": True, "monitor.confirm_samples": 1, **config})
    guard.check(Metrics(ac_line=False, soc=10), False)
    guard.check(Metrics(ac_line=True), True)
    shutdown_commands.assert_not_called()


def test_windows_command_holds_the_same_file_lock_for_schedule_and_cli_cancel(
    tmp_path, monkeypatch, shutdown_commands,
):
    import sys

    cfg = Config({
        "safety": {"auto_shutdown": True},
        "monitor": {"confirm_samples": 1},
    }, tmp_path)
    lock = Mock()
    monkeypatch.setattr(safety, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setitem(sys.modules, "msvcrt", SimpleNamespace(locking=lock, LK_NBLCK=1, LK_UNLCK=2))

    def run(_command, **_):
        assert lock.call_args.args[1:] == (1, 1)
        return Mock(returncode=0, stdout="", stderr="")

    shutdown_commands.side_effect = run
    guard = safety.SafetyGuard(cfg)
    assert guard.check(Metrics(ac_line=False, soc=10), False)
    assert safety.cancel_shutdown(cfg=cfg) == 0
    assert commands(shutdown_commands) == ["/s", "/a"]
    assert [call.args[1] for call in lock.call_args_list] == [1, 2, 1, 2]
    assert (tmp_path / "state" / "monitor_state.json.shutdown.lock").is_file()


def test_automatic_abort_does_not_run_after_owned_countdown_expires(monkeypatch, shutdown_commands):
    clock = Clock()
    monkeypatch.setattr(safety, "time", clock)
    guard = safety.SafetyGuard({"safety.auto_shutdown": True, "monitor.confirm_samples": 1, "safety.grace_seconds": 10})
    guard.check(Metrics(ac_line=False, soc=10), False)
    clock.now += 11
    guard.check(Metrics(ac_line=True), True)
    assert commands(shutdown_commands) == ["/s"]
    assert not guard.triggered


def test_mqtt_retained_and_previous_connection_telemetry_is_rejected():
    source = AppMqttSource("", "", "", "")
    mqtt = source.mqtt = MqttClient("", on_message=source._on_message)
    mqtt.connected = True
    publish = _mqtt_str(source.topic_property) + b'{"quotaMap":{"soc":10,"ac_in_vol":0}}'
    mqtt._dispatch(MQTT_PUBLISH, 1, publish)
    assert source.read_sample(wait=0) is None

    mqtt._dispatch(MQTT_PUBLISH, 0, publish)
    assert source.read_sample(wait=0, live_only=True).data["soc"] == 10
    cached = _mqtt_str(source.topic_get_reply()) + b'{"quotaMap":{"soc":1}}'
    mqtt._dispatch(MQTT_PUBLISH, 0, cached)
    assert source.read_sample(wait=0).data["soc"] == 1
    assert source.read_sample(wait=0, live_only=True).data["soc"] == 10
    mqtt.connection_id += 1
    assert source.read_sample(wait=0) is None
    mqtt._dispatch(MQTT_PUBLISH, 0, _mqtt_str(source.topic_property) + b'{"quotaMap":{"ac_in_vol":220}}')
    assert source.read_sample(wait=0).data == {"ac_in_vol": 220}


def test_ble_partial_snapshot_keeps_original_field_times(monkeypatch):
    from ecoflow.sources import ble

    source = BleSource("", "", "test")
    clock = Clock()
    monkeypatch.setattr(ble, "time", clock)

    async def receive(_device, stop_event, callback):
        callback(TelemetrySample(LOW, {"local_ac_line": 999, "soc": 969}))
        stop_event.set()

    monkeypatch.setattr(ble.River3Ble, "run_forever", receive)
    source._run()
    assert source.read() == {"local_ac_line": 0}
    assert source.read_sample().received_at["soc"] == 969


def test_machine_startup_outage_summary_and_hysteresis():
    machine = MonitorMachine(confirm_samples=2, low_battery_thresholds=[10], repeat_outage_minutes=1)
    low = Metrics(ac_line=False, soc=10)
    assert machine.feed(low, -1) == []
    assert machine.grid_on is GridState.UNKNOWN
    assert [n.kind for n in machine.feed(low, 0)] == ["outage", "low_battery"]
    assert machine.feed(Metrics(ac_line=False, soc=12), 10) == []
    assert machine.feed(low, 20) == []
    assert machine.feed(Metrics(ac_line=False, soc=13), 30) == []
    assert [n.kind for n in machine.feed(low, 40)] == ["low_battery"]
    assert [n.kind for n in machine.feed(low, 60)] == ["outage"]
    assert machine.feed(Metrics(ac_line=True), 70) == []
    recovery = machine.feed(Metrics(ac_line=True), 80)
    assert recovery[0].kind == "recovery"
    assert "停电时长" in recovery[0].body
    assert machine.low_reminder_level is None


@pytest.mark.parametrize("settings", [
    {"safety.cancel_on_power_restored": False},
    {"safety.command": "custom-shutdown {seconds}"},
])
def test_active_countdown_without_auto_cancel_is_not_rescheduled(settings, shutdown_commands):
    guard = safety.SafetyGuard({"safety.auto_shutdown": True, "monitor.confirm_samples": 1, **settings})
    assert guard.check(Metrics(ac_line=False, soc=10), False)
    assert guard.check(Metrics(ac_line=True), True) is None
    assert guard.check(Metrics(ac_line=False, soc=10), False) is None
    shutdown_commands.assert_called_once()


def test_custom_shutdown_and_cancellation_use_configured_commands(shutdown_commands):
    cfg = {"safety.auto_shutdown": True, "monitor.confirm_samples": 1,
           "safety.command": "custom-shutdown {seconds}", "safety.cancel_command": "custom-cancel"}
    guard = safety.SafetyGuard(cfg)
    assert guard.check(Metrics(ac_line=False, soc=10), False)
    assert guard.check(Metrics(ac_line=True), True)
    assert [call.args[0] for call in shutdown_commands.call_args_list] == ["custom-shutdown 60", "custom-cancel"]
