"""Check the Windows dashboard and tray of the exact extracted app against a fixture pipe only."""
import argparse, ctypes, hashlib, json, os, subprocess, threading, time, uuid
from pathlib import Path
from PIL import Image
import pywintypes, win32con as C, win32file, win32gui, win32pipe, win32process, win32ui
ap=argparse.ArgumentParser()
ap.add_argument('--binary',type=Path,required=True)
ap.add_argument('--sha256',required=True)
ap.add_argument('--minibar', action="store_true")
ap.add_argument('--output',type=Path,required=True)
args=ap.parse_args()
if not __debug__:
    raise ValueError("QA assertions must be enabled")
fixture_exe=args.binary.resolve(strict=True)
assert fixture_exe.name=='river3-desktop.exe'
assert hashlib.sha256(fixture_exe.read_bytes()).hexdigest()==args.sha256.lower()
work=args.output.resolve()
work.mkdir(parents=True,exist_ok=True)
root=work/("fixture-"+uuid.uuid4().hex)
root.mkdir()
config=root/'fixture.toml'
config.write_text("[monitor]\npoll_seconds = 1\n[ui]\nclose_to_tray = true\ntheme = \"dark\"\n",encoding="utf8")
initial=config.read_bytes()
pipe = r"\\.\pipe\river3-monitor-v3-" + hashlib.sha256(str(config).lower().encode()).hexdigest()[:12]
ready = threading.Event()
subscriptions = []
stop = threading.Event()
requests = []


def snapshot():
    primary = dict(device_id="fixture", device_name="Fixture RIVER 3", ts_epoch=time.time(),
                   sample_at_ms=10000, source="ble", source_generation=1, grid="online",
                   observed_grid="online", grid_text="市电正常", fresh=True,
                   offline=False, outage_confirmed=False, soc=72.0, in_w=83.0,
                   out_w=82.0, remain_text="", updated_local="12:00:00")
    return dict(version="3.0.1", pid=231, uptime_secs=10, config_path=str(config),
                primary=primary, extras=[], shutdown=dict(armed=False,
                dry_run=False, grace_seconds=60, cancel_available=False),
                active_source="ble")


def send(h, message):
    win32file.WriteFile(h, (json.dumps(message) + "\n").encode())


def serve(h):
    try:
        _, content = win32file.ReadFile(h, 65536)
        rpc = json.loads(content)
        operation = rpc["request"]["type"]
        requests.append(operation)
        if operation in ("subscribe", "get_status"):
            payload = dict(type="subscribed" if operation == "subscribe" else "status", data=snapshot())
        elif operation in ("query_events", "query_notify_audit"):
            payload = dict(type="events" if operation == "query_events" else "notify_audit", data=[])
        else:
            payload = dict(type="ack", data={"message": ""})
        send(h, dict(id=rpc["id"], ok=True, error=None, payload=payload))
        if operation == "subscribe":
            subscriptions.append(h)
            stop.wait(90)
    except pywintypes.error:
        pass
    finally:
        h.Close()


def listen():
    while not stop.is_set():
        h = win32pipe.CreateNamedPipe(pipe, win32pipe.PIPE_ACCESS_DUPLEX,
            win32pipe.PIPE_TYPE_BYTE | win32pipe.PIPE_READMODE_BYTE | win32pipe.PIPE_WAIT |
            0x8, 255, 65536, 65536, 0, None)  # Reject remote clients.
        ready.set()
        try:
            win32pipe.ConnectNamedPipe(h, None)
        except pywintypes.error as error:
            if error.winerror != 535:
                raise
        threading.Thread(target=serve, args=(h,), daemon=True).start()


threading.Thread(target=listen, daemon=True).start()
assert ready.wait(3)

