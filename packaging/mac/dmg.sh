#!/usr/bin/env bash
# Mac: 서명까지 마친 Jojal.app을 받을 파일(.dmg)로 묶는다. 열면 앱과 응용 프로그램 폴더가 나란히 보인다.
#   packaging/mac/dmg.sh <Jojal.app> <Jojal-mac.dmg>
# 앱은 건드리지 않고 그대로 넣는다. 서명이 바뀌면 허용해 둔 마이크와 화면 기록을 다시 물어보게 된다.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
app=$1 dmg=$2
codesign --verify --strict "$app"

work=$(mktemp -d "${TMPDIR:-/tmp}/jojal-dmg.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/disk"
ditto "$app" "$work/disk/Jojal.app"
ln -s /Applications "$work/disk/응용 프로그램"
# 창 크기와 두 아이콘의 자리. Finder가 저장한 것이고 dmg-window.sh로 다시 만든다.
cp "$here/dmg-window.DS_Store" "$work/disk/.DS_Store"

# 가상 컴퓨터에서는 방금 만든 디스크를 다른 프로그램이 잠깐 붙들어 "Resource busy"로 실패할 때가 있다.
for try in 1 2 3 4 5; do
  if hdiutil create -quiet -volname Jojal -srcfolder "$work/disk" -fs HFS+ -format ULMO -ov "$dmg"; then
    ls -l "$dmg"
    exit
  fi
  echo "디스크를 만들지 못함 ($try번째). 잠시 뒤 다시 합니다."
  sleep 3
done
exit 1
