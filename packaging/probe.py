"""한 번만: 지금 릴리스에 있는 앱(5acafbf)을 깔고, 이번에 묶은 앱으로 스스로 바뀌는지 본다."""
import os, shutil, subprocess, sys, tempfile, time
from pathlib import Path
HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE / "windows")]
import update_release as u
mac = sys.platform == "darwin"
name = "Jojal-mac.dmg" if mac else "Jojal-windows-setup.exe"
mine = Path(name).resolve()
work = Path(tempfile.mkdtemp()); old, new = work / "old", work / "new"; old.mkdir(); new.mkdir()
def sh(*c): subprocess.run([*map(str, c)], check=True)
base = "https://github.com/mojunsul/jojal/releases/download/app-latest/"
for f in (name, "update.json"): sh("curl", "-fsSL", "-o", old / f, base + f)
print("릴리스의 안내:", (old / "update.json").read_text("utf-8"))
shutil.copy(mine, new / name)
if mac:
    log = Path.home() / "Library/Application Support/jojal/logs/jojal.log"
    exe = Path("/Applications/Jojal.app/Contents/MacOS/Jojal")
    sh("rm", "-rf", "/Applications/Jojal.app")
    sh("hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", work / "d", old / name) if (work / "d").mkdir() is None else None
    sh("ditto", work / "d/Jojal.app", "/Applications/Jojal.app")
else:
    from installed_app import app_list, config, exe, running
    for pid, _ in running(): sh("taskkill", "/F", "/PID", pid)
    log = config / "logs/jojal.log"
    sh(old / name, "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
    print("깔린 옛 앱:", app_list()[0]["DisplayVersion"])
log.unlink(missing_ok=True)
release = u.Release(new)
notice = subprocess.run([sys.executable, HERE / "update-notice.py", new, u.BUILT, u.VERSION], stdout=subprocess.PIPE, check=True).stdout
(new / "update.json").write_bytes(notice)
if mac: sh("open", "-n", "/Applications/Jojal.app", "--args", "--update-from", release.address)
else: subprocess.Popen([exe, "--update-from", release.address], creationflags=subprocess.DETACHED_PROCESS)
text = lambda: log.read_text("utf-8", "replace") if log.exists() else ""
try: u.wait_until("새 앱이 열림", lambda: f"Jojal {u.VERSION} ({u.COMMIT}) 시작" in text() and "지난번 업데이트: 됨" in text(), 150)
finally: print(text())
logs = {p.name: p.read_text("utf-8", "replace") for p in log.parent.glob("jojal*")}
for n, t in sorted(logs.items()): print("──", n, t[:3000], sep="\n")
assert any("Jojal 0.1.0 (2027-01-03 5acafbf) 시작" in t and f"새 버전이 있음: {u.VERSION}" in t for t in logs.values())
if not mac:
    [entry] = app_list(); print("앱 목록:", entry["DisplayVersion"]); assert entry["DisplayVersion"] == u.VERSION
print("통과: 5acafbf에서 이번 앱으로 바뀜")
