"""앱을 되풀이해 켜서, 창이 뜬 채로 살아 있는지 본다."""
import ctypes, subprocess, sys, tempfile, time, zipfile
from ctypes import wintypes
from pathlib import Path
work = Path(tempfile.mkdtemp()); zipfile.ZipFile(sys.argv[1]).extractall(work)
exe = work / "Jojal/Jojal.exe"
user32 = ctypes.WinDLL("user32")
def windows_of(pid):
    found = []
    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(h, _):
        o = wintypes.DWORD(); user32.GetWindowThreadProcessId(h, ctypes.byref(o))
        if o.value == pid and user32.IsWindowVisible(h):
            t = ctypes.create_unicode_buffer(256); user32.GetWindowTextW(h, t, 256)
            if t.value: found.append(t.value)
        return True
    user32.EnumWindows(each, 0)
    return found
n = bad = 0
end = time.time() + 420
rnd = 0
while time.time() < end:
    rnd += 1
    home = work / f"h{rnd}"
    apps = []
    for person in (1, 2, 3):
        args = ["--home", home] + (["--test-person"] if person > 1 else [])
        apps.append((person, subprocess.Popen([exe, *args], creationflags=subprocess.DETACHED_PROCESS, stderr=subprocess.DEVNULL)))
        time.sleep(1.5)
    time.sleep(6)
    for person, p in apps:
        n += 1
        code, w = p.poll(), windows_of(p.pid)
        if code is not None or not w:
            bad += 1
            log = (home if person == 1 else home / f"test-{person}") / "logs/jojal.log"
            print(f"BAD round={rnd} person={person} code={code if code is None else hex(code & 0xffffffff)} windows={w}")
            print(log.read_text("utf-8") if log.exists() else "(로그 없음)", flush=True)
        if code is None: p.kill()
print(f"SUMMARY n={n} bad={bad}")
