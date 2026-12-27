#!/usr/bin/env bash
# CI: Mac 앱 서명을 시험한다. 시험용 키는 돌릴 때마다 새로 만들고 버린다. 실제 키는 쓰지 않는다.
#   packaging/mac/test-sign.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d /tmp/jojal-test-sign.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir "$work/tmp" "$work/bin" "$work/clip"
# 스크립트들이 임시 파일을 여기에 만든다. 끝난 뒤 비어 있어야 한다.
export TMPDIR=$work/tmp
unset MAC_SIGNING_KEY GITHUB_OUTPUT GITHUB_STEP_SUMMARY

ok() { echo "통과: $*"; }
fail() { echo "::error::실패: $*"; if [ -f "$work/log" ]; then sed 's/^/  | /' "$work/log"; fi; exit 1; }

# 클립보드와 브라우저를 흉내 낸다. 클립보드에 넣은 것은 순서대로 clip/1, clip/2, …에 남는다.
cat > "$work/bin/pbcopy" <<SH
#!/bin/sh
n=\$(ls "$work/clip" | wc -l | tr -d ' '); cat > "$work/clip/\$((n + 1))"
SH
printf '#!/bin/sh\necho "$@" >> "%s"\n' "$work/opened" > "$work/bin/open"
chmod +x "$work/bin/pbcopy" "$work/bin/open"

new_key() { # 새 키를 만들어 $key에 둔다
  rm -f "$work/clip"/* "$work/opened"
  echo | PATH="$work/bin:$PATH" "$here/new-signing-key.sh" > "$work/log" 2>&1 || fail "키를 만들지 못함"
  [ -s "$work/clip/1" ] || fail "클립보드에 키가 없음"
  key=$(cat "$work/clip/1")
}
make_app() { # <폴더> <실행하면 나오는 글>: 진짜 앱과 번들 ID가 같은 작은 앱
  mkdir -p "$1/Jojal.app/Contents/MacOS"
  echo "#include <stdio.h>
int main(void) { puts(\"$2\"); }" > "$1/main.c"
  cc -o "$1/Jojal.app/Contents/MacOS/Jojal" "$1/main.c"
  sed -e "s/@VERSION@/0.0.1/" -e "s/@BUILD@/$2/" -e "s/@MIN_MACOS@/11.0/" "$here/Info.plist" > "$1/Jojal.app/Contents/Info.plist"
}
sign() { # <폴더> [키]
  MAC_SIGNING_KEY=${2:-} GITHUB_OUTPUT="$work/output" GITHUB_STEP_SUMMARY="$work/summary" "$here/sign.sh" "$1/Jojal.app" > "$work/log" 2>&1
}
requirement() { codesign --display --requirements - "$1/Jojal.app" 2>/dev/null | sed -n 's/^\(# \)*designated => //p'; }
cdhash() { codesign --display --verbose=4 "$1/Jojal.app" 2>&1 | sed -n 's/^CDHash=//p'; }
# macOS가 하는 일: 허용할 때 적어 둔 옛 앱의 요구사항을 새 앱이 만족하는지 본다.
same_app() { codesign --verify --strict -R "=$(requirement "$1")" "$2/Jojal.app" 2>/dev/null; }
no_leftovers() { # <무엇을 한 뒤>
  [ -z "$(ls -A "$TMPDIR")" ] || fail "$1 임시 파일이 남음: $(ls -A "$TMPDIR")"
  [ "$(security list-keychains -d user)" = "$keychains" ] || fail "$1 키체인 검색 목록이 바뀜"
}
no_key_in_log() { # <무엇을 한 로그>
  if grep -qF -e "${key:0:40}" -e "PRIVATE KEY" "$work/log"; then fail "$1 로그에 키가 나옴"; fi
}
keychains=$(security list-keychains -d user)
for name in one two adhoc1 adhoc2 other broken; do make_app "$work/$name" "$name"; done

new_key
no_key_in_log "키를 만드는"
no_leftovers "키를 만든 뒤"
[ "$(wc -l < "$work/clip/1" | tr -d ' ')" -le 1 ] || fail "붙여 넣을 값이 한 줄이 아님"
last=$(ls "$work/clip" | sort -n | tail -1)
[ "$last" -gt 1 ] && [ ! -s "$work/clip/$last" ] || fail "끝난 뒤 클립보드를 비우지 않음"
grep -q "/settings/secrets/actions/new" "$work/opened" || fail "GitHub 등록 화면을 열지 않음"
ok "키를 화면이나 파일에 남기지 않고 만듦"

sign "$work/one" "$key" || fail "고정 서명"
no_key_in_log "서명"
no_leftovers "서명한 뒤"
grep -q "^signature=고정 서명" "$work/output" || fail "고정 서명이라고 알리지 않음"
sign "$work/two" "$key" || fail "고정 서명"
[ "$("$work/two/Jojal.app/Contents/MacOS/Jojal")" = two ] || fail "서명한 앱이 실행되지 않음"
[ "$(cdhash "$work/one")" != "$(cdhash "$work/two")" ] || fail "시험이 잘못됨: 두 앱이 같음"
echo "  $(requirement "$work/one")"
[ "$(requirement "$work/one")" = "$(requirement "$work/two")" ] || fail "빌드마다 요구사항이 다름"
same_app "$work/one" "$work/two" || fail "새 빌드를 같은 앱으로 보지 않음"
same_app "$work/two" "$work/one" || fail "옛 빌드를 같은 앱으로 보지 않음"
ok "같은 키로 서명한 두 빌드는 같은 앱"

: > "$work/output"
sign "$work/adhoc1" || fail "키 없이 서명"
grep -q "^::warning" "$work/log" || fail "임시 서명인데 경고가 없음"
grep -q "^signature=임시 서명" "$work/output" || fail "임시 서명이라고 알리지 않음"
grep -q "임시 서명" "$work/summary" || fail "실행 요약에 임시 서명이 없음"
sign "$work/adhoc2" || fail "키 없이 서명"
codesign --verify --strict "$work/adhoc1/Jojal.app" || fail "임시 서명이 맞지 않음"
if same_app "$work/adhoc1" "$work/adhoc2"; then fail "시험이 잘못됨: 임시 서명한 두 빌드가 같은 앱"; fi
if same_app "$work/one" "$work/adhoc1"; then fail "임시 서명한 앱이 고정 서명한 앱으로 보임"; fi
ok "키가 없으면 경고를 내고 임시 서명"

for bad in "not-base64!" "$(echo "키가 아님" | base64)" "${key:0:1200}"; do
  : > "$work/output"
  if sign "$work/broken" "$bad"; then fail "망가진 키인데 넘어감"; fi
  grep -q "^::error" "$work/log" || fail "망가진 키라고 알리지 않음"
  if grep -q "^signature=" "$work/output"; then fail "망가진 키인데 서명했다고 알림"; fi
  no_leftovers "망가진 키 뒤"
done
ok "망가진 키면 실패"

# secret에 붙여 넣을 때 줄바꿈이 딸려 와도 된다.
sign "$work/broken" "$key"$'\n' || fail "끝에 줄바꿈이 붙은 키"
same_app "$work/one" "$work/broken" || fail "줄바꿈이 붙은 키로 서명하면 다른 앱"
ok "끝에 줄바꿈이 붙은 키도 됨"

new_key
sign "$work/other" "$key" || fail "다른 키로 서명"
if same_app "$work/one" "$work/other"; then fail "다른 키로 서명한 앱이 같은 앱으로 보임"; fi
ok "다른 키로 서명하면 다른 앱"
