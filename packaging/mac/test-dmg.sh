#!/usr/bin/env bash
# CI: 받은 사람처럼 Jojal-mac.dmg를 열어 앱을 응용 프로그램 폴더로 옮기고, 열고, 새 판으로 바꾼다.
#   packaging/mac/test-dmg.sh <Jojal-mac.dmg> <서명까지 마친 Jojal.app>
# 이 컴퓨터의 Jojal과 신원을 정말로 만들고 지우므로 CI에서만 돌린다.
set -euo pipefail
[ -n "${CI:-}" ] || { echo "실제로 설치하는 시험이라 CI에서만 돌립니다."; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
dmg=$1 packaged=$2
installed=/Applications/Jojal.app
data="$HOME/Library/Application Support/jojal"
work=$(mktemp -d)
disk=$work/disk
trap 'hdiutil detach -quiet -force "$disk" 2>/dev/null || true' EXIT

ok() { echo "통과: $*"; }
fail() { echo "::error::실패: $*"; exit 1; }
cdhash() { codesign --display --verbose=4 "$1" 2>&1 | sed -n 's/^CDHash=//p'; }
requirement() { codesign --display --requirements - "$1" 2>/dev/null; }
# .dmg를 연 창에서 앱을 응용 프로그램 폴더로 끌어다 놓는 것과 같다. 있던 앱은 "대치"한다.
drag() {
  rm -rf /Applications/Jojal.app
  cp -pR "$disk/Jojal.app" "$disk/응용 프로그램/"
}
quit() { pkill -x Jojal || true; while pgrep -qx Jojal; do sleep 0.2; done; }
wait_file() { for _ in $(seq 60); do if [ -s "$1" ]; then return; fi; sleep 0.5; done; fail "생기지 않음: $1"; }

python3 "$here/../server-is-blocked.py" jojal.mojunsul.com
[ ! -e "$installed" ] && [ ! -e "$data" ] || fail "Jojal을 써 본 적 없는 Mac이어야 함"
codesign --verify --strict "$packaged"

# 완료 조건 1: 열면 앱과 응용 프로그램 폴더가 함께 보이고, 끌어다 놓은 앱이 열린다.
mkdir "$disk"
# 가상 컴퓨터에서는 방금 만든 .dmg를 다른 프로그램이 잠깐 붙들고 있을 때가 있다. 깨진 것이면 몇 번을 해도 열리지 않는다.
for try in 1 2 3 4 5; do
  if hdiutil attach -verify -nobrowse -readonly -mountpoint "$disk" "$dmg"; then break; fi
  [ "$try" -lt 5 ] || fail ".dmg가 열리지 않음"
  sleep 3
done
[ "$(diskutil info "$disk" | sed -n 's/^ *Volume Name: *//p')" = Jojal ] || fail "디스크 이름이 Jojal이 아님"
# 한글 이름은 파일 시스템이 풀어쓰기로 돌려줄 수 있어 모아쓰기로 바꿔 비교한다.
shown=$(python3 -c "
import os, sys, unicodedata
print(', '.join(sorted(unicodedata.normalize('NFC', n) for n in os.listdir(sys.argv[1]) if not n.startswith('.'))))" "$disk")
[ "$shown" = "Jojal.app, 응용 프로그램" ] || fail "보이는 것이 다름: $shown"
[ "$(readlink "$disk/응용 프로그램")" = /Applications ] || fail "응용 프로그램 폴더로 이어지지 않음"
[ -s "$disk/.DS_Store" ] || fail "창 모양(.DS_Store)이 없음"
ok "앱과 응용 프로그램 폴더가 함께 보임"

drag
codesign --verify --strict "$installed" || fail "옮긴 앱의 서명이 깨짐"
"$here/test-app.sh" "$installed"
ok "끌어다 놓은 앱이 열림"

# Finder의 정보 가져오기에 나오는 버전
version=${JOJAL_BUILD%%[ -]*}
shown=$(defaults read "$installed/Contents/Info" CFBundleShortVersionString)
[ "$shown" = "$version" ] || fail "앱에 적힌 버전이 ${version}이 아님: $shown"
ok "정보 가져오기에 나오는 버전: $shown"

# 완료 조건 2: .dmg로 묶어도 서명이 그대로다. 그래야 허용해 둔 마이크와 화면 기록이 이어진다.
[ -n "$(cdhash "$packaged")" ] && [ "$(cdhash "$installed")" = "$(cdhash "$packaged")" ] || fail "묶으면서 앱이 바뀜"
[ "$(requirement "$installed")" = "$(requirement "$packaged")" ] || fail "묶으면서 서명 요구사항이 바뀜"
ok "서명이 묶기 전과 같음"

# 완료 조건 5: 쓰던 앱을 새 판으로 바꿔도 신원과 친구 목록은 그대로다.
open "$installed"
wait_file "$data/identity.key"
sleep 2
quit
echo "시험용 친구 목록" > "$data/friends.json"
before=$(cd "$data" && shasum -a 256 identity.key friends.json)
echo old > "$installed/Contents/Resources/old-build"
drag
[ ! -e "$installed/Contents/Resources/old-build" ] || fail "옛 앱이 남음"
[ "$(cd "$data" && shasum -a 256 identity.key friends.json)" = "$before" ] || fail "새 판으로 바꾸니 내 정보가 바뀜"
rm "$data/friends.json"
key=$(shasum -a 256 < "$data/identity.key")
open "$installed"
sleep 3
pgrep -qx Jojal || fail "새 판이 열리지 않음"
quit
[ "$(shasum -a 256 < "$data/identity.key")" = "$key" ] || fail "새 판을 켜니 신원이 바뀜"
ok "새 판으로 바꿔도 내 정보는 그대로"
