"""Upgrade checks against one reviewed product CLI, isolated files only.

No task, daemon, credentials, network request or system power operation.
Run with Python 3.11+ on Windows from a candidate's QA workspace.
"""
import argparse
import hashlib
import json
import os
import sqlite3
import stat
import subprocess
import tempfile
import tomllib
from contextlib import closing
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--sha256", required=True)
args = parser.parse_args()
cli = args.binary.resolve(strict=True)
digest = hashlib.sha256(cli.read_bytes()).hexdigest()
if cli.name != "river3.exe" or digest != args.sha256.lower() or not __debug__:
    raise ValueError("Expected the reviewed Windows CLI and enabled assertions")

template = (cli.parent / "config.example.toml").read_bytes()
legacy = b'# KEEP-ME\n[ecoflow]\nsource="heartbeat"\ndevice_name="fixture"\n[monitor]\nbattery_wh=288\n[quiet_hours]\ntime_range="23:00-07:00"\nmin_soc=15\n[safety]\nauto_shutdown=false\ndry_run=true\n'
header = "\ufeffts,time,device,source,grid,soc,out_w,in_w,remain_min,temp\r\n"
row = '1765226941,2025-12-09 00:00,"睿3, 备用",ble,1,97,88,89,22,29\r\n'
good = header + row + row.replace("1765226941", "1765227001")
padded = header + "\0" * 96 + row + "\0" * 95 + row.replace("1765226941", "1765227001")
failures = {
    "embedded timestamp NUL": header + row + row.replace("1765226941", "17652\x0026941"),
    "trailing timestamp NUL": header + row + row.replace("1765226941", "1765226941\0"),
    "padded invalid timestamp": header + row + "\0" * 96 + row.replace("1765226941", "MARKER_PRIVATE"),
    "padded short timestamp": header + row + "\0" + row.replace("1765226941", "176522694"),
    "padded exponent": header + row + "\0" + row.replace("1765226941", "17652269e2"),
    "padded partial record": header + row + "\0" * 95 + row.replace(",29\r\n", "\r\n"),
    "padded device NUL": header + row + "\0" * 95 + row.replace("备用", "备\0用"),
    "NUL outside timestamp": header + row + row.replace("ble", "b\0le"),
    "NUL in column name": header.replace("device", "\0device") + row,
    "padded with different header": header.replace("temp", "other") + "\0" + row,
    "padded with ts out of order": "device,ts\nfixture,\x001765226941\n",
    "padded followed by damaged row": padded + row.replace("1765226941", "MARKER_PRIVATE"),
    "missing ts": "bad_header,soc\nMARKER_PRIVATE,97\n",
    "duplicate column": "ts,soc,TS\n1765226941,97,1765226941\n",
    "second timestamp corrupt": header + row + row.replace("1765226941", "MARKER_PRIVATE"),
    "second timestamp infinite": header + row + row.replace("1765226941", "inf"),
    "second timestamp overflow": header + row + row.replace("1765226941", "1e50"),
    "truncated row": header + row + "1765227001,MARKER_PRIVATE",
    "unclosed quote": header + row + '1765227001,2025,"MARKER_PRIVATE',
    "invalid UTF-8": b"\xff\xff\x00",
}
cases = [*failures, "damaged database", "invalid configuration", "log equals configuration",
         "template", "legacy with retry", "padded V2 timestamps", "padded duplicates", "legacy without csv", "existing settings"]
if os.name == "nt":
    cases.append("read-only configuration")
