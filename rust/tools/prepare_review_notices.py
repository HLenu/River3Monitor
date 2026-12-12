"""Prepare the INTERNAL review copy of notices, never an approved license.
Run after notice_inventory.py. Only reads local verified archives and source.
"""
from pathlib import Path
import argparse
import csv
import hashlib
import json
import re
import tarfile
import tomllib

REPO = Path(__file__).resolve().parents[2]
NOTICES = REPO / "rust/packaging/notices"
RULES = {
    "clipboard-win": "clipboard-win",
    "enum-map": "enum-map",
    "enum-map-derive": "enum-map-derive",
    "profiling": "profiling",
    "rumqttc": "rumqttc",
    "gl_generator": "gl_generator",
    "khronos_api": "khronos_api",
    **{key: "egui" for key in ("ecolor", "eframe", "egui", "egui-winit", "egui_extras",
                              "egui_glow", "emath", "epaint")},
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def supplement(record):
    """Verify normalized local text and the upstream git object, including EOF."""
    p = NOTICES / record["file"]
    if p.parent.resolve() != NOTICES.resolve() or digest(p) != record["text_sha256"]:
        raise ValueError("Bundled notice changed")
    original = p.read_text(encoding="utf8")
    if record["id"] in {"profiling", "geist_old"}:
        original = original.removesuffix("\n")
    if record["id"] == "geist_old":
        original = original.replace("bundled, embedded,\n", "bundled, embedded, \n")
    b = original.encode("utf8")
    if hashlib.sha1(b"blob " + str(len(b)).encode() + b"\0" + b).hexdigest() != record["git_blob"]:
        raise ValueError("Upstream object mismatch for " + record["id"])
    return original


def held_rights(archive):
    found = set()
    with tarfile.open(archive, "r:gz") as tar:
        for entry in tar:
            if not entry.isfile() or entry.size > 200000 or not entry.name.endswith((".rs", ".toml")):
                continue
            content = tar.extractfile(entry).read().decode("utf-8", "replace")
            for line in content.splitlines()[:30]:
                if re.match(r"^(?://|#)\s*(SPDX-FileCopyrightText:|Copyright (?:\(c\) )?\d{4})", line, re.I):
                    found.add(line.strip().lstrip("/# ").strip())
    return sorted(found)


def prepare(source, cargo_home, out):
    summary = json.loads((source/"summary.json").read_text(encoding="utf8"))
    lock = REPO / "rust/Cargo.lock"
    if digest(lock) != summary["lockfile_sha256"]:
        raise ValueError("Inventory is not from the current lock file")
    locked = {(p["name"], p["version"]): p.get("checksum") for p in tomllib.loads(lock.read_text("utf8"))["package"]}
    with (source/"windows-components.csv").open("r",encoding="utf-8-sig",newline="") as f:
        entries = list(csv.DictReader(f))
    if len(entries) != summary["registry_packages"] or not entries:
        raise ValueError("Truncated component list")
    records = json.loads((NOTICES/"sources.json").read_text("utf8"))
    supplements = {r["id"]: supplement(r) for r in records}
    missing = set(summary["no_standalone_notice_found"])
    coverage = {}
    lines = [
        "INTERNAL DRAFT | River3Monitor | Not cleared for external distribution",
        "This inventory includes Windows build-time dependencies and candidate license texts.",
        "Review the final linked artifacts, upstream source obligations and asset provenance.",
        "Package, version, reported terms, locked archive SHA-256 and source location",
        "",
    ]
    mpl = []
    used = set()
    for row in entries:
        pkg, version = row["package"], row["version"]
        key = pkg + "-" + version
        if locked.get((pkg, version)) != row["archive_sha256"] or key in used:
            raise ValueError("Lock mismatch or duplicate " + key)
        used.add(key)
        url = "https://crates.io/api/v1/crates/" + pkg + "/" + version + "/download"
        if row["source"] != url:
            raise ValueError("Source URL mismatch")
        lines.append(f"{key} | {row['declared_license']} | {row['archive_sha256']} | {url}")
        if "MPL-" in row["declared_license"]:
            mpl.append((key, url))
        if key in missing:
            ref = RULES.get(pkg)
            if not ref or ref not in supplements:
                raise ValueError("No reviewed source reference for " + key)
            archive = next((cargo_home/"registry/cache").glob("*/"+key+".crate"))
            if digest(archive) != row["archive_sha256"]:
                raise ValueError("Archive mismatch " + key)
            coverage[key] = {"reference": ref, "copyright_lines": held_rights(archive)}
    if set(coverage) != missing:
        raise ValueError("Notice mapping incomplete")
    lines += ["", "MPL 2.0 source locations to verify before release",
              "https://www.mozilla.org/en-US/MPL/2.0/"]
    lines.extend(f"{key}  {url}" for key, url in mpl)
    lines += ["", "Additional source references for packages without a standalone license file"]
    for name, info in sorted(coverage.items()):
        lines.append(name + " -> " + info["reference"])
        lines.extend(info["copyright_lines"])
    assets = json.loads((source/"assets.json").read_text(encoding="utf8"))
    lines += ["", "Desktop fonts and icons",
              "本软件使用了 MiSans 字体、Geist Mono 字体及 Lucide 图标。",
              "MiSans reference https://hyperos.mi.com/font/zh/"]
    for f in assets["fonts"]:
        lines.append(" | ".join([f["filename"],f["version"],f["copyright"],f["sha256"]]))
    lines.extend(f"{name} | {sha}" for name, sha in sorted(assets["svg"].items()))
    lines += ["Inno Setup | Jordan Russell and contributors | https://jrsoftware.org/",
              "Review installer notices in the exact compiler distribution before shipment."]
    for r in records:
        lines.extend(["", "="*76, r["id"] + " | " + r["source"], supplements[r["id"]]])
    lines.append((source/"CARGO-NOTICES-DRAFT.txt").read_text(encoding="utf8"))
    if out.exists() and any(out.iterdir()):
        raise ValueError("Choose an empty review directory")
    out.mkdir(exist_ok=True,parents=True)
    (out/"THIRD-PARTY-NOTICES.txt").write_text("\n".join(lines)+"\n",encoding="utf8",newline="\n")
    (out/"LICENSE.txt").write_text(
        "INTERNAL DRAFT | River3Monitor\n"
        "本构建仅供本机验收，尚未完成对外发行复核。请勿作为正式版本分发。\n"
        "项目元数据声明为 MIT。仍需核实版权归属、项目完整许可文本、设备协议材料与各项第三方权利。\n"
        "这是内部工作记录，不代替项目许可，也不改变已有的上游许可。\n"
        "https://github.com/HLenu/River3Monitor\n",
        encoding="utf8",newline="\n")
    audit = {"components":len(entries),"verified_upstream_objects":len(supplements),
             "source_references":{k:v["reference"] for k,v in coverage.items()},
             "copyright_lines":sum(len(v["copyright_lines"]) for v in coverage.values()),
             "mpl_source_locations":len(mpl),"release_approved":False}
    (source/"notice-review.json").write_text(json.dumps(audit,indent=2)+"\n",encoding="utf8",newline="\n")
    print(json.dumps(audit))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("inventory","home","out"):
        parser.add_argument("--"+key,type=Path,required=True)
    args = parser.parse_args()
    prepare(args.inventory,args.home,args.out)
