"""Windows-only end-to-end read-only checks against the real desktop binary.
No scheduled task is created/removed. Only generated temporary names are used for
fixtures. Real mode calls the desktop --health path and reads no config contents.
"""
import argparse, ctypes, datetime as dt, hashlib, json, os, subprocess, threading, time, uuid
from pathlib import Path
from PIL import Image
import pywintypes, win32con, win32file, win32gui, win32pipe, win32process, win32ui

ap=argparse.ArgumentParser()
ap.add_argument('--binary',required=True,type=Path)
ap.add_argument('--sha256',required=True)
ap.add_argument('--output',required=True,type=Path)
ap.add_argument('--installed-config',type=Path)
ap.add_argument('--fixture',required=True,choices=['current','missing','missing-task','frozen','replay','denied','waiting','offline','mains','outage','wrong','clock','reconnect'])
ap.add_argument('--duration',type=float,default=6.5)
args=ap.parse_args()
if not __debug__:
    raise ValueError("QA assertions must be enabled")
exe=args.binary.resolve(strict=True)
assert exe.name=='river3-desktop.exe' and hashlib.sha256(exe.read_bytes()).hexdigest()==args.sha256.lower()
root=args.output.resolve()
root.mkdir(parents=True,exist_ok=True)
token=uuid.uuid4().hex
private=root/('独立验收 '+token)
private.mkdir()
case=args.fixture
real=case in ('current','missing-task')
config=args.installed_config.resolve(strict=True) if real else private/'fixture.toml'
if not real:
    config.write_text('# Synthetic, no device or credentials.\n',encoding='utf-8')
pipe=r'\\.\pipe\river3-monitor-v3-'+hashlib.sha256(str(config).lower().encode()).hexdigest()[:12]
ready=threading.Event()
stop=threading.Event()
safe=[]
bad=[]
mode='actual' if real else 'fixture'
start=time.monotonic()
def now_iso(): return dt.datetime.now().astimezone().isoformat(timespec='seconds')