records = []
for name in cases:
    with tempfile.TemporaryDirectory(prefix="睿3 升级 ") as tmp:
        root = Path(tmp)
        cfg = root / "config.toml"
        db = root / "state" / "river3.db"
        csv = root / "logs" / "history.csv"
        log = csv.with_name("migrate.log")
        csv.parent.mkdir()
        old = legacy
        if name == "template":
            old = template
        elif name == "invalid configuration":
            old = b'[ecoflow]\nsource = {MARKER_PRIVATE'
        elif name == "existing settings":
            old = legacy.replace(b"battery_wh=288", b"battery_wh=288\ncapacity_wh=512")
        cfg.write_bytes(old)
        if name not in ("template", "legacy without csv"):
            content = failures.get(name, good)
            if name == "padded V2 timestamps":
                content = padded
            elif name == "padded duplicates":
                content = good + padded[len(header):]
            csv.write_bytes(content if isinstance(content, bytes) else content.encode("utf8"))
        if name == "damaged database":
            db.parent.mkdir()
            db.write_bytes(b"NOT A DATABASE")
        before = csv.read_bytes() if csv.is_file() else None
        result = {"case": name}

        def run(*cmd):
            assert cmd[0] in {"migrate", "setup-check"}
            proc = subprocess.run([cli, "--config", cfg, *cmd], cwd=root, capture_output=True,
                                  stdin=subprocess.DEVNULL, timeout=12)
            msg = proc.stdout + proc.stderr
            assert b"MARKER_PRIVATE" not in msg and str(root).encode() not in msg, name
            return proc.returncode, msg.decode("utf8").strip()

        def count():
            with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
                return conn.execute("SELECT COUNT(*) FROM samples").fetchone()[0]

        def migrate():
            return run("migrate", "--log-file", cfg if name == "log equals configuration" else log)

        # This is the same flag used by the setup wizard before file replacement.
        def snapshot():
            return {p.relative_to(root): p.read_bytes() if p.is_file() else None
                    for p in root.rglob("*")}

        pristine = snapshot()
        probe, note = run("migrate", "--check-only")
        expected_probe = 32 if name in failures else (30 if name == "invalid configuration" else 0)
        assert probe == expected_probe and snapshot() == pristine, (name, probe)
        if probe:
            assert ("R3-I40 CSV" if probe == 32 else "R3-I40 CONFIG") in note
        else:
            assert "CHECK OK" in note
        if name.startswith("padded ") and name not in failures:
            assert "unique_csv_rows=2 padded_timestamps=2" in note
        # Reject contradictory options before any file is changed.
        if name == "legacy with retry":
            conflict = subprocess.run([cli, "--config", cfg, "migrate", "--check-only", "--log-file", log],
                                      cwd=root, capture_output=True, stdin=subprocess.DEVNULL, timeout=12)
            assert conflict.returncode == 2 and snapshot() == pristine
        result.update(precheckExit=probe, precheckFilesUnchanged=True)
        should_fail = name in failures or name in {"damaged database", "invalid configuration",
                                                   "log equals configuration", "read-only configuration"}
        if name == "read-only configuration":
            cfg.chmod(stat.S_IREAD)
        try:
            rc, message = migrate()
        finally:
            if name == "read-only configuration":
                cfg.chmod(stat.S_IWRITE)
        assert (csv.read_bytes() if csv.is_file() else None) == before
        assert (rc != 0) == should_fail, (name, rc)
        result["firstExit"] = rc
        if should_fail:
            assert "R3-I40" in message and cfg.read_bytes() == old, name
            assert not list(root.glob(".config.toml.*.tmp"))
            result["originalConfigurationUnchanged"] = True
            if name != "log equals configuration":
                logtext = log.read_text("utf8")
                assert "status=FAILED" in logtext and "R3-I40" in logtext and "MARKER_PRIVATE" not in logtext
            if name in failures:
                assert count() == 0
                result["importedBeforeRepair"] = 0
                csv.write_bytes(good.encode("utf8"))
            elif name == "read-only configuration":
                assert count() == 2
                result["importedBeforeRepair"] = 2
            else:
                if name == "damaged database":
                    assert db.read_bytes() == b"NOT A DATABASE"
                records.append(result)
                continue
            rc, message = migrate()
            assert rc == 0, name
            result["repairExit"] = rc
        assert "status=OK" in log.read_text("utf8")
        if name in ("padded V2 timestamps", "padded duplicates"):
            assert "Padded V2 timestamps         2" in message
            assert "History rows imported        2" in message
            assert "Padded V2 timestamps         2" in log.read_text("utf8")
            with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
                assert conn.execute("SELECT ts_ms, device_id FROM samples ORDER BY ts_ms").fetchall() == [
                    (1765226941000, "睿3, 备用"), (1765227001000, "睿3, 备用")]
            result["paddedTimestamps"] = 2
        configured = tomllib.loads(cfg.read_text("utf8"))
        assert configured["safety"]["auto_shutdown"] is False
        expected_rows = 0 if name in ("template", "legacy without csv") else 2
        if name != "template":
            assert configured["ecoflow"]["device_name_match"] == "fixture"
            assert configured["monitor"]["capacity_wh"] == (512 if name == "existing settings" else 288)
            assert configured["monitor"]["quiet_hours"] == "23:00-07:00"
            assert configured["monitor"]["quiet_hours_min_soc"] == 15
            assert configured["safety"]["dry_run"] is True and b"# KEEP-ME" in cfg.read_bytes()
        assert count() == expected_rows
        preflight = run("setup-check")[0]
        assert preflight == (20 if name == "template" else 0)
        rc, message = migrate()
        assert rc == 0 and "History rows imported        0" in message
        assert count() == expected_rows
        if name in ("padded V2 timestamps", "padded duplicates"):
            assert "Padded V2 timestamps         2" in message
            assert csv.read_bytes() == before
            result["originalCsvUnchanged"] = True
        result.update(setupExit=preflight, rows=expected_rows, duplicateRows=0)
        records.append(result)
print(json.dumps(dict(cli_sha256=digest, passed=len(records), cases=records), indent=2))
