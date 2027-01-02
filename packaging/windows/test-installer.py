"""CI: 받은 사람처럼 설치 파일로 설치하고, 시작 메뉴에서 열고, 새 판을 덮어 설치하고, 지운다.

    python packaging/windows/test-installer.py <Jojal-windows-setup.exe> <묶은 Jojal.exe>

이 컴퓨터의 Jojal과 신원을 정말로 만들고 지우므로 CI에서만 돌린다.
"""
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from app_window import windows_of
from installed_app import app_list, close, config, digest, exe, has_key, local, my_info, roaming, running, same_person, wait_until

if not os.environ.get("CI"):
    sys.exit("실제로 설치하고 지우는 시험이라 CI에서만 돌립니다.")
setup, built = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
shortcut = roaming / "Microsoft/Windows/Start Menu/Programs/Jojal.lnk"
icon = local / "jojal/icon.png"
NOTIFY = r"Software\Classes\AppUserModelId\io.github.mojunsul.jojal"
QUIET = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]


def ok(what):
    print("통과:", what, flush=True)


def install():
    return subprocess.run([setup, *QUIET, f"/LOG={log}"], timeout=180).returncode


def uninstall():
    """앱 목록의 "제거"가 부르는 명령을 창 없이 부른다."""
    command = shlex.split(app_list()[0]["UninstallString"], posix=False)
    return subprocess.run([command[0].strip('"'), *command[1:], *QUIET], timeout=180).returncode


def open_from_start_menu():
    os.startfile(shortcut)
    wait_until("시작 메뉴에서 열면 창이 뜸", lambda: any(windows_of(pid) == ["Jojal"] for pid, _ in running()))
    [(pid, path)] = running()
    assert path == exe, f"설치한 앱이 아닌 것이 열림: {path}"
    return pid


def open_for_a_while():
    """창이 뜬 뒤에 신원과 저장한 대화를 여는 일까지 끝나게 잠깐 두었다가 끈다."""
    pid = open_from_start_menu()
    time.sleep(3)
    close(pid)


work = Path(tempfile.mkdtemp())
log = work / "setup.log"
SERVER = "jojal.mojunsul.com"
subprocess.run([sys.executable, Path(__file__).parents[1] / "server-is-blocked.py", SERVER], check=True)
assert not exe.exists() and not config.exists() and not app_list(), "Jojal을 써 본 적 없는 컴퓨터여야 함"

# 완료 조건 3: 설치하면 시작 메뉴에서 열 수 있다.
code = install()
assert code == 0, f"설치 실패 ({code})\n{log.read_text('utf-8', 'replace') if log.exists() else ''}"
assert digest(exe) == digest(built), "설치된 앱이 묶은 앱과 다름"
assert (exe.parent / "THIRD-PARTY-LICENSES.txt").exists(), "오픈소스 라이선스 글이 없음"
assert shortcut.exists(), "시작 메뉴에 없음"
assert not running(), "창 없이 설치했는데 앱이 켜짐"
[entry] = app_list()
print("앱 목록:", {k: entry.get(k) for k in ("DisplayName", "DisplayVersion", "Publisher", "DisplayIcon", "UninstallString")})
assert entry["DisplayName"] == "Jojal", "앱 목록에 나오는 이름이 다름"
version = os.environ["JOJAL_BUILD"].split(" ")[0]
assert entry["DisplayVersion"] == version, f"앱 목록의 버전이 {version}이 아님"
number = version.split("-")[0]
show = "(Get-Item $env:EXE).VersionInfo | ForEach-Object { $_.FileVersion, $_.ProductVersion, [string]$_.FileVersionRaw, [string]$_.ProductVersionRaw }"
about = subprocess.run(["powershell", "-NoProfile", "-Command", show], env={**os.environ, "EXE": str(exe)}, capture_output=True, text=True, check=True)
assert about.stdout.split() == [number, number, f"{number}.0", f"{number}.0"], f"실행 파일 속성의 버전이 다름: {about.stdout.split()}"
pid = open_from_start_menu()
wait_until("신원이 만들어짐", (config / "identity.key").exists)
wait_until("대화를 저장할 곳이 만들어짐", (config / "chats/check").exists)
wait_until("알림에 쓸 이름과 아이콘이 등록됨", lambda: icon.exists() and has_key(NOTIFY))
ok("설치하면 시작 메뉴에서 열림")

