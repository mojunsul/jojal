#!/usr/bin/env bash
# 서버에 들어가는 것의 지문을 출력한다. 릴리스에 있는 지문과 같으면 새로 올리지 않는다 (publish.sh).
# main에 무엇이 머지됐든 서버에 들어가는 것이 그대로면 서버 PC를 다시 켤 까닭이 없다.
# - 들어가는 것: 서버와 서버가 쓰는 우리 코드, 서버가 쓰는 라이브러리의 판, 빌드 설정, 설치 스크립트와 서비스 파일
# - 빼는 것: 앱 버전 번호(로그에만 나옴), 앱 코드와 앱만 쓰는 라이브러리, 시험, 설명서
set -euo pipefail
cd "$(dirname "$0")/../.."
export LC_ALL=C
tree=$(cargo tree --locked -p jojal-signaling --target x86_64-unknown-linux-musl -e normal,build --prefix none --no-dedupe -f '{p} {f}')
root=$(pwd -P)
# 우리 코드는 판 번호 대신 내용으로 본다. 어느 폴더인지는 cargo가 알려 준다.
mapfile -t ours < <(sed -n "s|^[^(]*($root/\([^)]*\)).*|\1|p" <<<"$tree" | sort -u)
[ "${#ours[@]}" -gt 0 ] || { echo "서버 코드를 찾지 못함" >&2; exit 1; }
git ls-files -- "${ours[@]}" .cargo/config.toml rust-toolchain.toml \
  deploy/signaling/{jojal-server,jojal-signaling.service,package.sh} |
  grep -vE '/(tests|examples|benches)/|\.md$' | sort | xargs -d '\n' sha256sum --
grep -vF "($root/" <<<"$tree" | sort -u
python3 -I - <<'PY'
import json, tomllib
with open("Cargo.toml", "rb") as f:
    cargo = tomllib.load(f)
build = {"release": cargo["profile"]["release"], "edition": cargo["workspace"]["package"]["edition"]}
print(json.dumps(build, sort_keys=True))
PY
