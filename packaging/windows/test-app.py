"""CI: 받은 사람처럼 Jojal-windows.zip을 풀어, 터미널 창 없이 앱 창만 뜨는지 본다.

    python packaging/windows/test-app.py <Jojal-windows.zip>
"""
import ctypes
import os
import struct
import subprocess
import sys
import tempfile
import time
import winreg
import zipfile
from ctypes import wintypes
from pathlib import Path

work = Path(tempfile.mkdtemp())
zipfile.ZipFile(sys.argv[1]).extractall(work)
exe, home = work / "Jojal/Jojal.exe", work / "home"

# 실행 파일 머리말의 Subsystem: 2 = 창 프로그램(터미널 없음), 3 = 터미널 프로그램
head = exe.read_bytes()[:4096]
pe = struct.unpack_from("<I", head, 0x3C)[0]
assert struct.unpack_from("<H", head, pe + 24 + 68)[0] == 2, "터미널 창이 뜨는 프로그램으로 빌드됨"

user32, kernel32 = ctypes.WinDLL("user32"), ctypes.WinDLL("kernel32")


def windows_of(pid):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            text = ctypes.create_unicode_buffer(256)
            user32.GetWindowTextW(hwnd, text, 256)
            # 제목 없는 창은 winit이 이벤트를 받으려고 만드는, 화면에 안 보이는 창이다.
            found.extend([text.value] if text.value else [])
        return True

    user32.EnumWindows(each, 0)
    return found


def start(folder, *args):
    return subprocess.Popen([exe, "--home", folder, *args], creationflags=subprocess.DETACHED_PROCESS)


def still_running(p, log):
    """앱이 저절로 꺼졌으면 종료 코드와 로그를 보여 주고 멈춘다."""
    if p.poll() is not None:
        print(log.read_text("utf-8") if log.exists() else "(로그 없음)")
        raise AssertionError(f"앱이 저절로 꺼짐 (종료 코드 {p.returncode & 0xFFFFFFFF:#010x})")


def open_app(folder, title, expect, *args):
    p = start(home, *args)
    log = folder / "logs/jojal.log"
    for _ in range(30):
        time.sleep(1)
        still_running(p, log)
        text = log.read_text("utf-8") if log.exists() else ""
        if "창을 띄움" in text and expect in text and windows_of(p.pid):
            break
    print(f"창: {windows_of(p.pid)}\n{text}")
    assert windows_of(p.pid) == [title], "앱 창 하나만 떠야 함"
    assert expect in text, f"'{expect}'이(가) 로그에 없음"
    return p


# 시험이 실제 서버에 붙지 않게, 워크플로가 이 이름을 이 컴퓨터로 돌려 둔다.
SERVER = "jojal.mojunsul.com"
subprocess.run([sys.executable, Path(__file__).parents[1] / "server-is-blocked.py", SERVER], check=True)
# 설정 없이 정해진 서버로 접속한다. 막아 두었으므로 붙지 못했다는 줄이 나온다.
tried = f"로비 접속 끊김 (wss://{SERVER})"
opened = [
    open_app(home, "Jojal", tried),
    open_app(home / "test-2", "Jojal (시험용 2)", tried, "--test-person"),
]
for p in opened:
    p.kill()

# 알림에 보일 이름과 아이콘을 등록했는지 (README에 적은 자리)
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Classes\AppUserModelId\io.github.mojunsul.jojal") as key:
    name, icon = (winreg.QueryValueEx(key, v)[0] for v in ("DisplayName", "IconUri"))
print(f"알림: {name}, {icon}")
assert name == "Jojal" and Path(icon) == Path(os.environ["LOCALAPPDATA"], "jojal/icon.png") and Path(icon).exists()

# 켤 때 하는 일들이 서로 부딪쳐 꺼지는 일이 없는지, 하나씩 되풀이해 켜 본다 (#164).
STARTS = 15
for i in range(STARTS):
    folder = work / f"again-{i}"
    p = start(folder)
    time.sleep(2)
    still_running(p, folder / "logs/jojal.log")
    p.kill()
print(f"{STARTS}번 되풀이해 켜도 꺼지지 않음")

# 터미널에서 켜면 그 터미널에 글이 나와야 한다 (--bench 같은 개발용 옵션).
# 새 터미널을 만들고, 출력을 돌리지 않은 채로 실행한 뒤 터미널 화면을 읽는다.
kernel32.FreeConsole()
assert kernel32.AllocConsole()
info = subprocess.STARTUPINFO()
subprocess.run([exe, "--version"], check=True, close_fds=True, startupinfo=info)
kernel32.CreateFileW.restype = wintypes.HANDLE
con = kernel32.CreateFileW("CONOUT$", 0xC0000000, 3, None, 3, 0, None)
text, n = ctypes.create_unicode_buffer(400), wintypes.DWORD()
kernel32.ReadConsoleOutputCharacterW(wintypes.HANDLE(con), text, 399, wintypes.DWORD(0), ctypes.byref(n))
kernel32.FreeConsole()
print("터미널에 나온 글:", text.value.split("  ")[0])
assert "jojal-app" in text.value, "터미널에서 켰는데 결과가 나오지 않음"
