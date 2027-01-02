"""CI: 설치해 둔 Jojal을 켜서, 다음 버전으로 스스로 바뀌는지 본다. 안 되는 경우에는 쓰던 앱이 그대로인지 본다.

    python packaging/windows/test-update.py <묶을 때 쓴 폴더(target\\installer)>

test-installer.py가 마지막에 설치해 둔 앱을 쓴다. 이 컴퓨터의 Jojal을 정말로 바꾸므로 CI에서만 돌린다.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1]))
from app_window import windows_of
from installed_app import app_list, close, config, digest, exe, running, same_person
from update_release import BUILD, NEXT_BUILD, Release, make_next, need_key, ok, wait_until

if not os.environ.get("CI"):
    sys.exit("설치한 앱을 실제로 바꾸는 시험이라 CI에서만 돌립니다.")
need_key()
built = Path(sys.argv[1]).resolve()
iss = Path(__file__).with_name("jojal.iss")
iscc = Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe"
work = Path(tempfile.mkdtemp())
log, setup_log = config / "logs/jojal.log", config / "logs/update.log"
SETUP = "Jojal-windows-setup.exe"


def text(path):
    return path.read_text("utf-8", "replace") if path.exists() else ""


def open_app(*args):
    """설치한 앱을 켜고 창이 뜰 때까지 기다린다."""
    app = subprocess.Popen([exe, *args], creationflags=subprocess.DETACHED_PROCESS)
    wait_until("창이 뜸", lambda: windows_of(app.pid) == ["Jojal"])
    return app.pid


def says(what, seconds=60):
    try:
        wait_until(f"로그에 '{what}'", lambda: what in text(log), seconds)
    except AssertionError:
        print(text(log), text(setup_log), sep="\n── 설치 기록 ──\n")
        raise


def still_the_same(pid, why):
    time.sleep(2)
    assert running() == [(pid, exe)] and windows_of(pid) == ["Jojal"], f"{why}: 앱이 꺼짐"
    assert digest(exe) == old, f"{why}: 앱이 바뀜"


assert not running(), "켜져 있는 Jojal이 없어야 함"
old = digest(exe)
assert old == digest(built / "Jojal.exe"), "설치한 앱이 묶은 앱과 다름"
me = same_person()

# 다음 버전: 적힌 버전만 다른 앱을 진짜와 똑같이 묶는다.
source, release_folder = work / "next", work / "release"
shutil.copytree(built, source)
release_folder.mkdir()
make_next(source / "Jojal.exe")
subprocess.run(
    [iscc, "/Qp", f"/DSource={source}", f"/DBuild={NEXT_BUILD}", f"/O{release_folder}", iss], check=True
)
good = (release_folder / SETUP).read_bytes()
release = Release(release_folder)
release.publish()
update = ["--update-from", release.address]

# 완료 조건 4: 서명이 맞지 않거나 파일이 다르면 깔지 않는다.
release.spoil_signature()
pid = open_app(*update)
says("서명이 맞지 않음")
still_the_same(pid, "서명이 다른 안내")
assert SETUP not in release.asked, "믿을 수 없는 안내를 보고 설치 파일을 받음"
close(pid)
release.publish()
(release_folder / SETUP).write_bytes(good[:-1] + bytes([good[-1] ^ 1]))
pid = open_app(*update)
says("안내와 다른 파일")
still_the_same(pid, "내용이 다른 파일")
close(pid)
ok("서명이나 내용이 다르면 깔지 않음")

# 완료 조건 5: 받다가 꺼져도 쓰던 앱이 그대로 열리고, 받다 만 파일은 지워진다.
(release_folder / SETUP).write_bytes(good)
release.trickle = True
pid = open_app(*update)
part = config / "update" / f"{SETUP}.part"
wait_until("반쯤 받음", lambda: part.exists() and part.stat().st_size > len(good) // 3)
close(pid)
release.trickle = False
pid = open_app()
still_the_same(pid, "받다가 꺼짐")
wait_until("받다 만 파일이 지워짐", lambda: not part.parent.exists())
close(pid)
ok("받다가 꺼져도 쓰던 앱이 그대로 열림")

# 완료 조건 9: 설치하지 못하면 쓰던 앱이 다시 열리고, 그렇다고 알린다.
with exe.open("rb"):  # 이렇게 열어 두면 실행은 되지만 바꿀 수 없다
    first = open_app(*update)
    wait_until("쓰던 앱이 다시 열림", lambda: [p for p, _ in running() if p != first], 120)
    says("지난번 업데이트: 안 됨")
    assert digest(exe) == old, "설치하지 못했는데 앱이 바뀜"
    [(pid, path)] = running()
    assert path == exe, f"쓰던 앱이 아닌 것이 열림: {path}"
close(pid)
assert same_person() == me, "설치하지 못했는데 신원이나 대화가 바뀜"  # 켜져 있으면 잠긴 파일을 읽을 수 없다
ok("설치하지 못하면 쓰던 앱이 다시 열림")

# 완료 조건 2, 3, 9: 다 되면 새 버전으로 다시 열리고 내 정보는 그대로다.
# 앱이 꺼지는 데 시간이 걸려도 설치 프로그램이 기다린다. 다른 폴더에서 켠 Jojal을 천천히 꺼지는 앱으로 삼는다.
slow_exe = work / "slow/Jojal.exe"
slow_exe.parent.mkdir()
shutil.copy(exe, slow_exe)
slow = subprocess.Popen([slow_exe, "--home", work / "slow/home"], creationflags=subprocess.DETACHED_PROCESS)
# 이 앱도 자기 대화 열쇠를 자격 증명 관리자에 만든다. 다 만든 다음의 목록과 견준다.
wait_until("천천히 꺼질 앱이 뜸", lambda: windows_of(slow.pid) and (work / "slow/home/chats/check").exists())
with_slow = same_person()
assert with_slow[:2] == me[:2] and set(with_slow[2]) > set(me[2]), "다른 폴더에서 켠 앱이 내 정보를 바꿈"
open_app(*update)
wait_until("앱이 스스로 닫힘", lambda: [p for p, _ in running()] == [slow.pid])
time.sleep(8)
assert [p for p, _ in running()] == [slow.pid] and digest(exe) == old, "앱이 다 꺼지기 전에 바꿈"
slow.kill()
started = time.monotonic()
wait_until("새 버전이 열림", lambda: [p for p, _ in running() if p != slow.pid], 120)
print(f"앱이 꺼지고 새 버전이 열릴 때까지 {time.monotonic() - started:.1f}초")
says(f"({NEXT_BUILD}) 시작")
says("지난번 업데이트: 됨")
[(pid, path)] = running()
assert path == exe, f"설치한 앱이 아닌 것이 열림: {path}"
assert digest(exe) == digest(source / "Jojal.exe"), "새 버전이 깔리지 않음"
[entry] = app_list()
assert NEXT_BUILD in entry["DisplayVersion"] and BUILD not in entry["DisplayVersion"], entry["DisplayVersion"]
wait_until("받은 설치 파일이 지워짐", lambda: not (config / "update").exists())
wait_until("창이 뜸", lambda: windows_of(pid) == ["Jojal"])
close(pid)
assert same_person() == with_slow, "업데이트하니 신원이나 대화가 바뀜"
ok("스스로 새 버전으로 바뀌고 내 정보는 그대로")