def serve():
    assert not real
    while not stop.is_set():
        h=win32pipe.CreateNamedPipe(pipe, win32pipe.PIPE_ACCESS_DUPLEX,
            win32pipe.PIPE_TYPE_BYTE|win32pipe.PIPE_READMODE_BYTE|win32pipe.PIPE_WAIT|0x8,
            4,65536,65536,0,None)
        ready.set()
        try:
            try:
                win32pipe.ConnectNamedPipe(h,None)
            except pywintypes.error as e:
                if e.winerror!=535: raise
            _,raw=win32file.ReadFile(h,65536)
            msg=json.loads(raw)
            if msg.get('request')!={'type':'get_status'}:
                bad.append('unexpected RPC');continue
            safe.append('get_status')
            n=len(safe)
            ts=time.time()
            age=70 if case=='frozen' else 0
            ms=1000*(n+1)
            if case=='replay': ms=1000
            if case=='reconnect' and 4<=n<=5: ms=4000
            s=dict(device_id='fixture-private-only',device_name='PRIVATE_NOT_FOR_SCREEN',
                ts_epoch=ts+60 if case=='clock' else ts,sample_at_ms=None if case=='waiting' else ms,
                source='ble',source_generation=1,grid='online',
                observed_grid='unknown' if case=='mains' else 'online',
                grid_text='test',fresh=not(case=='reconnect' and n==4),
                offline=case=='offline',outage_confirmed=False,soc=72.0,
                in_w=83.0,out_w=82.0,remain_text='',updated_local='')
            if case=='outage':
                s.update(grid='offline', observed_grid='offline', outage_confirmed=True)
            status=dict(version='fixture',pid=111,uptime_secs=(ms//1000)+age,
                config_path=str(private/'other.toml' if case=='wrong' else config),
                primary=s,extras=[],shutdown=dict(armed=False,dry_run=False,
                grace_seconds=60,cancel_available=False),active_source='ble')
            payload=dict(type='status',data=status)
            reply=dict(id=msg['id'],ok=case!='denied',error='NOT_FOR_SCREEN' if case=='denied' else None,payload=payload)
            win32file.WriteFile(h,(json.dumps(reply)+'\n').encode())
            win32file.FlushFileBuffers(h)
        except pywintypes.error as e:
            if not stop.is_set(): bad.append(str(e.winerror))
        finally: h.Close()
if not real and case!='missing':
    threading.Thread(target=serve,daemon=True).start()
    assert ready.wait(4)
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
cmd=[str(exe),'--health','--config',str(config)]
if case!='current':
    cmd+=['--task-name','River3-Fixture-Missing-'+token]
if case=='replay': cmd+=['--poll-seconds','1']
result={'case':case,'mode':mode,'started':now_iso(),'desktop_sha256':args.sha256.lower(),
        'fixture_requests':safe,'failures':bad,'captures':{}}
if real:
    assert args.installed_config is not None and config.parent!=exe.parent
env=dict(os.environ,APPDATA=str(private),LOCALAPPDATA=str(private))
proc=subprocess.Popen(cmd,cwd=private,env=env,stdin=subprocess.DEVNULL)
hwnd=None
try:
    deadline=time.monotonic()+14
    while proc.poll() is None and time.monotonic()<deadline:
        hwnd=findwin(proc.pid)
        if hwnd: break
        time.sleep(.1)
    assert hwnd,'no candidate window'
    until=time.monotonic()+args.duration
    series={}
    if case in ('reconnect','replay','current'):series[2.5]='-first'
    if case=='reconnect':series.update({5.6:'-before',7.6:'-stale',9.7:'-same'})
    while time.monotonic()<until:
        assert proc.poll() is None and findwin(proc.pid)==hwnd
        for threshold in list(series):
            if time.monotonic()>=until-args.duration+threshold:
                key=case+series.pop(threshold)
                result['captures'][key]=capture(hwnd,key)
        time.sleep(.15)
    result['captures'][case]=capture(hwnd,case)
    assert not bad
    if not real and case!='missing': assert len(safe)>=1
    expected={
        'missing':'监控后台未运行', 'denied':'后台状态无法核实',
        'wrong':'后台状态无法核实', 'clock':'无新样本', 'frozen':'无新样本',
        'mains':'市电状态待确认','outage':'市电中断，请核对供电','offline':'设备离线','waiting':'等待首个样本',
        'replay':'无新样本', 'reconnect':'采样正常，自启缺失',
        'current':'监控运行正常', 'missing-task':'采样正常，自启缺失',
    }[case]
    final_title=result['captures'][case]['window_title']
    assert expected in final_title,(expected,final_title)
    for key in result['captures']:
        assert not any(t in result['captures'][key]['window_title'] for t in ('PRIVATE','fixture-private','NOT_FOR_SCREEN'))
    assert final_title.count('自启缺失') <= 1
    if case in ('reconnect','current','missing-task','outage'):
        assert '3/3' in final_title
        if case=='outage': assert '监控运行正常' not in final_title
    else:
        assert '0/3' in final_title
    if case=='reconnect':
        assert '3/3' in result['captures'][case+'-before']['window_title']
        for stage in ['-same','-stale']:
            assert '无新样本' in result['captures'][case+stage]['window_title']
    if case=='replay':
        assert '1/3' in result['captures'][case+'-first']['window_title']
    result['expected']=expected
    result['verified']=True
finally:
    if hwnd and proc.poll() is None and win32gui.IsWindow(hwnd) and win32process.GetWindowThreadProcessId(hwnd)[1]==proc.pid:
        win32gui.PostMessage(hwnd,win32con.WM_CLOSE,0,0)
    try:
        result['close_exit']=proc.wait(timeout=8)
    finally:
        stop.set()
        result['finished']=now_iso()
        (root/(case+'.json')).write_text(json.dumps(result,ensure_ascii=False,indent=2),encoding='utf-8')
        print(json.dumps(result,ensure_ascii=False))
assert result['close_exit']==0
