#!/usr/bin/env python3
"""Cross-language Python V2 <-> Rust V3 differential verification oracle.

Note:
    The V2 Python package (`ecoflow/`) has been archived to the `v2.2.0` tag
    (and `fix/v2.2.0-shutdown-safety` branch) after V3 merged into `main`.
    To run this oracle against V2, check out `v2.2.0` into a separate worktree
    and expose it via `PYTHONPATH` (e.g. `PYTHONPATH=/path/to/v2.2.0 py -3 rust/tools/diff_v2_v3.py`).

Usage:
    py -3 rust/tools/diff_v2_v3.py [--river3-bin rust/target/release/river3.exe]
    python rust/tools/diff_v2_v3.py [--river3-bin rust/target/release/river3]

Suites:
    1. Grid rules & stateful replay differential (48 edge-case scenarios)
    2. Wire protocol & MQTT fixture differential (examples/mqtt.frames)
    3. Windows DPAPI bidirectional cross-interop (win32 only)
    4. V2 config migration + CSV history import summary parity
"""

from __future__ import annotations

import argparse
import csv
import json
import math
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

try:
    import tomllib
except ModuleNotFoundError:  # pragma: no cover
    import tomli as tomllib  # type: ignore


REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from ecoflow.models import GridState, Metrics  # noqa: E402
from ecoflow.rules import extract_metrics, grid_observation  # noqa: E402
from ecoflow.sources.proto import ProtoDecoder, decode_river3_payload  # noqa: E402
from ecoflow.state_machine import MonitorMachine  # noqa: E402
from ecoflow.storage import config as v2_config  # noqa: E402
from ecoflow.storage import history as v2_history  # noqa: E402
from ecoflow.storage import secrets as v2_secrets  # noqa: E402


MAX_AGE_MS = 30_000


def resolve_river3_bin(explicit: str | None) -> Path:
    if explicit:
        path = Path(explicit)
        if not path.is_absolute():
            path = (Path.cwd() / path).resolve()
        if not path.is_file():
            raise FileNotFoundError(f"river3 binary not found: {path}")
        return path

    exe_name = "river3.exe" if sys.platform == "win32" else "river3"
    candidates = [
        REPO_ROOT / "rust" / "target" / "release" / exe_name,
        REPO_ROOT / "rust" / "target" / "debug" / exe_name,
    ]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    on_path = shutil.which(exe_name)
    if on_path:
        return Path(on_path)
    raise FileNotFoundError(
        "Could not locate river3 binary. Build it first or pass --river3-bin."
    )