ctypes.windll.user32.SetProcessDPIAware()
env=dict(os.environ,APPDATA=str(root),LOCALAPPDATA=str(root))
data=dict(exe_sha256=args.sha256.lower(),mode="fixture",requests=requests,screens={})
proc=subprocess.Popen([str(fixture_exe),"--minimized",*(["--minibar"] if args.minibar else []),"--config",str(config)],cwd=root,env=env,stdin=subprocess.DEVNULL)
pid=proc.pid
tray=None
try:
    def windows():
        result = []
        def capture(h, _):
            if win32process.GetWindowThreadProcessId(h)[1] == pid:
                result.append(h)
            return True
        win32gui.EnumWindows(capture, None)
        return result
    def wait_for(probe, timeout=9):
        until = time.monotonic() + timeout
        while time.monotonic() < until:
            result = probe()
            if result:
                return result
            time.sleep(.15)
        return None
    tray = wait_for(lambda: next((h for h in windows()
        if win32gui.GetClassName(h) == "tray_icon_app"), None))
    assert tray and wait_for(lambda: subscriptions), requests
    data["notify_window"] = bool(tray)
    data["entry"] = "live Shell tray notification"
    def main():
        return next((h for h in windows() if win32gui.GetWindowText(h).startswith("River3Monitor V3")
            and win32gui.GetWindowText(h) != "River3Monitor V3 · 悬浮条"
            and win32gui.IsWindowVisible(h)), None)
    time.sleep(1)
    assert main() is None, "root unexpectedly visible before menu"
    win32gui.PostMessage(tray, C.WM_COMMAND, 1001, 0)
    h = wait_for(main, 4)
    assert h, "Show main failed while root was hidden"
    data["menu_show_main"] = True
    def capture_window(hwnd, label):
        time.sleep(.48)
        src_hdc = win32gui.GetWindowDC(hwnd)
        src = win32ui.CreateDCFromHandle(src_hdc)
        dc = src.CreateCompatibleDC()
        w, ht = win32gui.GetClientRect(hwnd)[2:]
        bmp = win32ui.CreateBitmap()
        bmp.CreateCompatibleBitmap(src, w, ht)
        dc.SelectObject(bmp)
        printer = ctypes.windll.user32.PrintWindow
        printer.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
        ok = printer(hwnd, dc.GetSafeHdc(), 2)
        img = Image.frombytes("RGB",(w,ht),bmp.GetBitmapBits(True),"raw","BGRX")
        img.save(work / (label+".png"))
        win32gui.DeleteObject(bmp.GetHandle())
        dc.DeleteDC()
        win32gui.ReleaseDC(hwnd, src_hdc)
        assert ok and any(a != b for a,b in img.getextrema())
        data["screens"][label] = [w,ht]
        return hashlib.sha256(img.tobytes()).hexdigest()
    def title():
        return win32gui.GetWindowText(h)
    # A clean Windows host has no matching task. A machine with a separate
    # installation has a registration that cannot belong to this fixture.
    assert wait_for(lambda: any(mark in title() for mark in ("自启缺失", "自启失效", "自启未知"))
                    and "72%" in title(), 6), title()
    assert "自启已注册" not in title()
    data["fresh"]=title()
    capture_window(h,"fresh")
    def push(ms, fresh, soc=72.0, output=82.0, age=0):
        status=snapshot()
        status["uptime_secs"]=ms//1000 + age
        status["primary"].update(sample_at_ms=ms, fresh=fresh, soc=soc, out_w=output)
        send(subscriptions[-1],dict(event="status_update",**status))
    for i in [11000,12000]:
        push(i,True)
        time.sleep(.44)
    push(12000, False)
    assert wait_for(lambda:"无新样本" in title()),title()
    assert "72%" not in title() and "82W" not in title()
    data["stale"]=title()
    capture_window(h,"stale")
    push(12000, True)
    time.sleep(.5)
    assert "无新样本" in title(),title()
    data["same_sample"]=title()
    push(13000, True)
    assert wait_for(lambda: "72%" in title()),title()
    data["recovered"]=title()
    capture_window(h,"recovered")
    win32gui.PostMessage(h, C.WM_CLOSE, 0, 0)
    assert wait_for(lambda: main() is None, 4), "root failed to return to tray"
    if args.minibar:
        def floating():
            return next((w for w in windows() if win32gui.GetWindowText(w) == "River3Monitor V3 · 悬浮条"
                and win32gui.IsWindowVisible(w)), None)
        floating_hwnd = wait_for(floating, 3)
        assert floating_hwnd and not win32gui.IsWindowVisible(h)
        first = capture_window(floating_hwnd,"mini")
        push(13000, False)
        assert wait_for(lambda: "无新样本" in title(), 4),title()
        time.sleep(.65)
        stale = capture_window(floating_hwnd,"mini-stale")
        assert first != stale, "Floating bar retained an old frame"
        push(13000, True)
        time.sleep(.65)
        assert "无新样本" in title()
        replay = capture_window(floating_hwnd,"mini-replay")
        assert replay == stale, "Replay changed the stale frame"
        push(14000, True, 65, 55)
        assert wait_for(lambda: "65%" in title(), 4),title()
        recovered = capture_window(floating_hwnd,"mini-recovered")
        assert recovered not in (first, stale)
        push(15000, True, 67, 57, age=12)
        assert wait_for(lambda: "67%" in title(), 2), title()
        assert wait_for(lambda: "无新样本" in title(), 6), title()
        assert not win32gui.IsWindowVisible(h)
        expired = capture_window(floating_hwnd,"mini-silent")
        assert expired == stale, "Silent expiry did not hide the last values"
        data["minibar_verified"] = True
    else:
        win32gui.PostMessage(tray, 6002, 2, 0x0202)
        def panel():
            return next((h for h in windows() if win32gui.GetWindowText(h) == "RIVER 3 · 电池"
                and win32gui.IsWindowVisible(h)), None)
        hwnd = wait_for(panel)
        assert hwnd, [(win32gui.GetClassName(h), win32gui.GetWindowText(h)) for h in windows()]
        data["flyout_rect"] = win32gui.GetWindowRect(hwnd)
        first = capture_window(hwnd,"panel")
        push(13000, False)
        assert wait_for(lambda: "无新样本" in title(), 4), title()
        assert panel() == hwnd and not win32gui.IsWindowVisible(h)
        stale = capture_window(hwnd,"panel-stale")
        assert first != stale, "The visible battery panel retained the old frame"
        data["hidden_stale"] = title()
        push(13000, True)
        time.sleep(.8)
        assert panel() == hwnd and "无新样本" in title(), title()
        replay = capture_window(hwnd,"panel-replay")
        assert replay == stale, "Replay changed the stale frame"
        data["hidden_replay"] = title()
        push(14000, True, 65, 55)
        assert wait_for(lambda: "65%" in title() and "55W" in title(), 4), title()
        assert panel() == hwnd
        recovered = capture_window(hwnd,"panel-recovered")
        assert recovered not in (first, stale)
        data["hidden_recovered"] = title()
        # Age is 12 of 15 seconds. With no further IPC events, the hidden
        # parent must expire the frame and the tray label on its own.
        push(15000, True, 67, 57, age=12)
        assert wait_for(lambda: "67%" in title(), 2), title()
        then = time.monotonic()
        assert wait_for(lambda: "无新样本" in title(), 6), title()
        data["silence_seconds"] = round(time.monotonic()-then, 2)
        assert 1.5 <= data["silence_seconds"] <= 5.5
        assert panel() == hwnd and not win32gui.IsWindowVisible(h)
        expired = capture_window(hwnd,"panel-silent")
        assert expired == stale, "Silent expiry did not hide the last values"
        push(30000, True, 63, 39)
        assert wait_for(lambda: "63%" in title(), 3), title()
        data["silent_recovery"] = title()
        data["flyoutEvidence"] = "Hidden parent title and battery panel pixels checked without simulated repaint."
        for i in range(3):
            win32gui.PostMessage(hwnd, C.WM_CLOSE, 0, 0)
            assert wait_for(lambda: panel() is None, 4), "visible panel survived close"
            if i < 2:
                win32gui.PostMessage(tray, 6002, 2, 0x0202)
                hwnd = wait_for(panel, 4)
                assert hwnd, "tray could not reopen panel"
                time.sleep(.5)
        data["three_close_reopen_cycles"] = True
        assert main() is None
        push(31000, True, 71, 47, age=12)
        assert wait_for(lambda: "71%" in title(), 2), title()
        assert wait_for(lambda: "无新样本" in title(), 6), title()
        assert not win32gui.IsWindowVisible(h) and panel() is None
        data["tray_only_silent_expiry"] = title()
        push(47000, True, 69, 43)
        assert wait_for(lambda: "69%" in title() and "43W" in title(), 3), title()
        data["tray_only_recovery"] = title()
    assert set(requests) <= {"subscribe","get_status","query_history","query_events","query_notify_audit"},requests
    win32gui.PostMessage(tray, C.WM_COMMAND, 1008, 0)
    data['close_exit']=proc.wait(timeout=8)
    assert data['close_exit']==0
    data["menu_exit_ui"]=True
    assert config.read_bytes()==initial
    data['configUnchanged']=True
    data['verified']=True
finally:
    stop.set()
    if proc.poll() is None and tray and win32gui.IsWindow(tray) and win32process.GetWindowThreadProcessId(tray)[1]==pid:
        win32gui.PostMessage(tray,C.WM_COMMAND,1008,0)
        proc.wait(timeout=8)
    (work/"dashboard.json").write_text(json.dumps(data,ensure_ascii=False,indent=2),"utf8")
    print(json.dumps(data,ensure_ascii=False))
