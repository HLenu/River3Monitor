"""Offline verification for the free package, including negative fixtures."""
import hashlib
import shutil
import tempfile
import unittest
from pathlib import Path
import zipfile

import build_free as kit


class FreeBundle(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="river3 free ")
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name)
        self.pkg = self.tmp/"fixture"
        self.pkg.mkdir()
        for name in kit.FILES.values():
            shutil.copyfile(kit.PKG/name,self.pkg/name)
        self.input = kit.inputs(self.pkg)

    def test_identical_builds_and_chinese_filenames(self):
        a,b = self.tmp/"发布 一",self.tmp/"发布 二"
        first = kit.build(a,self.input)
        second = kit.build(b,self.input)
        self.assertEqual(first,second)
        self.assertEqual((a/kit.ARCHIVE).read_bytes(),(b/kit.ARCHIVE).read_bytes())
        self.assertEqual(first["sha256"],hashlib.sha256((a/kit.ARCHIVE).read_bytes()).hexdigest())
        self.assertFalse(first["desktop_included"])
        self.assertFalse(first["published"])
        self.assertIn("先读我.txt",first["files"])

    def test_no_overwrite(self):
        dest=self.tmp/"busy"
        dest.mkdir()
        f=dest/"private.txt"
        f.write_text("retain",encoding="utf8")
        with self.assertRaises(ValueError):
            kit.build(dest,self.input)
        self.assertEqual(f.read_text("utf8"),"retain")
        self.assertEqual(len(list(dest.iterdir())),1)

    def test_only_explicit_static_files(self):
        (self.pkg/"config.toml").write_text("private",encoding="utf8")
        (self.pkg/"debug.log").write_text("private",encoding="utf8")
        (self.pkg/"operator.html").write_text("private",encoding="utf8")
        self.assertEqual(kit.inputs(self.pkg),self.input)

    def test_archive_contamination_rejected(self):
        for case in ("additional", "path", "edited", "missing"):
            z=self.tmp/(case+".zip")
            with zipfile.ZipFile(z,"x") as out:
                for name,body in self.input.items():
                    if case=="missing" and name=="先读我.txt":
                        continue
                    entry=zipfile.ZipInfo(name)
                    entry.external_attr=0x20
                    out.writestr(entry,body+b"!" if case=="edited" and name=="index.html" else body)
                if case in ("additional","path"):
                    out.writestr("private.log" if case=="additional" else "../extra.txt",b"synthetic")
            with self.subTest(case=case), self.assertRaises(ValueError):
                kit.verify(z,self.input)

    def test_disallow_new_external_resources_and_purchase_paths(self):
        page=self.pkg/"index.html"
        src=page.read_text("utf8")
        for bad in ['<script src="https://example.invalid/assets.js"></script>',
                    '<a href="https://example.invalid/">Unapproved</a>',
                    '<form method="post"></form>', '<input type="password">',
                    '<a href="unreviewed.exe">Install</a>', '<a href="#broken">Bad</a>',
                    '<div id="release"></div>', '<img src="x.png">', '订单', 'localStorage']:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                page.write_text(src+bad,encoding="utf8")
                kit.inputs(self.pkg)

    def test_missing_privacy_constraint_rejected(self):
        page=self.pkg/"River3-Toolkit.html"
        page.write_text(page.read_text('utf8').replace("connect-src 'none'","connect-src 'self'"),encoding="utf8")
        with self.assertRaises(ValueError):
            kit.inputs(self.pkg)

    def test_line_endings_do_not_change_bytes(self):
        for name in kit.FILES.values():
            file=self.pkg/name
            file.write_bytes(file.read_text('utf-8-sig').replace('\n','\r\n').encode('utf-8-sig'))
        self.assertEqual(kit.inputs(self.pkg),self.input)


if __name__=="__main__":
    unittest.main(verbosity=2)
