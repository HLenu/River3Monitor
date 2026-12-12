"""Check an existing local shortcut by invoking Windows Shell, then close only its read-only UI."""
import argparse
import ctypes
import datetime as dt
import hashlib
import json
import time
from pathlib import Path
from PIL import Image
import win32api
import win32con
import win32event
import win32gui
import win32process
import win32ui
from win32com.shell import shell, shellcon
from win32com.client import Dispatch

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--sha256", required=True)
parser.add_argument("--shortcut", type=Path, required=True)
parser.add_argument("--installed-config", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
args = parser.parse_args()
exe = args.binary.resolve(strict=True)
link = args.shortcut.resolve(strict=True)
cfg = args.installed_config.resolve(strict=True)
digest = hashlib.sha256(exe.read_bytes()).hexdigest()
if not __debug__ or exe.name != "river3-desktop.exe" or digest != args.sha256.lower():
    raise ValueError("Unexpected desktop executable")
if not link.is_file() or link.suffix != ".lnk" or not cfg.is_file():
    raise ValueError("Missing shortcut or installation")
target = Dispatch("WScript.Shell").CreateShortcut(str(link))
assert Path(target.TargetPath).resolve(strict=True) == exe
assert target.Arguments == '--health --config "' + str(cfg) + '"'
assert Path(target.WorkingDirectory).resolve(strict=True) == exe.parent
root = args.output.resolve()
root.mkdir(parents=True, exist_ok=True)
bad = []
ctypes.windll.user32.SetProcessDPIAware()

def findwin(pid):
    result=[]
    def collect(hwnd,_):
        if win32process.GetWindowThreadProcessId(hwnd)[1]!=pid: return True
        if win32gui.GetClassName(hwnd)=='tray_icon_app': bad.append('unexpected own tray')
        if win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd).startswith('River3Monitor'):
            result.append(hwnd)
        return True
    win32gui.EnumWindows(collect,None)
    return result[0] if result else None

def capture(hwnd,label):
    w,h=win32gui.GetClientRect(hwnd)[2:]
    assert w>=380 and h>=300
    dc0=win32gui.GetWindowDC(hwnd)
    src=win32ui.CreateDCFromHandle(dc0)
    dc=src.CreateCompatibleDC()
    bm=win32ui.CreateBitmap()
    bm.CreateCompatibleBitmap(src,w,h)
    old=dc.SelectObject(bm)
    try:
        pr=ctypes.windll.user32.PrintWindow
        pr.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_uint]
        assert pr(hwnd,dc.GetSafeHdc(),3)
        img=Image.frombytes('RGB',(w,h),bm.GetBitmapBits(True),'raw','BGRX')
        assert any(a!=b for a,b in img.getextrema())
        img.save(root/(label+'.png'))
        return {'width':w,'height':h,'window_title':win32gui.GetWindowText(hwnd)}
    finally:
        dc.SelectObject(old)
        win32gui.DeleteObject(bm.GetHandle())
        dc.DeleteDC()
        win32gui.ReleaseDC(hwnd,dc0)

def now():
    return dt.datetime.now().astimezone().isoformat(timespec="seconds")


result = dict(mode="local shortcut", target_sha256=digest, started=now())
launched = shell.ShellExecuteEx(fMask=shellcon.SEE_MASK_NOCLOSEPROCESS, lpVerb="open",
                                lpFile=str(link), nShow=win32con.SW_SHOWNORMAL)
process = launched["hProcess"]
pid = win32process.GetProcessId(process)
hwnd = None
try:
    until = time.monotonic() + 55
    while time.monotonic() < until:
        assert win32event.WaitForSingleObject(process, 0) == win32con.WAIT_TIMEOUT
        hwnd = findwin(pid)
        if hwnd:
            title = win32gui.GetWindowText(hwnd)
            if all(v in title for v in ("只读检查监控", "监控运行正常", "3/3", "自启已注册")):
                break
        time.sleep(.2)
    assert hwnd and not bad, "The shortcut should have only one read-only window and no tray."
    time.sleep(.5)
    result.update(capture(hwnd, "shortcut-current"))
    assert all(v in result["window_title"] for v in ("只读检查监控", "监控运行正常", "3/3", "自启已注册"))
    result["verified"] = True
finally:
    if hwnd and win32gui.IsWindow(hwnd) and win32process.GetWindowThreadProcessId(hwnd)[1] == pid:
        win32gui.PostMessage(hwnd, win32con.WM_CLOSE, 0, 0)
    try:
        assert win32event.WaitForSingleObject(process, 8000) == win32con.WAIT_OBJECT_0
        result["close_exit"] = win32process.GetExitCodeProcess(process)
    finally:
        win32api.CloseHandle(process)
        result["finished"] = now()
        (root/"shortcut-current.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), "utf8")
        print(json.dumps(result, ensure_ascii=False))
assert result["close_exit"] == 0
