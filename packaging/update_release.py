"""CI 시험이 함께 쓰는 것: 이 컴퓨터에 띄운 가짜 릴리스와, 그 릴리스에 올릴 다음 버전의 앱.

앱은 릴리스에 올릴 그 실행 파일 그대로 시험한다. 안내의 서명도 진짜 열쇠로 하고 앱이 진짜로 확인한다.
"""
import json
import os
import re
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).parent
BUILD = os.environ["JOJAL_BUILD"]
VERSION, COMMIT, BUILT = BUILD.split(" ")
# 다음 버전. 실행 파일에 적힌 글을 그 자리에서 바꾸므로 길이가 같아야 한다.
NEXT_VERSION, NEXT_COMMIT, NEXT_BUILT = re.sub(r"\d", "9", VERSION), "fffffff", str(int(BUILT) + 3600)
NEXT_BUILD = f"{NEXT_VERSION} {NEXT_COMMIT} {NEXT_BUILT}"
assert len(NEXT_BUILD) == len(BUILD)


def need_key():
    """안내에 서명할 열쇠가 없으면(포크의 PR) 시험을 건너뛴다."""
    if not os.environ.get("MAC_SIGNING_KEY"):
        print("::warning title=업데이트 시험 건너뜀::MAC_SIGNING_KEY가 없어 안내에 서명할 수 없습니다.")
        sys.exit(0)


def ok(what):
    print("통과:", what, flush=True)


def wait_until(what, check, seconds=60):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if check():
            return
        time.sleep(0.25)
    raise AssertionError(f"{seconds}초 안에 되지 않음: {what}")


def make_next(exe):
    """실행 파일에 적힌 버전만 다음 버전으로 바꾼다."""
    data = exe.read_bytes()
    assert BUILD.encode() in data, f"실행 파일에 버전이 없음: {BUILD}"
    exe.write_bytes(data.replace(BUILD.encode(), NEXT_BUILD.encode()))


class Release:
    """폴더 하나를 릴리스처럼 준다. `trickle`이면 설치 파일을 반만 주고 멈춰 있는다."""

    def __init__(self, folder):
        self.folder, self.trickle, self.asked = folder, False, []
        release = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                name = self.path.strip("/")
                release.asked.append(name)
                path = release.folder / name
                if not path.is_file():
                    return self.send_error(404)
                data = path.read_bytes()
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                try:
                    if release.trickle and name != "update.json":
                        self.wfile.write(data[: len(data) // 2])
                        self.wfile.flush()
                        while release.trickle:
                            time.sleep(0.2)
                    else:
                        self.wfile.write(data)
                except OSError:
                    pass  # 받던 앱이 꺼졌다

            def log_message(self, *_):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.address = f"http://127.0.0.1:{server.server_port}/"

    def publish(self, built=NEXT_BUILT):
        """지금 폴더에 있는 설치 파일로 안내를 만들어 서명한다."""
        made = subprocess.run(
            [sys.executable, HERE / "update-notice.py", self.folder, built, NEXT_VERSION],
            stdout=subprocess.PIPE,
            check=True,
        )
        (self.folder / "update.json").write_bytes(made.stdout)

    def spoil_signature(self):
        path = self.folder / "update.json"
        notice = json.loads(path.read_text("utf-8"))
        notice["signed"] = notice["signed"].replace(NEXT_BUILT, str(int(NEXT_BUILT) + 1))
        path.write_text(json.dumps(notice), "utf-8")
