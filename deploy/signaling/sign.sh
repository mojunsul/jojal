#!/usr/bin/env bash
# main에서 릴리스에 올리기 직전에만 쓴다: 묶음의 안내에 서명해서 latest-signed.txt를 만든다.
#   MAC_SIGNING_KEY=… sign.sh <package.sh가 만든 폴더> <만든 시각(초)>
# - 첫 줄은 안내(만든 시각, 판, 체크섬, 파일 이름), 둘째 줄은 그 줄의 서명이다.
#   안내에 체크섬이 있어서 서명 하나로 묶음까지 확인된다.
# - 서명하는 열쇠는 앱 업데이트에 쓰는 것과 같다(packaging/update-notice.py).
#   서버 PC의 jojal-server에 든 공개키와 맞지 않으면 실패하고 파일을 남기지 않는다.
set -euo pipefail
dist=$1 built=$2
out=$dist/latest-signed.txt
fail() { rm -f "$out"; echo "::error title=서버 서명::$*"; exit 1; }
key=$(printf %s "${MAC_SIGNING_KEY:-}" | tr -d '[:space:]')
unset MAC_SIGNING_KEY
[ -n "$key" ] || fail "MAC_SIGNING_KEY가 없어 서명할 수 없습니다."

umask 077
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
read -r version sum file < "$dist/latest.txt"
echo "$built $version $sum $file" > "$work/notice"
# 오류에 열쇠의 내용이 섞이지 않게 openssl의 말은 옮기지 않는다.
printf %s "$key" | openssl base64 -d -A > "$work/key.pem" 2>/dev/null || fail "MAC_SIGNING_KEY를 읽을 수 없습니다."
openssl dgst -sha256 -sign "$work/key.pem" -out "$work/signature" "$work/notice" 2>/dev/null ||
  fail "MAC_SIGNING_KEY로 서명할 수 없습니다."
{ cat "$work/notice"; openssl base64 -A -in "$work/signature"; echo; } > "$work/signed"
install -m 0644 "$work/signed" "$out"
# 서버 PC가 확인하는 것과 똑같은 코드로 확인한다.
[ "$(bash "$dist/jojal-server" __verify "$out")" = "$(cat "$work/notice")" ] ||
  fail "서명이 jojal-server에 든 공개키와 맞지 않습니다."
