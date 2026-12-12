"""Run the ordinary, hash-checked Windows CLI against disposable, offline setup examples."""
from pathlib import Path
import argparse
import hashlib
import json
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--sha256", required=True)
args = parser.parse_args()
cli = args.binary.resolve(strict=True)
sha = hashlib.sha256(cli.read_bytes()).hexdigest()
if not __debug__ or cli.name != "river3.exe" or sha != args.sha256.lower():
    raise ValueError("Unexpected review binary")

base = (cli.parent / "config.example.toml").read_text(encoding="utf-8")
assert 'auto_shutdown = false' in base and 'source = "auto"' in base
assert 'channels = ["console"]' in base
serial = 'device_sn="r3_fixture_only"\n'
ble = '[ecoflow]\nsource="ble"\n' + serial + '[ble]\naddress="test_device_only"\n'
app = '[ecoflow]\nsource="app"\n' + serial
api = '[ecoflow]\nsource="public"\n'
local = '[ecoflow]\nsource="local"\n'
samples = [
    ("new template",base,20),
    ("no configuration",None,21),
    ("broken TOML","[not valid",21),
    ("no source","",20),
    ("local source",local,0),
    ("policy requires owner review",local+"[safety]\nauto_shutdown=true\n",22),
    ("no BLE serial",'[ecoflow]\nsource="ble"\n[ble]\naddress="test_device_only"\n',20),
    ("missing BLE identity",ble,20),
    ("auto without user",ble+'user_id="auto"\n',20),
    ("invalid identity",ble+'user_id="contains space"\n',20),
    ("BLE metadata provided",ble+'user_id="test_user"\n',0),
    ("App account omitted",app,20),
    ("OpenAPI omitted",api,20),
    ("heartbeat sender malformed",'[ecoflow]\nsource="heartbeat"\n[heartbeat]\nallowed_senders=["invalid"]\n',20),
    ("heartbeat configured",'[ecoflow]\nsource="heartbeat"\n[heartbeat]\nallowed_senders=["127.0.0.1"]\n',0),
]
vocabulary = {0:"configured",20:"setup_required",21:"configuration_unavailable",22:"review_shutdown_policy"}
evidence = []
for name, content, wanted in samples:
    with tempfile.TemporaryDirectory(prefix="River3 setup ") as directory:
        folder = Path(directory)
        target = folder / "配置 空白.toml"
        if content is not None:
            target.write_text(content,encoding="utf-8")
        before = {p:p.read_bytes() for p in folder.iterdir()}
        resp = subprocess.run([cli,"--config",target,"setup-check"],cwd=folder,
                              capture_output=True,stdin=subprocess.DEVNULL,timeout=6)
        verdict = resp.stdout.decode("utf-8").strip()
        assert resp.returncode == wanted and verdict == vocabulary[wanted],(name,wanted,resp.returncode,verdict)
        assert not resp.stderr
        assert before == {p:p.read_bytes() for p in folder.iterdir()}
        evidence.append({"case":name,"exit":resp.returncode,"result":verdict})
print(json.dumps(dict(cli_sha256=sha,passed=len(evidence),cases=evidence,configuration_mutations=0),indent=2))