# 완료 조건 3, 4: 앱이 켜져 있으면 설치도 지우기도 멈추고, 앱은 그대로 둔다.
before = digest(exe)
assert install() != 0, "앱이 켜져 있는데 덮어 설치함"
assert uninstall() != 0, "앱이 켜져 있는데 지움"
time.sleep(3)
assert running() == [(pid, exe)] and windows_of(pid) == ["Jojal"], "켜져 있던 앱이 꺼짐"
assert digest(exe) == before and shortcut.exists() and len(app_list()) == 1, "멈췄는데 바뀐 것이 있음"
ok("켜져 있으면 설치와 지우기를 멈춤")
close(pid)

# 예전에 받은 .zip에서 꺼내 켜 둔 Jojal도 알아본다.
elsewhere = work / "Jojal/Jojal.exe"
elsewhere.parent.mkdir()
shutil.copy(built, elsewhere)
other = subprocess.Popen([elsewhere, "--home", work / "home"], creationflags=subprocess.DETACHED_PROCESS)
wait_until(".zip에서 꺼낸 앱의 창이 뜸", lambda: windows_of(other.pid))
assert install() != 0, "다른 폴더의 Jojal이 켜져 있는데 설치함"
other.kill()
wait_until("앱이 꺼짐", lambda: not running())
ok("다른 폴더에서 켠 Jojal도 알아봄")

# 완료 조건 3, 5: 판 번호가 같아도 새 파일로 바뀌고, 내 정보는 그대로다.
(config / "friends.json").write_text("시험용 친구 목록", "utf-8")
mine = my_info()
assert len(mine["identity.key"]) > 0
# 열쇠는 신원마다 하나다. 위에서 다른 폴더로 켠 앱의 것도 함께 나온다.
assert mine["chats\\check"] and mine["대화 열쇠"], f"저장한 대화가 시험에 들어 있지 않음: {list(mine)}, {mine['대화 열쇠']}"
print("대화 열쇠:", mine["대화 열쇠"])
with exe.open("ab") as f:
    f.write(b"old build")
assert install() == 0, "덮어 설치하지 못함"
assert digest(exe) == digest(built), "덮어 설치했는데 옛 앱이 남음"
assert len(app_list()) == 1, "앱 목록에 둘이 나옴"
assert my_info() == mine, "덮어 설치하니 내 정보가 바뀜"
(config / "friends.json").unlink()


me = same_person()
open_for_a_while()
assert same_person() == me, "새 판을 켜니 신원이나 대화가 바뀜"
ok("새 판을 덮어 설치해도 내 정보는 그대로")

# 완료 조건 4, 5: 지우면 앱이 남긴 것도 지워지고, 내 정보만 남는다.
(config / "friends.json").write_text("시험용 친구 목록", "utf-8")
mine = my_info()
assert uninstall() == 0, "지우지 못함"
# 지우는 프로그램은 자기 파일을 마지막에 지우느라 끝난 뒤에도 잠깐 더 돈다.
wait_until("설치 폴더가 지워짐", lambda: not exe.parent.exists())
assert not shortcut.exists(), "시작 메뉴에 남음"
assert not app_list(), "앱 목록에 남음"
assert not has_key(NOTIFY), "알림에 쓰던 레지스트리가 남음"
assert not icon.parent.exists(), "알림에 쓰던 아이콘이 남음"
assert my_info() == mine, "지우니 내 정보가 바뀜"
ok("지우면 내 정보만 남음")

# 다시 설치하면 이어서 쓴다.
(config / "friends.json").unlink()
assert install() == 0, "다시 설치하지 못함"
open_for_a_while()
assert same_person() == me, "다시 설치하니 신원이나 대화가 바뀜"
ok("다시 설치하면 같은 신원과 대화로 이어짐")
