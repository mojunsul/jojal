import sys, subprocess, os, time, ctypes, tempfile, pathlib
from ctypes import wintypes
u=ctypes.WinDLL('user32'); H=pathlib.Path('out/home').absolute(); L=H/'logs/jojal.log'
subprocess.run([ 'python','-m','pip','install','-q','pillow'])
from PIL import ImageGrab
def shot(n): pathlib.Path('out').mkdir(exist_ok=True); ImageGrab.grab().save(f'out/{n}.png'); subprocess.run([sys.executable,'probe/show.py',f'out/{n}.png'])
def keys(*k):
    for x in k: u.keybd_event(x,0,0,0)
    for x in reversed(k): u.keybd_event(x,0,2,0)
def fg():
    h=u.GetForegroundWindow(); b=ctypes.create_unicode_buffer(200); u.GetWindowTextW(h,b,200); return b.value
def win(pid):
    r=[]
    @ctypes.WINFUNCTYPE(wintypes.BOOL,wintypes.HWND,wintypes.LPARAM)
    def f(h,_):
        o=wintypes.DWORD(); u.GetWindowThreadProcessId(h,ctypes.byref(o)); b=ctypes.create_unicode_buffer(99); u.GetWindowTextW(h,b,99)
        if o.value==pid and b.value=='Jojal': r.append(h)
        return True
    u.EnumWindows(f,0); return r[0]
# 방해 금지 끄기: 알림 창을 열면 그 단추에 포커스가 있다
keys(0x5B,0x4E); time.sleep(3); keys(0x20); time.sleep(1); keys(0x1B); time.sleep(1)
p=subprocess.Popen(['app/Jojal.exe','--home',str(H)],env={**os.environ,'JOJAL_PROBE_NOTIFY':'8'},creationflags=8)

for _ in range(30):
    time.sleep(1)
    if p.poll() is not None: print('꺼짐',hex(p.returncode&0xffffffff)); break
    try: w=win(p.pid); break
    except IndexError: pass
print(L.read_text('utf-8') if L.exists() else '로그 없음',flush=True); time.sleep(2); print('처음 앞 창:',fg()); u.SetForegroundWindow(w); time.sleep(1); print('앞 창:',fg())

def nth():
    return [l for l in L.read_text('utf-8').splitlines() if '확인용 알림' in l]
def wait_next():
    n=len(nth())
    for _ in range(200):
        if len(nth())>n: break
        time.sleep(.05)
    time.sleep(1.5); print(nth()[-1],flush=True)
def click_toast():
    W,Hh=u.GetSystemMetrics(0),u.GetSystemMetrics(1); u.SetCursorPos(W-200,Hh-110); time.sleep(.3); u.mouse_event(2,0,0,0,0); time.sleep(.05); u.mouse_event(4,0,0,0,0); time.sleep(2)
wait_next(); print('앞에 있을 때, 앞 창:',fg()); shot('front')
u.ShowWindow(w,6); time.sleep(1); wait_next(); print('최소화:',u.IsIconic(w),fg()); shot('back'); click_toast()
print('누른 뒤 최소화:',u.IsIconic(w),'앞 창:',fg()); shot('clicked')
print(L.read_text('utf-8')); p.kill()
