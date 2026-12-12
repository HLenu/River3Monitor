"""Build and verify only the free static pages. Python 3.11+, standard library.
No desktop binary, customer data, installation, telemetry or publication.
Run from any folder. New builds use a new destination, never replace a release.
"""
import argparse
import hashlib
import json
from html.parser import HTMLParser
from pathlib import Path
import re
import zipfile

PKG = Path(__file__).resolve().parents[1] / 'packaging'
VERSION = "1.2"
ARCHIVE = f"River3-Free-Toolkit-{VERSION}.zip"
FILES = {"index.html":"index.html", "River3-Toolkit.html":"River3-Toolkit.html",
         "先读我.txt":"FREE-START.txt"}
LINKS = {"https://github.com/HLenu/River3Monitor","https://github.com/HLenu/River3Monitor/issues"}
ROUTES = {"guide","demo","report","support","missing","running","stale","stopped","safety","redownload","checkfile"}
BLOCK = re.compile(r'\b(?:fetch|eval|sendBeacon|WebSocket|XMLHttpRequest|localStorage|sessionStorage|indexedDB|serviceWorker|EventSource|importScripts|innerHTML|postMessage)\b|订单|收款|下单|购买|退款|定价|付费|支付截图|买断|收费激活')


def sha(data):
    return hashlib.sha256(data).hexdigest()


class OfflinePage(HTMLParser):
    def __init__(self, name):
        super().__init__()
        self.name = name
        self.policy = False
        self.ids = set()
        self.refs = set()

    def handle_starttag(self, tag, attrs):
        attr = dict(attrs)
        if tag in ('form','iframe','object','embed','base','link','audio','video','img') or 'src' in attr:
            raise ValueError("Unexpected active or embedded resource")
        if tag == 'input' and attr.get('type') in ('password','email','tel'):
            raise ValueError("Identity requested")
        if 'id' in attr:
            if attr['id'] in self.ids:
                raise ValueError("Duplicate element ID")
            self.ids.add(attr['id'])
        if tag == 'meta' and attr.get('http-equiv','').lower()=='content-security-policy':
            directives = {s.strip() for s in attr.get('content','').split(';')}
            self.policy = {"default-src 'none'", "connect-src 'none'", "base-uri 'none'",
                           "form-action 'none'", "object-src 'none'"} <= directives
        if tag=='meta' and attr.get('http-equiv','').lower()=='refresh':
            raise ValueError("Unexpected refresh")
        for k,v in attrs:
            if k.startswith('on') or k in ('action','srcset','ping'):
                raise ValueError("Unexpected active attribute")
            if k not in ('xlink:href','href'):
                continue
            if v.startswith('#'):
                self.refs.add(v[1:])
                continue
            if self.name=='index.html' and tag=='a':
                if v in LINKS and 'noreferrer' in attr.get('rel','').split():
                    continue
                name,sep,route = v.partition('#')
                if name=='River3-Toolkit.html' and (not sep or route in ROUTES):
                    continue
            raise ValueError("Unexpected link target")


def inputs(pkg):
    data = {}
    for name,source in FILES.items():
        path = pkg/source
        if not path.is_file() or path.is_symlink() or path.resolve().parent!=pkg.resolve():
            raise ValueError("Missing or redirected static input")
        content = path.read_text('utf-8-sig')
        if not 100 < len(content) <= 200000 or '\0' in content or BLOCK.search(content):
            raise ValueError("Unexpected input, storage or sales flow in "+name)
        if VERSION not in content:
            raise ValueError("Version mismatch")
        if name.endswith('.html'):
            page = OfflinePage(name)
            page.feed(content)
            page.close()
            if not page.policy or page.refs-page.ids:
                raise ValueError("Missing privacy policy or broken internal link")
            if name=='index.html' and not {'release','compat','report','saveTool','exampleLink'} <= page.ids:
                raise ValueError("Incomplete landing page")
            if name=='River3-Toolkit.html' and not {'guide','support','report','file','verify'} <= page.ids:
                raise ValueError("Incomplete toolbox")
            data[name] = content.encode('utf8')
        else:
            data[name] = b'\xef\xbb\xbf'+content.replace('\n','\r\n').encode('utf8')
    data['SHA256SUMS.txt'] = ''.join(sha(v)+'  '+k+'\n' for k,v in data.items()).encode('utf8')
    return data


def verify(archive, data):
    with zipfile.ZipFile(archive) as z:
        if z.namelist()!=list(data):
            raise ValueError("Unexpected archive contents or duplicate entry")
        for info in z.infolist():
            expected = data[info.filename]
            if info.file_size!=len(expected) or info.is_dir() or info.flag_bits&1 or info.external_attr!=0x20:
                raise ValueError("Unexpected ZIP entry metadata")
            if z.read(info)!=expected:
                raise ValueError("Mismatch with reviewed source")
    return {'archive':archive.name,'bytes':archive.stat().st_size,'sha256':sha(archive.read_bytes()),
            'files':{k:sha(v) for k,v in data.items()},'desktop_included':False,'published':False}


def build(output, data):
    output.mkdir(parents=True,exist_ok=True)
    if output.is_symlink() or any(output.iterdir()):
        raise ValueError("Choose a new or empty output directory")
    archive = output/ARCHIVE
    with zipfile.ZipFile(archive,'x') as z:
        for name,body in data.items():
            info = zipfile.ZipInfo(name, (2026,12,12,0,0,0))
            info.create_system = 0
            info.external_attr = 0x20
            # The bundle is small. STORE gives byte-identical output across zlib releases.
            z.writestr(info,body,compress_type=zipfile.ZIP_STORED)
    report = verify(archive,data)
    with (output/(ARCHIVE+'.sha256')).open('x',encoding='ascii',newline='\n') as f:
        f.write(report['sha256']+'  '+ARCHIVE+'\n')
    return report


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--output',type=Path)
    mode.add_argument('--verify',type=Path)
    args = parser.parse_args()
    files = inputs(PKG)
    result = verify(args.verify,files) if args.verify else build(args.output,files)
    print(json.dumps(result,ensure_ascii=False,indent=2))
