"""Offline Windows release audit. Python 3.11+, no packages, no crate code execution.
Usage: python rust/tools/notice_inventory.py --tree cargo-tree.log --home <cargo-home> --out <empty-folder>
The input is cargo tree --locked --offline --workspace --prefix none --target
x86_64-pc-windows-msvc --edges normal,build --format "{p}|{l}" run in rust/.
"""
import argparse
import csv
import hashlib
import json
import re
import struct
import tarfile
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUST = ROOT / "rust"
LICENSE_NAME = re.compile(r"^(?:li[cs]en[cs]es?|copying|notice|copyright|ofl|unlicense)(?:$|[-._ ])", re.I)
TREE = re.compile(r"([\w-]+) v([^ |]+)(?: \(proc-macro\))?\|(.+?)(?: \(\*\))?$")
SYSTEM = "x86_64-pc-windows-msvc"


def sha(body):
    return hashlib.sha256(body).hexdigest()


def read_font(path):
    """Read only TrueType name records, retaining original embedded copyright."""
    data = path.read_bytes()
    tables = struct.unpack_from(">H", data, 4)[0]
    records = struct.iter_unpack(">4sIII", data[12:12+16*tables])
    start = next(offset for tag, _, offset, _ in records if tag == b"name")
    _, count, base = struct.unpack_from(">HHH", data, start)
    names = {}
    for platform, _, lang, entry, length, pos in struct.iter_unpack(">HHHHHH", data[start+6:start+6+12*count]):
        if platform == 3 and entry in {0, 1, 5, 13, 14} and (entry not in names or lang == 1033):
            begin = start+base+pos
            names[entry] = data[begin:begin+length].decode("utf-16-be")
    return dict(filename=path.name, sha256=sha(data), copyright=names.get(0), family=names.get(1),
                version=names.get(5), terms=names.get(13), link=names.get(14))


def inventory(tree_path, cargo_home, output):
    locked = {(p['name'], p['version']): p for p in tomllib.loads((RUST/'Cargo.lock').read_text('utf-8'))['package']}
    selected = {}
    local = set()
    for line in tree_path.read_text('utf-8-sig').splitlines():
        if not line.strip():
            continue
        if line.startswith('river3-'):
            key = tuple(line.split(' ', 2)[:2])
            if (key[0], key[1].removeprefix("v")) not in locked:
                raise ValueError("Local revision does not match lockfile")
            local.add(key[0])
            continue
        match = TREE.fullmatch(line)
        if not match:
            raise ValueError("Unexpected cargo-tree format")
        name, version, license_id = match.groups()
        selected[name, version] = license_id
    expected_local = {n for n, _ in locked if n.startswith('river3-')}
    if not selected or local != expected_local:
        raise ValueError("Incomplete workspace tree")
    rows = []
    texts = {}
    uses = defaultdict(list)
    missing = []
    verified_files = 0
    cargo_home = cargo_home.resolve()
    cache = cargo_home/'registry'/'cache'
    for (name, version), license_id in sorted(selected.items()):
        key = name+'-'+version
        record = locked[name, version]
        if not record.get('checksum'):
            raise ValueError("No checksum for "+key)
        crate = next(cache.glob('*/'+key+'.crate'))
        if sha(crate.read_bytes()) != record['checksum']:
            raise ValueError("Crate digest mismatch: "+key)
        source = cargo_home/'registry'/'src'/crate.parent.name/key
        notices = []
        # Read directly from the hash-verified archive, never extract or run it.
        with tarfile.open(crate, 'r:gz') as tar:
            for item in tar:
                if not item.isfile():
                    continue
                rel = Path(item.name)
                if len(rel.parts) < 2 or rel.parts[0] != key or '..' in rel.parts or rel.is_absolute():
                    raise ValueError("Unexpected crate path in "+key)
                path = Path(*rel.parts[1:])
                body = tar.extractfile(item).read()
                if (source/path).read_bytes() != body:
                    raise ValueError("Extracted file differs: "+key+" / "+str(path))
                verified_files += 1
                if not LICENSE_NAME.match(rel.name) or item.size>512*1024 or b'\0' in body:
                    continue
                try:
                    text = body.decode('utf-8-sig')
                except UnicodeError:
                    continue
                if len(text.strip()) < 50:
                    continue
                digest = sha(body)
                texts[digest] = text
                uses[digest].append(key+" / "+path.as_posix())
                notices.append(digest)
        flags = []
        if not notices:
            flags.append('no_standalone_notice_found')
            missing.append(key)
        if "MPL-" in license_id:
            flags.append('confirm_source_access')
        if " AND " in license_id:
            flags.append('combined_terms')
        rows.append([name, version, license_id, record['checksum'],
                     'https://crates.io/api/v1/crates/'+name+'/'+version+'/download',
                     ' '.join(sorted(set(notices))), ' '.join(flags)])
    assets = RUST/'crates'/'river3-desktop'/'assets'
    fonts = [read_font(p) for p in sorted(assets.rglob('*.ttf'))]
    icons = {p.name:sha(p.read_bytes()) for p in sorted(assets.rglob('*.svg'))}
    summary = dict(target=SYSTEM, scope='cargo tree --edges normal,build; includes build-time tools',
                   workspace_crates=sorted(local), registry_packages=len(rows), verified_source_files=verified_files,
                   unique_license_documents=len(texts), no_standalone_notice_found=missing,
                   mpl_source_review=[r[0]+' '+r[1] for r in rows if 'confirm_source_access' in r[-1]],
                   combined_terms=[r[0]+' '+r[1] for r in rows if 'combined_terms' in r[-1]],
                   lockfile_sha256=sha((RUST/'Cargo.lock').read_bytes()),
                   commercial_clearance=False)
    output.mkdir(exist_ok=True,parents=True)
    with (output/'windows-components.csv').open('w', encoding='utf-8-sig',newline='') as f:
        writer = csv.writer(f)
        writer.writerow(['package','version','declared_license','archive_sha256','source','notice_sha256','review'])
        writer.writerows(rows)
    (output/'assets.json').write_text(json.dumps(dict(fonts=fonts,svg=icons),ensure_ascii=False,indent=2)+'\n',encoding='utf8')
    (output/'summary.json').write_text(json.dumps(summary,ensure_ascii=False,indent=2)+'\n',encoding='utf8')
    with (output/'CARGO-NOTICES-DRAFT.txt').open('w',encoding='utf-8',newline='\n') as f:
        f.write("River3Monitor | Candidate notices, review required before distribution\n")
        f.write("Windows registry package inventory, including build tools. See windows-components.csv for archive and source mapping.\n")
        f.write("Review separate assets, bundled dependencies and packages without standalone notices manually.\n")
        for digest in sorted(texts):
            f.write('\n'+'='*78+'\n'+digest+'\n'+'\n'.join(sorted(uses[digest]))+'\n\n'+texts[digest]+'\n')
    print(json.dumps(summary,ensure_ascii=False))


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    for arg in ('tree','home','out'):
        parser.add_argument('--'+arg,type=Path,required=True)
    options=parser.parse_args()
    inventory(options.tree,options.home,options.out)
