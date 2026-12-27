#!/usr/bin/env bash
# Mac: 앱을 늘 같은 자체 서명 인증서로 서명한다. 그래야 macOS가 새 판도 같은 앱으로 보고 허용한 권한을 이어 준다.
#   MAC_SIGNING_KEY=<new-signing-key.sh가 만든 값> packaging/mac/sign.sh <Jojal.app>
# 키가 없으면 임시(ad-hoc) 서명을 하고 경고한다. 키가 있는데 쓸 수 없으면 실패한다.
set -euo pipefail
app=$1
key=$(printf %s "${MAC_SIGNING_KEY:-}" | tr -d '[:space:]')
unset MAC_SIGNING_KEY
# brew의 openssl이 만든 p12는 security가 읽지 못할 수 있어 macOS에 든 것을 쓴다.
openssl=/usr/bin/openssl

report() { # 어떤 서명인지 실행 요약과 릴리스 설명에 알린다
  echo "$1"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "- Mac 서명: $1" >> "$GITHUB_STEP_SUMMARY"; fi
  if [ -n "${GITHUB_OUTPUT:-}" ]; then echo "signature=$1" >> "$GITHUB_OUTPUT"; fi
}
fail() { echo "::error title=Mac 서명::$*"; exit 1; }

if [ -z "$key" ]; then
  echo "::warning title=Mac 임시 서명::MAC_SIGNING_KEY가 없어 임시(ad-hoc) 서명을 합니다. 이 앱으로 바꾸면 화면 기록과 마이크를 다시 허용해야 합니다."
  codesign --force --sign - "$app"
  codesign --verify --strict "$app"
  report "임시 서명 (새 판으로 바꿀 때마다 권한을 다시 허용해야 함)"
  exit
fi

umask 077
work=$(mktemp -d "${TMPDIR:-/tmp}/jojal-sign.XXXXXX")
keychain=$work/sign.keychain-db
cleanup() {
  security delete-keychain "$keychain" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

bad="MAC_SIGNING_KEY를 쓸 수 없습니다. packaging/mac/new-signing-key.sh로 다시 만들어 넣어 주세요."
printf %s "$key" | "$openssl" base64 -d -A > "$work/key.pem" 2>/dev/null || fail "$bad"
unset key
id=$("$openssl" x509 -in "$work/key.pem" -noout -fingerprint -sha1 2>/dev/null | sed 's/.*=//; s/://g' || true)
[ -n "$id" ] || fail "$bad (인증서가 없음)"
# 암호는 이 임시 키체인에만 쓰고 버린다.
pass=$("$openssl" rand -hex 16)
P12_PASS=$pass "$openssl" pkcs12 -export -in "$work/key.pem" -out "$work/key.p12" -passout env:P12_PASS 2>/dev/null ||
  fail "$bad (개인 키가 없거나 인증서와 맞지 않음)"

security create-keychain -p "$pass" "$keychain"
security set-keychain-settings "$keychain"
security unlock-keychain -p "$pass" "$keychain"
security import "$work/key.p12" -k "$keychain" -P "$pass" -T /usr/bin/codesign >/dev/null
# codesign이 창을 띄워 묻지 않고 키를 쓰게 한다.
security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keychain" >/dev/null
# codesign은 검색 목록에 있는 키체인만 본다. 끝나고 키체인을 지우면 목록에서도 빠진다.
list=()
while IFS= read -r line; do
  line=${line#*\"}; list+=("${line%\"*}")
done < <(security list-keychains -d user)
security list-keychains -d user -s "${list[@]}" "$keychain"

codesign --force --timestamp=none --keychain "$keychain" --sign "$id" "$app"
codesign --verify --strict "$app"
requirement=$(codesign --display --requirements - "$app" 2>/dev/null)
echo "$requirement"
if [[ $requirement != *certificate* || $requirement == *cdhash* ]]; then
  fail "인증서로 서명했는데도 요구사항이 이 빌드에만 맞습니다."
fi
report "고정 서명 (인증서 SHA-1 $id)"
