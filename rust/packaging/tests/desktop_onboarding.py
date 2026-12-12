"""Smoke test a new River3Monitor profile in a disposable folder, never the default installation."""
import argparse, ctypes, datetime as dt, hashlib, json, os, subprocess, time, uuid
from pathlib import Path
from PIL import Image
import win32con, win32gui, win32process, win32ui

ap=argparse.ArgumentParser()
ap.add_argument('--binary',required=True,type=Path)
ap.add_argument('--sha256',required=True)
ap.add_argument('--output',required=True,type=Path)
ap.add_argument('--example',required=True,type=Path)
ap.add_argument('--action',choices=['observe','bluetooth','source','support'],default='observe')
ap.add_argument('--point',nargs=2,type=float)
ap.add_argument('--theme',choices=['dark','light'],default='dark')
args=ap.parse_args()
if not __debug__:
    raise ValueError("QA assertions must be enabled")
exe=args.binary.resolve(strict=True)
assert exe.name=='river3-desktop.exe' and hashlib.sha256(exe.read_bytes()).hexdigest()==args.sha256.lower()
example=args.example.read_text(encoding='utf-8')
assert 'auto_shutdown = false' in example and 'source = "auto"' in example
root=args.output.resolve()
root.mkdir(parents=True,exist_ok=True)
private=root/('首次设置 '+uuid.uuid4().hex)
private.mkdir()
config=private/'config.toml'
config.write_text(example.replace('theme = "auto"', 'theme = "'+args.theme+'"'),encoding='utf-8')
baseline=hashlib.sha256(config.read_bytes()).hexdigest()
assert not (private/'river3d.exe').exists()
tray=[None]
ctypes.windll.user32.SetProcessDPIAware()

def findwin(pid):
    result=[]
    def collect(hwnd,_):
        if win32process.GetWindowThreadProcessId(hwnd)[1]!=pid: return True
        if win32gui.GetClassName(hwnd)=='tray_icon_app': tray[0]=hwnd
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

env=dict(os.environ,APPDATA=str(private),LOCALAPPDATA=str(private))
name='first-'+args.theme+'-'+args.action
result={'case':name,'desktop_sha256':args.sha256.lower(),'mode':'fresh profile',
    'started':dt.datetime.now().astimezone().isoformat(timespec='seconds'),'captures':{}}
proc=subprocess.Popen([str(exe),'--config',str(config)],cwd=private,env=env,stdin=subprocess.DEVNULL)
hwnd=None
try:
    deadline=time.monotonic()+14
    while proc.poll() is None and time.monotonic()<deadline:
        hwnd=findwin(proc.pid)
        if hwnd and tray[0]: break
        time.sleep(.12)
    assert hwnd and tray[0],'Expected a visible desktop window and its tray'
    time.sleep(1.6)
    result['captures']['home']=capture(hwnd,name+'-home')
    if args.action!='observe':
        assert args.point and len(args.point)==2
        w,h=win32gui.GetClientRect(hwnd)[2:]
        x,y=(round(a*b) for a,b in zip(args.point,[w,h]))
        assert 10<x<w-10 and 120<y<h-10
        # Only the inspected landing page on this process. Do not start a scan.
        assert findwin(proc.pid)==hwnd
        point=x|(y<<16)
        for event,flag in [(win32con.WM_MOUSEMOVE,0),(win32con.WM_LBUTTONDOWN,1),(win32con.WM_LBUTTONUP,0)]:
            win32gui.PostMessage(hwnd,event,flag,point)
        time.sleep(.7)
        result['captures']['next']=capture(hwnd,name+'-next')
        # The companion OCR check must confirm the next page, not just a changed pixel.
        result['navigationEvidence']='verify PNG text with read-screen.ps1'
    assert hashlib.sha256(config.read_bytes()).hexdigest()==baseline
    result['configUnchanged']=True
finally:
    if proc.poll() is None and tray[0] and win32gui.IsWindow(tray[0]) and win32process.GetWindowThreadProcessId(tray[0])[1]==proc.pid:
        win32gui.PostMessage(tray[0],win32con.WM_COMMAND,1008,0)
    result['close_exit']=proc.wait(timeout=8)
    result['finished']=dt.datetime.now().astimezone().isoformat(timespec='seconds')
    (root/(name+'.json')).write_text(json.dumps(result,ensure_ascii=False,indent=2),encoding='utf-8')
    print(json.dumps(result,ensure_ascii=False))
assert result['close_exit']==0
