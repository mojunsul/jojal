import os, subprocess, sys
from pathlib import Path
M, I = Path("crates/update/src/mac.rs"), Path("packaging/windows/jojal.iss")
MAC = [
    ("그대로", "", ""),
    ("읽기만 되는 자리", 'text.contains("/AppTranslocation/") || ', ""),
    ("서명 확인", '        .args(["--verify", "--strict"])\n', '        .args(["--display"])\n'),
    ("맞바꾸기", "libc::RENAME_SWAP", "0"),
    ("디스크 닫기", "    detach(&disk);\n", ""),
    ("꺼지길 기다리기", 'while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done', ":"),
    ("막힌 것 알아보기", "Some(libc::EPERM)", "Some(libc::EACCES)"),
    ("안 된 것 치우기", "        let _ = remove(&staged);\n", ""),
    ("남은 것 치우기", "    remove(&staged)?;\n", ""),
]
WIN = [
    ("그대로", "", ""),
    ("꺼지길 기다리기", "    while JojalIsRunning do\n    begin\n      if GetTick", "    while False do\n    begin\n      if GetTick"),
    ("다시 열기", "if not Exec(Exe, '', '', SW_SHOWNORMAL", "if False and not Exec(Exe, '', '', SW_SHOWNORMAL"),
    ("묻지 않기", "'{param:UPDATE|0}') = '1'", "'{param:UPDATE|0}') = '2'"),
]
def setup():
    iscc = Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe"
    subprocess.run([iscc, "/Qp", "/DBuild=" + os.environ["JOJAL_BUILD"], I], check=True)
    subprocess.run(["taskkill", "/F", "/IM", "Jojal.exe"], capture_output=True)
    subprocess.run(["Jojal-windows-setup.exe", "/VERYSILENT", "/SUPPRESSMSGBOXES"], check=True)
mac = sys.argv[1] == "mac"
path = M if mac else I
keep = path.read_bytes().decode("utf-8")
if not mac:
    setup()
    app = subprocess.Popen([Path(os.environ["LOCALAPPDATA"]) / "Programs/Jojal/Jojal.exe"])
    import time; time.sleep(5); app.kill(); app.wait()
for name, a, b in MAC if mac else WIN:
    text = keep.replace("\r\n", "\n")
    assert not a or text.count(a) == 1, name
    path.write_text(text.replace(a, b) if a else text, "utf-8")
    command = ["cargo", "test", "-p", "jojal-update", "--lib"] if mac else [sys.executable, "packaging/windows/test-update.py", "target/installer"]
    try:
        done = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=400)
        code, out = done.returncode, done.stdout + done.stderr
    except subprocess.TimeoutExpired as e:
        code, out = "멈춤", ""
    told = [l for l in out.splitlines() if l.endswith("FAILED") or "AssertionError" in l or l.startswith("error") or "통과" in l]
    print("결과:", name, "통과" if code == 0 else f"잡음 ({code})", told[-4:], flush=True)
    path.write_text(keep, "utf-8")
    if not mac: setup()
