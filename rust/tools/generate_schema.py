"""Regenerate Rust static scalar schema using river3_fieldmap.json and the archived V2 rules.
Note: `ecoflow/rules.py` was archived to the `v2.2.0` tag after V3 merged into `main`.
To regenerate `schema.rs`, check out `v2.2.0` (or restore `ecoflow/rules.py` temporarily) and run:
    python rust/tools/generate_schema.py
Python is a developer tool only, not a runtime dependency.
"""
import ast
import json
import re
from pathlib import Path

root = Path(__file__).resolve().parents[1]
repo = root.parent
fieldmap = json.loads((repo / "river3_fieldmap.json").read_text(encoding="utf-8"))
rules = ast.parse((repo / "ecoflow/rules.py").read_text(encoding="utf-8"))
patterns = next(ast.literal_eval(node.value) for node in rules.body
                if isinstance(node, ast.AnnAssign) and getattr(node.target, "id", "") == "KEY_CANDIDATES")
types = {"uint32": "Unsigned", "int32": "Signed", "sint32": "Zigzag",
         "float": "Float", "enum": "Signed", "bool": "Bool",
         "string": "Ignore", "bytes": "Ignore", "message": "Message"}
messages = ("River3DisplayPropertyUpload", "River3RuntimePropertyUpload",
            "River3CMSHeartBeatReport", "River3BMSHeartBeatReport")

def leaves(msg, prefix="", depth=0):
    if depth > 12:
        return
    for name, spec in fieldmap.get(msg, {}).items():
        if spec.get("label") == "repeated":
            continue
        if spec["type"] == "message":
            yield from leaves(spec["msg"].split(".")[-1], prefix + name + "_", depth + 1)
        else:
            yield prefix + name

keys = sorted(set(k for msg in messages for k in leaves(msg)),
              key=lambda k: (bool(re.match(r"^msg\d+_\d+", k)), len(k), k))
q = json.dumps
out = ["// Generated from river3_fieldmap.json; regenerate using tools/generate_schema.py.",
       "use super::{Kind, Spec};", "",
       "pub(super) fn fields(name: &str) -> &'static [Spec] {", "    match name {"]
for msg, fields in sorted(fieldmap.items(), key=lambda x: x[0].lower()):
    out.append(f"        {q(msg)} => &[")
    for name, spec in sorted(fields.items(), key=lambda x: x[1]["num"]):
        kind = "Kind::" + types[spec["type"]]
        if spec["type"] == "message":
            kind += f'({q(spec["msg"].split(".")[-1])})'
        repeated = str(spec.get("label") == "repeated").lower()
        out.append(f'            Spec({spec["num"]}, {q(name)}, {kind}, {repeated}),')
    out.append("        ],")
out += ["        _ => &[],", "    }", "}", "",
        "pub(super) fn aliases(name: &str) -> &'static [&'static str] {", "    match name {"]
for name, regexes in patterns.items():
    aliases = list(dict.fromkeys(k for pat in regexes for k in keys if re.search(pat, k, re.I)))
    out.append(f"        {q(name)} => &[{', '.join(map(q, aliases))}],")
out += ["        _ => &[],", "    }", "}"]
target = root / "crates/river3-protocol/src/proto/schema.rs"
target.parent.mkdir(parents=True, exist_ok=True)
target.write_text("\n".join(out) + "\n", encoding="utf-8")
