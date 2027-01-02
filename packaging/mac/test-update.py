"""CI: 응용 프로그램 폴더의 Jojal을 켜서, 다음 버전으로 스스로 바뀌는지 본다. 안 되는 경우에는 쓰던 앱이 그대로인지 본다.

    python3 packaging/mac/test-update.py <서명까지 마친 Jojal.app>

test-dmg.sh가 마지막에 옮겨 둔 앱을 쓴다. 이 컴퓨터의 Jojal을 정말로 바꾸므로 CI에서만 돌린다.
"""
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1]))
from update_release import NEXT_COMMIT, NEXT_VERSION, Release, make_next, need_key, ok, wait_until

if not os.environ.get("CI"):
    sys.exit("설치한 앱을 실제로 바꾸는 시험이라 CI에서만 돌립니다.")
need_key()
here = Path(__file__).resolve().parent
packaged = Path(sys.argv[1]).resolve()
installed = Path("/Applications/Jojal.app")
data = Path.home() / "Library/Application Support/jojal"
log = data / "logs/jojal.log"
DMG = "Jojal-mac.dmg"
work = Path(tempfile.mkdtemp())


def run(*command, **more):
    return subprocess.run([*map(str, command)], check=True, capture_output=True, text=True, **more)


def codesign(app, *options):
    done = run("codesign", "--display", *options, app)
    return done.stdout + done.stderr


def cdhash(app):
    return [line for line in codesign(app, "--verbose=4").splitlines() if line.startswith("CDHash=")]


def requirement(app):
    return run("codesign", "--display", "--requirements", "-", app).stdout


def running():
    return subprocess.run(["pgrep", "-x", "Jojal"], capture_output=True, text=True).stdout.split()


def open_app(*args, app=installed):
    """Finder에서 여는 것처럼 켜고 창이 뜰 때까지 기다린다."""
    log.unlink(missing_ok=True)
    run("open", "-n", app, "--args", *args)
    says("창을 띄움")
    [pid] = running()
    return pid


def says(what, seconds=60):
    try:
        wait_until(f"로그에 '{what}'", lambda: log.exists() and what in log.read_text("utf-8"), seconds)
    except AssertionError:
        print(log.read_text("utf-8") if log.exists() else "(로그 없음)")
        raise


def close():
    subprocess.run(["pkill", "-x", "Jojal"])
    wait_until("앱이 꺼짐", lambda: not running())


def still_the_same(pid, why):
    time.sleep(2)
    assert running() == [pid], f"{why}: 앱이 꺼짐"
    assert cdhash(installed) == old, f"{why}: 앱이 바뀜"
    run("codesign", "--verify", "--strict", installed)
    assert leftovers() == [], f"{why}: 풀어 둔 앱이 남음"


def leftovers():
    return sorted(p.name for p in installed.parent.glob(".Jojal*"))


def who():
    return hashlib.sha256((data / "identity.key").read_bytes()).hexdigest()


print(run("sw_vers").stdout, subprocess.run(["csrutil", "status"], capture_output=True, text=True).stdout)
assert not running(), "켜져 있는 Jojal이 없어야 함"
old, rights, me = cdhash(installed), requirement(installed), who()
assert old == cdhash(packaged), "설치한 앱이 묶은 앱과 다름"

# 다음 버전: 적힌 버전만 다른 앱을 진짜와 똑같이 서명하고 묶는다.
new_app, folder = work / "Jojal.app", work / "release"
folder.mkdir()
run("ditto", packaged, new_app)
make_next(new_app / "Contents/MacOS/Jojal")
quiet = {**os.environ, "GITHUB_STEP_SUMMARY": "", "GITHUB_OUTPUT": ""}
subprocess.run([here / "sign.sh", new_app], check=True, env=quiet)
subprocess.run([here / "dmg.sh", new_app, folder / DMG], check=True)
good = (folder / DMG).read_bytes()
release = Release(folder)
release.publish()
update = ["--update-from", release.address]

# 완료 조건 4: 서명이 맞지 않거나 파일이 다르면 깔지 않는다.
release.spoil_signature()
pid = open_app(*update)
says("서명이 맞지 않음")
still_the_same(pid, "서명이 다른 안내")
assert DMG not in release.asked, "믿을 수 없는 안내를 보고 설치 파일을 받음"
close()
release.publish()
(folder / DMG).write_bytes(good[:-1] + bytes([good[-1] ^ 1]))
pid = open_app(*update)
says("안내와 다른 파일")
still_the_same(pid, "내용이 다른 파일")
close()
ok("서명이나 내용이 다르면 깔지 않음")

# 완료 조건 5: 받다가 꺼져도 쓰던 앱이 그대로 열리고, 받다 만 파일은 지워진다.
(folder / DMG).write_bytes(good)
release.trickle = True
open_app(*update)
part = data / "update" / f"{DMG}.part"
wait_until("반쯤 받음", lambda: part.exists() and part.stat().st_size > len(good) // 3)
close()
release.trickle = False
pid = open_app()
still_the_same(pid, "받다가 꺼짐")
wait_until("받다 만 파일이 지워짐", lambda: not part.parent.exists())
close()
ok("받다가 꺼져도 쓰던 앱이 그대로 열림")

# 완료 조건 8: 디스크 이미지에서 바로 켠 앱은 바꿀 수 없다고 알린다.
disk = work / "disk"
shutil.copytree(packaged, disk / "Jojal.app", symlinks=True)
run("hdiutil", "create", "-quiet", "-volname", "JojalHere", "-fs", "HFS+", "-srcfolder", disk, work / "here.dmg")
run("hdiutil", "attach", "-nobrowse", "-readonly", work / "here.dmg")
try:
    pid = open_app(*update, app=Path("/Volumes/JojalHere/Jojal.app"))
    says("바꿀 수 없는 자리")
    still_the_same(pid, "디스크 이미지에서 켠 앱")
    close()
finally:
    subprocess.run(["hdiutil", "detach", "-force", "/Volumes/JojalHere"], check=True)
ok("디스크 이미지에서 켠 앱은 바꾸지 않고 알림")

# 완료 조건 2, 3, 8: 다 되면 새 버전으로 다시 열리고, 권한이 걸린 서명 요구사항과 내 정보는 그대로다.
started = time.monotonic()
first = open_app(*update)
wait_until("새 버전이 열림", lambda: running() and first not in running(), 120)
says(f"Jojal {NEXT_VERSION} ({NEXT_COMMIT}) 시작")
says("지난번 업데이트: 됨")
print(f"켜고 나서 새 버전이 열릴 때까지 {time.monotonic() - started:.1f}초 (확인하기 전의 5초 포함)")
assert cdhash(installed) == cdhash(new_app) != old, "새 버전이 깔리지 않음"
run("codesign", "--verify", "--strict", installed)
assert requirement(installed) == rights, "서명 요구사항이 바뀌어 권한을 다시 물음"
marks = run("xattr", "-r", installed).stdout
assert "com.apple.quarantine" not in marks, "인터넷에서 받음 표시가 붙어 '그래도 열기'를 다시 물음"
wait_until("예전 앱과 받은 파일이 지워짐", lambda: not leftovers() and not (data / "update").exists())
assert len(running()) == 1 and who() == me, "업데이트하니 신원이 바뀜"
close()
ok("스스로 새 버전으로 바뀌고 권한과 내 정보는 그대로")
