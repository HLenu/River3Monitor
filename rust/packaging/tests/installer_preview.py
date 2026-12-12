"""Windows GUI smoke test for the Setup *preview*, without running an installation.

Requires an interactive Chinese Windows desktop, Python 3, psutil, Pillow and
pywin32. Pin the installer digest explicitly. Only inspect windows belonging to
this launch. Advance once from Welcome, use the named check button on synthetic
files, then cancel. Never continue past the folder page or touch the live app.
"""
import argparse
import ctypes
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image
import psutil
import win32con
import win32gui
import win32process
import win32ui

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--setup", type=Path, required=True)
parser.add_argument("--sha256", required=True)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument("--legacy-copy", type=Path,
                    help="Optional local V2 history.csv to copy unedited into the disposable test profile")
args = parser.parse_args()
setup = args.setup.resolve(strict=True)
output = args.output.resolve()
digest = hashlib.sha256(setup.read_bytes()).hexdigest()
if not __debug__ or digest != args.sha256.lower() or not setup.name.endswith("-setup.exe"):
    raise ValueError("Pin the exact reviewed Windows setup and enable assertions")
output.mkdir(parents=True, exist_ok=True)
legacy = args.legacy_copy.resolve(strict=True) if args.legacy_copy else None
if legacy:
    assert legacy.is_file() and legacy.name == "history.csv"
    source_hash = hashlib.sha256(legacy.read_bytes()).digest()
ctypes.windll.user32.SetProcessDPIAware()
get_text = ctypes.windll.user32.SendMessageTimeoutW
get_text.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_size_t, ctypes.c_void_p,
                     ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p]
get_text.restype = ctypes.c_ssize_t


def caption(hwnd):
    data = ctypes.create_unicode_buffer(1024)
    if get_text(hwnd, win32con.WM_GETTEXT, len(data), data, 2, 700, None):
        return data.value
    return ""


def visible(parent=None):
    items = []
    def collect(hwnd, _):
        if not win32gui.IsWindowVisible(hwnd):
            return True
        pid = win32process.GetWindowThreadProcessId(hwnd)[1]
        if pid in owned:
            items.append((hwnd, win32gui.GetClassName(hwnd), caption(hwnd)))
        return True
    if parent:
        win32gui.EnumChildWindows(parent, collect, None)
    else:
        win32gui.EnumWindows(collect, None)
    return items


def wait_for(predicate, label, seconds=15):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if launch.poll() is not None:
            raise RuntimeError(f"Setup exited at {label}, code {launch.returncode}")
        owned.update(p.pid for p in psutil.Process(launch.pid).children(recursive=True)
                     if p.name().lower().endswith(".tmp"))
        result = predicate()
        if result:
            return result
        time.sleep(.1)
    raise RuntimeError("Timeout at " + label)


def push(parent, button):
    candidates = [h for h, kind, text in visible(parent)
                  if kind in ("TNewButton", "Button") and text in button and win32gui.IsWindowEnabled(h)]
    assert len(candidates) == 1, (button, [(k, t, win32gui.IsWindowEnabled(h)) for h, k, t in visible(parent) if 'button' in k.lower()])
    assert win32process.GetWindowThreadProcessId(candidates[0])[1] in owned
    win32gui.PostMessage(candidates[0], win32con.BM_CLICK, 0, 0)


def dialog():
    return next((h for h, kind, _ in visible() if kind == "#32770"), None)


def capture(hwnd, label):
    # Capture only the dialog. No desktop, path field or other applications.
    left, top, right, bottom = win32gui.GetWindowRect(hwnd)
    w, h = right - left, bottom - top
    assert 180 < w < 4000 and 65 < h < 2400
    dc0 = win32gui.GetWindowDC(hwnd)
    src = win32ui.CreateDCFromHandle(dc0)
    dc = src.CreateCompatibleDC()
    bm = win32ui.CreateBitmap()
    bm.CreateCompatibleBitmap(src, w, h)
    old = dc.SelectObject(bm)
    try:
        draw = ctypes.windll.user32.PrintWindow
        draw.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
        assert draw(hwnd, dc.GetSafeHdc(), 2)
        image = Image.frombytes("RGB", (w, h), bm.GetBitmapBits(True), "raw", "BGRX")
        assert any(a != b for a, b in image.getextrema())
        image.save(output / (label + ".png"))
    finally:
        dc.SelectObject(old)
        win32gui.DeleteObject(bm.GetHandle())
        dc.DeleteDC()
        win32gui.ReleaseDC(hwnd, dc0)


