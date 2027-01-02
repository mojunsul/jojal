"""새 버전 안내 파일(update.json)을 만들고 서명한다. 앱(crates/update)이 이것을 읽고 업데이트한다.

    MAC_SIGNING_KEY=… python3 packaging/update-notice.py <설치 파일이 든 폴더> <커밋 시각> <버전 이름> > update.json

- 안내에는 설치 파일의 크기와 SHA-256이 있다. 그래서 안내의 서명 하나로 설치 파일까지 확인된다.
- 서명하는 열쇠는 Mac 앱을 서명하는 MAC_SIGNING_KEY다. 앱에 든 공개키(crates/update/release-key.der)와 맞지 않으면 실패한다.
"""
import base64
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

FILES = ("Jojal-mac.dmg", "Jojal-windows-setup.exe")
PUBLIC = Path(__file__).parents[1] / "crates/update/release-key.der"


def openssl(*args, give=None):
    done = subprocess.run(["openssl", *map(str, args)], input=give, capture_output=True)
    if done.returncode:
        # 열쇠를 읽다가 난 오류에 열쇠의 내용이 섞이지 않게 openssl의 말은 옮기지 않는다.
        sys.exit(f"::error title=업데이트 안내::openssl {args[0]} 실패 (종료 코드 {done.returncode})")
    return done.stdout


def notice(folder, built, label):
    files = {}
    for name in FILES:
        path = folder / name
        if path.exists():
            files[name] = {"size": path.stat().st_size, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
    if not files:
        sys.exit(f"::error title=업데이트 안내::{folder}에 설치 파일이 없습니다.")
    return json.dumps({"app": "jojal", "built": int(built), "label": label, "files": files}, ensure_ascii=False)


def sign(text, key):
    data = text.encode()
    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        # 폴더는 만든 사람만 볼 수 있고, 끝나면 지워진다.
        (work / "key.pem").write_bytes(key)
        (work / "text").write_bytes(data)
        openssl("dgst", "-sha256", "-sign", work / "key.pem", "-out", work / "signature", work / "text")
        openssl("rsa", "-RSAPublicKey_in", "-inform", "DER", "-in", PUBLIC, "-pubout", "-out", work / "public.pem")
        openssl("dgst", "-sha256", "-verify", work / "public.pem", "-signature", work / "signature", work / "text")
        return base64.b64encode((work / "signature").read_bytes()).decode()


def main():
    folder, built, label = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    key = os.environ.get("MAC_SIGNING_KEY", "").strip()
    if not key:
        sys.exit("::error title=업데이트 안내::MAC_SIGNING_KEY가 없어 서명할 수 없습니다.")
    text = notice(folder, built, label)
    print(json.dumps({"signed": text, "signature": sign(text, base64.b64decode(key))}))


if __name__ == "__main__":
    main()