def run_river3(
    river3_bin: Path,
    args: list[str],
    *,
    stdin_text: str | None = None,
    cwd: Path | None = None,
) -> str:
    proc = subprocess.run(
        [str(river3_bin), *args],
        input=stdin_text,
        text=True,
        capture_output=True,
        cwd=str(cwd or REPO_ROOT),
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"river3 {' '.join(args)} failed (exit {proc.returncode}):\n"
            f"stdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc.stdout


def parse_ndjson(stdout: str) -> list[dict[str, Any]]:
    rows = []
    for line in stdout.splitlines():
        line = line.strip()
        if line:
            rows.append(json.loads(line))
    return rows


def num_close(a: Any, b: Any, tol: float = 1e-6) -> bool:
    if a is None and b is None:
        return True
    if a is None or b is None:
        return False
    return math.isclose(float(a), float(b), rel_tol=tol, abs_tol=tol)


# ---------------------------------------------------------------------------
# Suite 1: Grid Rules & Replay Differential
# ---------------------------------------------------------------------------

@dataclass
class ReplayStep:
    now_ms: int
    source: str = "ble"
    generation: int = 1
    hb_online: int = 0
    ac_line: tuple[int, int] | None = None
    voltage: tuple[float, int] | None = None
    ac_power: tuple[float, int] | None = None
    total_power: tuple[float, int] | None = None
    solar: tuple[float, int] | None = None
    charge: tuple[int, int] | None = None
    soc: tuple[float, int] | None = None
    ceiling: tuple[float, int] | None = None
    output: tuple[float, int] | None = None
    plug_zero: tuple[int, int] | None = None

    def to_csv_line(self) -> str:
        def fmt(pair: tuple[Any, int] | None) -> str:
            if pair is None:
                return ""
            val, ts = pair
            return f"{val}@{ts}"

        cols = [
            str(self.now_ms),
            self.source,
            str(self.generation),
            str(self.hb_online),
            fmt(self.ac_line),
            fmt(self.voltage),
            fmt(self.ac_power),
            fmt(self.total_power),
            fmt(self.solar),
            fmt(self.charge),
            fmt(self.soc),
            fmt(self.ceiling),
            fmt(self.output),
            fmt(self.plug_zero),
        ]
        return ",".join(cols)


def eval_v2_trace(steps: list[ReplayStep]) -> list[dict[str, Any]]:
    """Evaluates a ReplayStep sequence using V2 extract_metrics, grid_observation & MonitorMachine."""
    machine = MonitorMachine(
        confirm_samples=2,
        grid_rule="auto",
        ac_vol_threshold=100.0,
        ac_power_threshold=5.0,
    )
    watermarks: dict[str, int] = {}
    current_channel: tuple[str, int] | None = None
    outputs: list[dict[str, Any]] = []

    source_wire = {
        "ble": "ble",
        "app": "cloud",
        "public": "cloud",
        "local": "local",
        "heartbeat": "local",
    }

    for step in steps:
        ch = (step.source, step.generation)
        if current_channel != ch:
            machine.reset_evidence()
            current_channel = ch

        raw: dict[str, Any] = {}
        field_times_ms: dict[str, int] = {}

        def add(key: str, pair: tuple[Any, int] | None, *, require_true: bool = False, zero_value: int | None = None) -> None:
            if pair is None:
                return
            val, at_ms = pair
            if at_ms > step.now_ms or (step.now_ms - at_ms) > MAX_AGE_MS:
                return
            if require_true and not val:
                return
            stored = zero_value if zero_value is not None else val
            raw[key] = stored
            field_times_ms[key] = at_ms

        add("local_ac_line", step.ac_line)
        add("ac_in_vol", step.voltage)
        add("ac_in_w", step.ac_power)
        add("in_sum_w", step.total_power)
        add("pv_in_w", step.solar)
        add("bms_chg_dsg_state", step.charge)
        add("soc", step.soc)
        add("max_chg_soc", step.ceiling)
        add("pow_out_sum_w", step.output)
        if step.plug_zero is not None:
            add("plug_in_info_ac_charger_flag", step.plug_zero, require_true=True, zero_value=0)

        metrics = extract_metrics(raw)
        field_times_s = {k: v / 1000.0 for k, v in field_times_ms.items()}
        observed, grid_fields = grid_observation(
            metrics, "auto", 100.0, 5.0, field_times=field_times_s
        )

        watermark = watermarks.get(step.source)
        latest = max(field_times_ms.values(), default=None)
        fresh = latest is not None and (watermark is None or latest > watermark)

        grid_times_ms = [
            field_times_ms[metrics.used_keys.get(field, field)]
            for field in grid_fields
            if metrics.used_keys.get(field, field) in field_times_ms
        ]
        grid_at = max(grid_times_ms, default=None)
        grid_fresh = grid_at is not None and (watermark is None or grid_at > watermark)

        soc_key = metrics.used_keys.get("soc")
        soc_at = field_times_ms.get(soc_key) if soc_key else None
        soc_fresh = soc_at is not None and (watermark is None or soc_at > watermark)

        if fresh and latest is not None:
            watermarks[step.source] = latest

        hb = bool(step.hb_online)
        if hb and step.source != "heartbeat":
            machine.reset_evidence()
            grid_fresh = False
            observed = True

        machine.feed(
            metrics,
            step.now_ms / 1000.0,
            fresh=fresh,
            grid_fresh=grid_fresh,
            soc_fresh=soc_fresh,
            mono=step.now_ms / 1000.0,
        )

        if observed is GridState.UNKNOWN:
            grid_str = "unknown"
        elif machine.grid_on is True:
            grid_str = "online"
        elif machine.grid_on is False:
            grid_str = "offline"
        else:
            grid_str = "unknown"

        outputs.append(
            {
                "source": source_wire[step.source],
                "grid": grid_str,
                "fresh": fresh,
                "soc": metrics.soc,
                "out_w": metrics.out_w,
                "in_w": metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w,
            }
        )
    return outputs


def build_suite1_scenarios() -> list[tuple[str, list[ReplayStep], str | None]]:
    """Returns 45+ replay scenarios: (name, steps, optional_expected_final_grid)."""
    def confirm2(base: dict[str, Any], source: str = "ble") -> list[ReplayStep]:
        s1 = dict(base)
        s2 = dict(base)
        return [
            ReplayStep(now_ms=1000, source=source, **{k: (v, 1000) for k, v in s1.items()}),
            ReplayStep(now_ms=2000, source=source, **{k: (v, 2000) for k, v in s2.items()}),
        ]

    scenarios: list[tuple[str, list[ReplayStep], str | None]] = [
        ("01_ac_line_online_cold_start", [ReplayStep(1000, ac_line=(1, 1000), soc=(90, 1000))], "online"),
        ("02_ac_line_offline_cold_start_debounce", confirm2({"ac_line": 0, "soc": 80}, source="local"), "offline"),
        ("03_ac_line_overrides_zero_voltage", [ReplayStep(1000, ac_line=(1, 1000), voltage=(0.0, 1000))], "online"),
        ("04_auto_voltage_online", [ReplayStep(1000, voltage=(224.3, 1000))], "online"),
        ("05_auto_voltage_offline_debounce", confirm2({"voltage": 0.0}), "offline"),
        ("06_auto_voltage_boundary_below_100", confirm2({"voltage": 99.9}), "offline"),
        ("07_auto_voltage_boundary_at_100", [ReplayStep(1000, voltage=(100.0, 1000))], "online"),
        ("08_auto_voltage_low_conflict_ac_power", confirm2({"voltage": 0.0, "ac_power": 30.0}), "unknown"),
        ("09_auto_voltage_low_conflict_charging", confirm2({"voltage": 0.0, "charge": 2}), "unknown"),
        ("10_auto_voltage_low_non_conflict_total_power", confirm2({"voltage": 0.0, "total_power": 30.0}), "offline"),
        ("11_auto_voltage_high_power_zero_discharging", confirm2({"voltage": 220.0, "ac_power": 0.0, "charge": 1}), "offline"),
        ("12_auto_voltage_high_power_zero_discharging_above_ceiling", [ReplayStep(1000, voltage=(220.0, 1000), ac_power=(0.0, 1000), charge=(1, 1000), soc=(95.0, 1000), ceiling=(80.0, 1000))], "online"),
        ("13_auto_voltage_high_conflict_plug_zero", confirm2({"voltage": 220.0, "plug_zero": 1}), "unknown"),
        ("14_auto_power_dedicated_online", [ReplayStep(1000, ac_power=(25.0, 1000))], "online"),
        ("15_auto_power_boundary_5_0_discharging", confirm2({"ac_power": 5.0, "charge": 1}), "offline"),
        ("16_auto_power_boundary_5_1_online", [ReplayStep(1000, ac_power=(5.1, 1000), charge=(1, 1000))], "online"),
        ("17_auto_power_zero_discharging_offline", confirm2({"ac_power": 0.0, "charge": 1}), "offline"),
        ("18_auto_power_zero_charging_unknown", confirm2({"ac_power": 0.0, "charge": 2}), "unknown"),
        ("19_auto_power_zero_idle_mid_soc_unknown", confirm2({"ac_power": 0.0, "charge": 0, "soc": 50.0}), "unknown"),
        ("20_auto_power_zero_idle_near_full_98_online", [ReplayStep(1000, ac_power=(0.0, 1000), charge=(0, 1000), soc=(98.0, 1000))], "online"),
        ("21_auto_power_zero_output_discharging_hint", confirm2({"ac_power": 0.0, "output": 50.0}), "offline"),
        ("22_auto_power_zero_output_charging_unknown", confirm2({"ac_power": 0.0, "charge": 2, "output": 50.0}), "unknown"),
        ("23_auto_solar_subtraction_offline", confirm2({"total_power": 100.0, "solar": 100.0, "charge": 1}), "offline"),
        ("24_auto_solar_subtraction_online", [ReplayStep(1000, total_power=(120.0, 1000), solar=(80.0, 1000), charge=(2, 1000))], "online"),
        ("25_auto_solar_not_subtracted_from_dedicated_ac", [ReplayStep(1000, ac_power=(100.0, 1000), solar=(100.0, 1000))], "online"),
        ("26_auto_ceiling_exception_95_vs_80", confirm2({"ac_power": 0.0, "charge": 1, "soc": 95.0, "ceiling": 80.0}), "unknown"),
        ("27_auto_ceiling_boundary_81_vs_80_offline", confirm2({"ac_power": 0.0, "charge": 1, "soc": 81.0, "ceiling": 80.0}), "offline"),
        ("28_auto_ceiling_boundary_81_5_vs_80_unknown", confirm2({"ac_power": 0.0, "charge": 1, "soc": 81.5, "ceiling": 80.0}), "unknown"),
        ("29_auto_plug_zero_alone_offline", confirm2({"plug_zero": 1}), "offline"),
        ("30_auto_plug_zero_conflict_ac_power", confirm2({"plug_zero": 1, "ac_power": 30.0}), "unknown"),
        ("31_auto_plug_zero_conflict_charging", confirm2({"plug_zero": 1, "charge": 2}), "unknown"),
        ("32_auto_plug_zero_conflict_total_power", confirm2({"plug_zero": 1, "total_power": 30.0}), "unknown"),
        ("33_auto_plug_zero_zero_ac_and_idle_offline", confirm2({"plug_zero": 1, "ac_power": 0.0, "charge": 0}), "offline"),
        ("33b_auto_plug_zero_zero_ac_and_charging_conflict", confirm2({"plug_zero": 1, "ac_power": 0.0, "charge": 2}), "unknown"),
        ("34_auto_plug_zero_freshest_tiebreak", [
            ReplayStep(1000, voltage=(0.0, 1000), plug_zero=(1, 1000)),
            ReplayStep(2000, voltage=(0.0, 1000), plug_zero=(1, 2000)),
        ], "offline"),
        ("35_auto_charge_only_idle_online", [ReplayStep(1000, charge=(0, 1000))], "online"),
        ("36_auto_charge_only_charging_online", [ReplayStep(1000, charge=(2, 1000))], "online"),
        ("37_auto_charge_only_discharging_offline", confirm2({"charge": 1}), "offline"),
        ("38_cold_start_single_offline_stays_unknown", [ReplayStep(1000, ac_line=(0, 1000))], "unknown"),
        ("39_unknown_resets_pending_debounce", [
            ReplayStep(1000, ac_line=(0, 1000)),
            ReplayStep(2000, voltage=(0.0, 2000), ac_power=(30.0, 2000)),
            ReplayStep(3000, ac_line=(0, 3000)),
        ], "unknown"),
        ("40_flapping_resets_pending_debounce", [
            ReplayStep(1000, ac_line=(0, 1000)),
            ReplayStep(2000, ac_line=(1, 2000)),
            ReplayStep(3000, ac_line=(0, 3000)),
        ], "online"),
        ("41_duplicate_timestamp_no_debounce", [
            ReplayStep(1000, ac_line=(0, 1000), soc=(50.0, 1000)),
            ReplayStep(2000, ac_line=(0, 1000), soc=(50.0, 1000)),
            ReplayStep(3000, ac_line=(0, 1000), soc=(50.0, 1000)),
        ], "unknown"),
        ("42_stale_expiry_exact_30000ms_vs_30001ms", [
            ReplayStep(1000, ac_line=(1, 1000), soc=(80.0, 1000)),
            ReplayStep(31000, ac_line=(1, 1000), soc=(80.0, 1000)),
            ReplayStep(31001, ac_line=(1, 1000), soc=(80.0, 1000)),
        ], "unknown"),
        ("43_stale_partial_field_fallback", [
            ReplayStep(1000, voltage=(0.0, 1000), ac_power=(40.0, 1000)),
            ReplayStep(32000, voltage=(0.0, 1000), ac_power=(40.0, 32000)),
        ], "online"),
        ("44_generation_bump_resets_evidence", [
            ReplayStep(1000, source="app", generation=1, ac_line=(0, 1000)),
            ReplayStep(2000, source="app", generation=2, ac_line=(0, 2000)),
        ], "unknown"),
        ("45_heartbeat_veto_prevents_outage_confirmation", [
            ReplayStep(1000, source="ble", ac_line=(1, 1000), soc=(90.0, 1000)),
            ReplayStep(2000, source="ble", hb_online=0, ac_line=(0, 2000), soc=(89.0, 2000)),
            ReplayStep(3000, source="ble", hb_online=1, ac_line=(0, 3000), soc=(89.0, 3000)),
            ReplayStep(4000, source="ble", hb_online=0, ac_line=(0, 4000), soc=(88.0, 4000)),
        ], "online"),
        ("46_heartbeat_veto_then_recovery_outage_csv", [
            ReplayStep(1000, source="ble", hb_online=0, ac_line=(1, 1000), soc=(95.0, 1000)),
            ReplayStep(2000, source="ble", hb_online=0, ac_line=(0, 2000), soc=(9.0, 2000)),
            ReplayStep(3000, source="ble", hb_online=0, ac_line=(0, 2000), soc=(9.0, 2000)),
            ReplayStep(4000, source="ble", hb_online=0, ac_line=(0, 4000), soc=(8.0, 4000)),
            ReplayStep(5000, source="ble", hb_online=1, ac_line=(0, 4000), soc=(8.0, 4000)),
            ReplayStep(6000, source="ble", hb_online=0, ac_line=(1, 6000), soc=(8.0, 6000)),
            ReplayStep(7000, source="ble", hb_online=0, ac_line=(1, 7000), soc=(8.0, 7000)),
        ], "online"),
        ("47_outage_and_recovery_cycle", [
            ReplayStep(1000, voltage=(220.0, 1000), ac_power=(50.0, 1000), soc=(90.0, 1000), output=(40.0, 1000)),
            ReplayStep(2000, voltage=(0.0, 2000), ac_power=(0.0, 2000), charge=(1, 2000), soc=(89.0, 2000), output=(40.0, 2000)),
            ReplayStep(3000, voltage=(0.0, 3000), ac_power=(0.0, 3000), charge=(1, 3000), soc=(88.0, 3000), output=(40.0, 3000)),
            ReplayStep(4000, voltage=(220.0, 4000), ac_power=(120.0, 4000), charge=(2, 4000), soc=(88.0, 4000), output=(40.0, 4000)),
            ReplayStep(5000, voltage=(220.0, 5000), ac_power=(120.0, 5000), charge=(2, 5000), soc=(89.0, 5000), output=(40.0, 5000)),
        ], "online"),
        ("48_negative_output_power_abs_normalization", [
            ReplayStep(1000, ac_line=(1, 1000), output=(-42.5, 1000)),
        ], "online"),
    ]
    return scenarios


def run_suite1(river3_bin: Path) -> tuple[bool, str]:
    scenarios = build_suite1_scenarios()
    assert len(scenarios) >= 40

    for name, steps, expected_final in scenarios:
        csv_input = "\n".join(step.to_csv_line() for step in steps) + "\n"
        rust_rows = parse_ndjson(run_river3(river3_bin, ["replay"], stdin_text=csv_input))
        v2_rows = eval_v2_trace(steps)
        if len(rust_rows) != len(v2_rows):
            return False, f"scenario {name}: row count mismatch rust={len(rust_rows)} v2={len(v2_rows)}"
        for idx, (r, v) in enumerate(zip(rust_rows, v2_rows)):
            for key in ("source", "grid", "fresh"):
                if r[key] != v[key]:
                    return False, (
                        f"scenario {name} step {idx} field {key}: "
                        f"rust={r[key]!r} v2={v[key]!r}"
                    )
            for key in ("soc", "out_w", "in_w"):
                if not num_close(r[key], v[key]):
                    return False, (
                        f"scenario {name} step {idx} field {key}: "
                        f"rust={r[key]!r} v2={v[key]!r}"
                    )
        if expected_final is not None and rust_rows[-1]["grid"] != expected_final:
            return False, (
                f"scenario {name}: expected final grid={expected_final!r}, "
                f"got {rust_rows[-1]['grid']!r}"
            )

    # Also cross-check explicit V2 rules (ac_vol, ac_power, chg_state) isolation rules + Rust selftest
    explicit_cases = [
        ("ac_vol", Metrics(ac_in_vol=220.0, ac_in_w=0.0, chg_state=1), True),
        ("ac_vol", Metrics(ac_in_vol=50.0, ac_in_w=30.0, chg_state=2), False),
        ("ac_vol", Metrics(ac_in_w=30.0, chg_state=2), GridState.UNKNOWN),
        ("ac_power", Metrics(ac_in_vol=0.0, ac_in_w=25.0, chg_state=1), True),
        ("ac_power", Metrics(ac_in_w=0.0, chg_state=1, soc=95.0, max_chg_soc=80.0), True),
        ("ac_power", Metrics(ac_in_w=0.0, chg_state=1, soc=70.0, max_chg_soc=80.0), False),
        ("chg_state", Metrics(ac_in_vol=220.0, ac_in_w=200.0, chg_state=1), False),
        ("chg_state", Metrics(ac_in_vol=0.0, ac_in_w=0.0, chg_state=0), True),
    ]
    for rule, metrics, expected in explicit_cases:
        actual, _ = grid_observation(metrics, rule, 100.0, 5.0)
        if actual != expected:
            return False, f"explicit rule {rule}: expected {expected!r}, got {actual!r}"

    selftest_out = run_river3(river3_bin, ["selftest"])
    for expected_pass in ("PASS  grid auto", "PASS  grid voltage", "PASS  grid power", "PASS  grid charge"):
        if expected_pass not in selftest_out:
            return False, f"missing '{expected_pass}' in river3 selftest"

    return True, f"{len(scenarios)} replay scenarios + {len(explicit_cases)} explicit-rule checks matched"


# ---------------------------------------------------------------------------
# Suite 2: Wire Protocol & MQTT Fixture Differential
# ---------------------------------------------------------------------------

def run_suite2(river3_bin: Path) -> tuple[bool, str]:
    fixture_path = REPO_ROOT / "rust" / "examples" / "mqtt.frames"
    fixture_text = fixture_path.read_text(encoding="utf-8")
    lines = [
        ln.strip()
        for ln in fixture_text.splitlines()
        if ln.strip() and not ln.strip().startswith("#")
    ]
    if not lines:
        return False, f"no fixture frames found in {fixture_path}"

    # Test both original mqtt-base64 fixture and a derived mqtt-hex frame
    first_parts = lines[0].split()
    if len(first_parts) != 4:
        return False, f"unexpected fixture format: {lines[0]!r}"
    import base64
    raw_bytes = base64.b64decode(first_parts[3])
    hex_frame = f"2000 1 mqtt-hex {raw_bytes.hex()}"
    combined_input = "\n".join(lines + [hex_frame]) + "\n"

    rust_rows = parse_ndjson(run_river3(river3_bin, ["replay-frames"], stdin_text=combined_input))
    decoder = ProtoDecoder()
    if not decoder.ready:
        return False, "V2 ProtoDecoder failed to load river3_fieldmap.json"

    machine = MonitorMachine(confirm_samples=2, grid_rule="auto")
    watermarks: dict[str, int] = {}
    v2_rows: list[dict[str, Any]] = []

    for frame_line in lines + [hex_frame]:
        now_s, _gen_s, encoding, payload = frame_line.split()
        now_ms = int(now_s)
        if encoding == "mqtt-base64":
            pkt = base64.b64decode(payload)
        elif encoding == "mqtt-hex":
            pkt = bytes.fromhex(payload)
        else:
            return False, f"unsupported test encoding: {encoding}"

        decoded_dict = decode_river3_payload(decoder, pkt)
        metrics = extract_metrics(decoded_dict)
        observed, _ = grid_observation(metrics, "auto", 100.0, 5.0)
        watermark = watermarks.get("app")
        fresh = bool(decoded_dict) and (watermark is None or now_ms > watermark)
        if fresh:
            watermarks["app"] = now_ms
        machine.feed(metrics, now_ms / 1000.0, fresh=fresh, grid_fresh=fresh, soc_fresh=fresh, mono=now_ms / 1000.0)
        grid_str = (
            "unknown"
            if observed is GridState.UNKNOWN
            else ("online" if machine.grid_on is True else ("offline" if machine.grid_on is False else "unknown"))
        )
        v2_rows.append(
            {
                "ts": now_ms / 1000.0,
                "source": "cloud",
                "grid": grid_str,
                "fresh": fresh,
                "soc": metrics.soc,
                "out_w": metrics.out_w,
                "in_w": metrics.ac_in_w if metrics.ac_in_w is not None else metrics.in_sum_w,
            }
        )

    if len(rust_rows) != len(v2_rows):
        return False, f"frame count mismatch: rust={len(rust_rows)} v2={len(v2_rows)}"
    for idx, (r, v) in enumerate(zip(rust_rows, v2_rows)):
        for key in ("source", "grid", "fresh"):
            if r[key] != v[key]:
                return False, f"frame {idx} field {key}: rust={r[key]!r} v2={v[key]!r}"
        for key in ("ts", "soc", "out_w", "in_w"):
            if not num_close(r[key], v[key]):
                return False, f"frame {idx} field {key}: rust={r[key]!r} v2={v[key]!r}"

    return True, f"{len(rust_rows)} MQTT frames (base64 + hex) decoded identically"


# ---------------------------------------------------------------------------
# Suite 3: Windows DPAPI Bidirectional Cross-Interop
# ---------------------------------------------------------------------------

def run_suite3(river3_bin: Path) -> tuple[bool, str]:
    if sys.platform != "win32":
        return True, "SKIPPED (DPAPI requires Windows win32)"

    if not v2_secrets.available():
        return False, "V2 secrets.available() returned False on win32"

    secret_pw = "p@ssw0rd-测试-V2V3-!@#"
    secret_hook = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=diff-test-123"
    secret_apprise = ["tgram://123456:ABC-DEF/98765", "ntfy://topic-测试"]

    with tempfile.TemporaryDirectory(prefix="river3-dpapi-diff-") as tmp:
        tmp_dir = Path(tmp)

        # Direction A: V2 Python protect() -> V3 Rust encrypt-config --decrypt
        cfg_a = tmp_dir / "v2_to_v3.toml"
        enc_pw = v2_secrets.protect(secret_pw, strict=True)
        enc_hook = v2_secrets.protect(secret_hook, strict=True)
        enc_app = [v2_secrets.protect(u, strict=True) for u in secret_apprise]
        if not enc_pw.startswith("dpapi:") or not enc_hook.startswith("dpapi:"):
            return False, "V2 protect() did not produce dpapi: prefix"

        cfg_a.write_text(
            v2_config.dump_toml(
                {
                    "ecoflow": {"app_password": enc_pw},
                    "push": {
                        "wecom": {"webhook": enc_hook},
                        "apprise": {"urls": enc_app},
                    },
                }
            ),
            encoding="utf-8",
        )
        run_river3(river3_bin, ["--config", str(cfg_a), "encrypt-config", "--decrypt"])
        parsed_a = tomllib.loads(cfg_a.read_text(encoding="utf-8"))
        if parsed_a["ecoflow"]["app_password"] != secret_pw:
            return False, "V2->V3 decrypt mismatch on ecoflow.app_password"
        if parsed_a["push"]["wecom"]["webhook"] != secret_hook:
            return False, "V2->V3 decrypt mismatch on push.wecom.webhook"
        if parsed_a["push"]["apprise"]["urls"] != secret_apprise:
            return False, "V2->V3 decrypt mismatch on push.apprise.urls"

        # Direction B: V3 Rust encrypt-config -> V2 Python unprotect()
        cfg_b = tmp_dir / "v3_to_v2.toml"
        cfg_b.write_text(
            v2_config.dump_toml(
                {
                    "ecoflow": {"app_password": secret_pw},
                    "push": {
                        "wecom": {"webhook": secret_hook},
                        "apprise": {"urls": secret_apprise},
                    },
                }
            ),
            encoding="utf-8",
        )
        run_river3(river3_bin, ["--config", str(cfg_b), "encrypt-config"])
        parsed_b = tomllib.loads(cfg_b.read_text(encoding="utf-8"))
        pw_cipher = parsed_b["ecoflow"]["app_password"]
        hook_cipher = parsed_b["push"]["wecom"]["webhook"]
        app_ciphers = parsed_b["push"]["apprise"]["urls"]
        if not (pw_cipher.startswith("dpapi:") and hook_cipher.startswith("dpapi:")):
            return False, "V3 encrypt-config did not write dpapi: ciphertext"
        if v2_secrets.unprotect(pw_cipher) != secret_pw:
            return False, "V3->V2 unprotect mismatch on ecoflow.app_password"
        if v2_secrets.unprotect(hook_cipher) != secret_hook:
            return False, "V3->V2 unprotect mismatch on push.wecom.webhook"
        if [v2_secrets.unprotect(c) for c in app_ciphers] != secret_apprise:
            return False, "V3->V2 unprotect mismatch on push.apprise.urls"

    return True, "V2->V3 and V3->V2 DPAPI bidirectional roundtrip matched"


# ---------------------------------------------------------------------------
# Suite 4: V2 Config Migration + CSV History Import
# ---------------------------------------------------------------------------

def run_suite4(river3_bin: Path) -> tuple[bool, str]:
    with tempfile.TemporaryDirectory(prefix="river3-migrate-diff-") as tmp:
        tmp_dir = Path(tmp)
        cfg_path = tmp_dir / "config.toml"
        csv_path = tmp_dir / "logs" / "history.csv"
        csv_path.parent.mkdir(parents=True, exist_ok=True)

        legacy_toml = "\n".join(
            [
                "[ecoflow]",
                'device_name = "RIVER 3 Legacy"',
                "",
                "[monitor]",
                "battery_wh = 512",
                "",
                "[quiet_hours]",
                'time_range = "23:00-07:00"',
                "min_soc = 15",
                "",
            ]
        )
        cfg_path.write_text(legacy_toml, encoding="utf-8")

        # Build 100 CSV rows within the last hour (30s interval, exact Wh arithmetic)
        end_ts = int(time.time()) - 60
        start_ts = end_ts - 99 * 30
        with csv_path.open("w", newline="", encoding="utf-8") as fh:
            writer = csv.writer(fh)
            writer.writerow(v2_history.CSV_HEADER)
            for idx in range(100):
                ts = start_ts + idx * 30
                in_outage = 30 <= idx < 50
                grid_flag = "0" if in_outage else "1"
                soc = 95.0 - (idx - 29) * 1.0 if in_outage else (95.0 if idx < 30 else 76.0 + (idx - 50) * 0.2)
                out_w = 120 if in_outage else 60
                in_w = 0 if in_outage else 180
                remain_min = 45 if in_outage else 0
                temp = 31
                writer.writerow(
                    [
                        ts,
                        datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M:%S"),
                        "RIVER 3 Legacy",
                        "ble",
                        grid_flag,
                        f"{soc:.1f}",
                        str(out_w),
                        str(in_w),
                        str(remain_min),
                        str(temp),
                    ]
                )

        # Evaluate V2 before migration modifies config.toml on disk
        v2_cfg = v2_config.Config.load(cfg_path)
        v2_summary = v2_history.summarize(tmp_dir, v2_cfg, hours=24.0)

        # Run V3 migrate + history --json
        run_river3(river3_bin, ["--config", str(cfg_path), "migrate"])
        migrated_toml = tomllib.loads(cfg_path.read_text(encoding="utf-8"))

        if float(migrated_toml["monitor"]["capacity_wh"]) != float(v2_cfg.get("monitor.capacity_wh")):
            return False, (
                f"capacity_wh mismatch: rust={migrated_toml['monitor']['capacity_wh']} "
                f"v2={v2_cfg.get('monitor.capacity_wh')}"
            )
        if migrated_toml["monitor"]["quiet_hours"] != v2_cfg.get("monitor.quiet_hours"):
            return False, (
                f"quiet_hours mismatch: rust={migrated_toml['monitor']['quiet_hours']!r} "
                f"v2={v2_cfg.get('monitor.quiet_hours')!r}"
            )
        if float(migrated_toml["monitor"]["quiet_hours_min_soc"]) != float(v2_cfg.get("monitor.quiet_hours_min_soc")):
            return False, (
                f"quiet_hours_min_soc mismatch: rust={migrated_toml['monitor']['quiet_hours_min_soc']} "
                f"v2={v2_cfg.get('monitor.quiet_hours_min_soc')}"
            )
        if migrated_toml["ecoflow"]["device_name_match"] != "RIVER 3 Legacy":
            return False, f"device_name_match mismatch: {migrated_toml['ecoflow']['device_name_match']!r}"

        v3_history = json.loads(
            run_river3(river3_bin, ["--config", str(cfg_path), "history", "--hours", "24", "--json"])
        )

        for key in ("rows", "outages"):
            if v3_history[key] != v2_summary[key]:
                return False, f"history {key} mismatch: rust={v3_history[key]} v2={v2_summary[key]}"
        for key in ("outage_minutes", "soc_min", "soc_last", "out_w_avg", "out_w_max", "est_wh"):
            if not num_close(v3_history[key], v2_summary[key], tol=1e-4):
                return False, f"history {key} mismatch: rust={v3_history[key]} v2={v2_summary[key]}"

    return True, (
        f"config keys migrated & {v3_history['rows']}-row CSV history summary matched "
        f"(outages={v3_history['outages']}, est_wh={v3_history['est_wh']})"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Python V2 <-> Rust V3 differential oracle")
    parser.add_argument("--river3-bin", default=None, help="Path to river3(.exe) binary")
    args = parser.parse_args()

    try:
        river3_bin = resolve_river3_bin(args.river3_bin)
    except FileNotFoundError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    print(f"Differential oracle using binary: {river3_bin}")
    suites = [
        ("Suite 1: Grid Rules & Replay Differential", run_suite1),
        ("Suite 2: Wire Protocol & MQTT Fixture", run_suite2),
        ("Suite 3: Windows DPAPI Cross-Interop", run_suite3),
        ("Suite 4: V2 Config Migration & History", run_suite4),
    ]

    failures = 0
    for title, fn in suites:
        try:
            ok, detail = fn(river3_bin)
        except Exception as exc:
            ok, detail = False, f"{type(exc).__name__}: {exc}"
        tag = "PASS" if ok else "FAIL"
        print(f"[{tag}] {title} -- {detail}")
        if not ok:
            failures += 1

    return 0 if failures == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
