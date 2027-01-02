"""CI 시험이 함께 쓰는 것: 이 컴퓨터에 설치한 Jojal의 자리와 상태."""
import hashlib
import json
import os
import subprocess
import time
import winreg
from pathlib import Path

local, roaming = Path(os.environ["LOCALAPPDATA"]), Path(os.environ["APPDATA"])
exe = local / "Programs/Jojal/Jojal.exe"
config = roaming / "jojal/config"
APP_LIST = r"Software\Microsoft\Windows\CurrentVersion\Uninstall"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def has_key(path, root=winreg.HKEY_CURRENT_USER):
    try:
        winreg.CloseKey(winreg.OpenKey(root, path))
        return True
    except FileNotFoundError:
        return False


def app_list():
    """설정의 앱 목록에 나오는 Jojal 항목들. 모든 사용자용 목록도 본다."""
    found = []
    for root in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        if not has_key(APP_LIST, root):
            continue
        with winreg.OpenKey(root, APP_LIST) as names:
            for i in range(winreg.QueryInfoKey(names)[0]):
                with winreg.OpenKey(names, winreg.EnumKey(names, i)) as key:
                    values = {n: v for n, v, _ in (winreg.EnumValue(key, j) for j in range(winreg.QueryInfoKey(key)[1]))}
                if "jojal" in str(values.get("DisplayName", "")).lower():
                    found.append(values)
    return found


def running():
    """켜져 있는 Jojal.exe들의 (번호, 실행 파일)"""
    ps = "ConvertTo-Json @(Get-Process Jojal -ErrorAction Ignore | Select-Object Id, Path)"
    out = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True, check=True)
    return [(p["Id"], Path(p["Path"])) for p in json.loads(out.stdout or "[]")]


def wait_until(what, check, seconds=30):
    for _ in range(seconds * 2):
        if check():
            return
        time.sleep(0.5)
    raise AssertionError(f"{seconds}초 안에 되지 않음: {what}")


def close(pid):
    subprocess.run(["taskkill", "/F", "/PID", str(pid)], check=True, capture_output=True)
    wait_until("앱이 꺼짐", lambda: not running())


def my_info():
    """신원, 친구 목록, 설정, 저장한 대화의 내용(로그는 뺀다)과 자격 증명 관리자에 든 대화 열쇠의 이름"""
    files = {str(p.relative_to(config)): p.read_bytes() for p in config.rglob("*") if p.is_file() and "logs" not in p.parts}
    # 화면 글이 어느 나라 말이든 열쇠의 이름은 그대로 나온다.
    out = subprocess.run(["cmdkey", "/list"], capture_output=True, check=True).stdout.decode("ascii", "ignore")
    keys = sorted(line.strip() for line in out.splitlines() if "io.github.mojunsul.jojal" in line)
    return {**files, "대화 열쇠": keys}


def same_person():
    """신원과, 저장한 대화를 열 수 있는지 보는 파일. 열쇠를 잃으면 앱이 둘 다 새로 만든다."""
    now = my_info()
    return now["identity.key"], now["chats\\check"], now["대화 열쇠"]