def cancel():
    notice = dialog()
    if notice and any(text in ("确定", "OK") for _, _, text in visible(notice)):
        push(notice, {"确定", "OK"})
        wait_for(lambda: not dialog(), "dismiss")
    if not wizard or not win32gui.IsWindow(wizard):
        return
    assert win32process.GetWindowThreadProcessId(wizard)[1] in owned
    win32gui.PostMessage(wizard, win32con.WM_CLOSE, 0, 0)
    confirm = wait_for(dialog, "cancel")
    assert "退出安装程序" in " ".join([caption(confirm)] + [t for _, _, t in visible(confirm)])
    push(confirm, {"是(&Y)", "是", "&Yes"})


def snapshot():
    return {str(p.relative_to(folder)): p.read_bytes() if p.is_file() else None
            for p in folder.rglob("*")}


results = []
header = b"ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp\r\n"
sample = b"1765226941,2025-12-09 00:00:00,fixture,ble,1,97,88,89,22,29\r\n"
good = b'[ecoflow]\nsource="heartbeat"\n[safety]\nauto_shutdown=false\ndry_run=true\n'
with tempfile.TemporaryDirectory(prefix="R3-preview-") as tmp:
    folder = Path(tmp).resolve() / "独立升级检查"
    folder.mkdir()
    config = folder / "config.toml"
    history = folder / "logs" / "history.csv"
    history.parent.mkdir()
    wizard = None
    # No silent mode, task selection or automatic install options.
    launch = subprocess.Popen([setup, "/CURRENTUSER", "/NORESTART", "/LANG=chinese",
                               "/SP-", "/DIR=" + str(folder)], cwd=tmp, stdin=subprocess.DEVNULL)
    owned = {launch.pid}
    try:
        wizard = wait_for(lambda: next((h for h, k, t in visible()
                          if k == "TWizardForm" and "睿3" in t), None), "welcome")
        wait_for(lambda: any("欢迎使用" in t for _, _, t in visible(wizard)), "welcome text")
        time.sleep(.36)
        push(wizard, {"下一步(&N) >", "下一步(&N)", "下一步", "下一步(N) >"})
        button = "只读检查升级兼容性"
        wait_for(lambda: any(t == button for _, _, t in visible(wizard)), "directory check")
        checks = [
                ("new", None, None, "此目录未发现旧配置"),
                ("missing-config", None, header + sample, "未找到可读的 config.toml"),
                ("padded", good, header + b"\0"*96 + sample + b"\0"*95 +
                 sample.replace(b"1765226941", b"1765227001"), "配置和历史输入检查通过"),
                ("bad-csv", good, header + sample + b"MARKER_PRIVATE,", "旧历史 CSV 无法完整读取"),
                ("bad-config", b"[MARKER_PRIVATE", header + sample, "无法读取或解析原配置"),
                ("account", good.replace(b"[safety]", b'app_password="dpapi:!!!INVALID!!!"\n[safety]'),
                 header + sample, "受保护信息无法读取")]
        if legacy:
            checks.append(("legacy-copy", good, legacy.read_bytes(), "配置和历史输入检查通过"))
        for label, cfg, body, expected in checks:
            edits = [(k, t) for _, k, t in visible(wizard) if "edit" in k.lower()]
            assert any(Path(t) == folder for k, t in edits), ("Wrong fixture folder", [k for k, _ in edits])
            if cfg is not None:
                config.write_bytes(cfg)
            if body is not None:
                history.write_bytes(body)
            before = snapshot()
            if label == "legacy-copy":
                assert hashlib.sha256(history.read_bytes()).digest() == source_hash
            push(wizard, {button})
            notice = wait_for(dialog, "result " + label, seconds=60)
            time.sleep(.22)
            text = " ".join(t for _, _, t in visible(notice))
            assert expected in text and "MARKER_PRIVATE" not in text and str(folder) not in text, label
            assert ("R3-I40" in text) == (label not in ("padded", "new", "legacy-copy")), label
            assert before == snapshot()
            capture(notice, label)
            push(notice, {"确定", "OK"})
            wait_for(lambda: not dialog(), "dismiss " + label)
            results.append(dict(case=label, expected=expected, matched=True, filesUnchanged=True))
        final = snapshot()
    finally:
        if launch.poll() is None:
            cancel()
        exit_code = launch.wait(timeout=15)
    assert exit_code == 2 and final == snapshot()
assert not folder.exists()
if legacy:
    assert hashlib.sha256(legacy.read_bytes()).digest() == source_hash
record = dict(setup_sha256=digest, mode="interactive preview only", cases=results,
              uneditedLegacyCopyChecked=bool(legacy), temporaryInputsRemoved=True,
              passed=len(results), cancelledBeforeInstall=True, exit_code=exit_code)
(output / "preview.json").write_text(json.dumps(record, indent=2, ensure_ascii=False) + "\n", "utf8")
print(json.dumps(record, ensure_ascii=False))
