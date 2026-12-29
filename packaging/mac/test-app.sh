#!/usr/bin/env bash
# CI: 받은 사람처럼 Jojal-mac.zip을 풀거나 이미 설치한 Jojal.app으로, 터미널이 아니라 앱으로 열리는지 본다.
#   packaging/mac/test-app.sh <Jojal-mac.zip 또는 Jojal.app>
set -euo pipefail
work=$(mktemp -d)
case "$1" in
  *.app) app=$1 ;;
  *) ditto -x -k "$1" "$work"; app=$work/Jojal.app ;;
esac
home=$work/home

codesign --verify --strict --verbose=2 "$app"
codesign --display --requirements - --verbose=2 "$app"
plutil -lint "$app/Contents/Info.plist"
plutil -p "$app/Contents/Info.plist"
file "$app/Contents/MacOS/Jojal"
# 로컬 네트워크 권한은 실행 파일의 UUID로 앱을 구별한다.
otool -l "$app/Contents/MacOS/Jojal" | grep -A2 LC_UUID
# 참고: 인터넷에서 받은 앱으로 표시했을 때 Gatekeeper의 판단 (공증이 없어 거절되는 것이 정상)
xattr -w com.apple.quarantine "0081;00000000;Safari;" "$app"
spctl --assess --type execute --verbose=4 "$app" || true
xattr -d com.apple.quarantine "$app"

wait_log() { # <로그 파일> <기다릴 글>
  for _ in $(seq 30); do
    if grep -q "$2" "$1" 2>/dev/null; then grep "$2" "$1"; return; fi
    sleep 1
  done
  echo "'$2'이(가) 나오지 않음: $1"; cat "$1" || true; return 1
}
# 시험이 실제 서버에 붙지 않게, 워크플로가 이 이름을 이 컴퓨터로 돌려 둔다.
server=jojal.mojunsul.com
python3 "$(dirname "$0")/../server-is-blocked.py" "$server"
open -n "$app" --args --home "$home"
wait_log "$home/logs/jojal.log" "창을 띄움"
# 앱 묶음으로 켜면 알림을 Jojal 이름으로 띄울 수 있게 macOS에 묻는다. 여기서 앱이 꺼지지 않아야 한다.
wait_log "$home/logs/jojal.log" "시스템 알림: 허용할지"
# 설정 없이 정해진 서버로 접속한다. 여기서는 막아 두었으므로 붙지 못했다는 줄이 나온다.
tried="로비 접속 끊김 (wss://$server)"
wait_log "$home/logs/jojal.log" "$tried"
# 앱의 "시험용으로 하나 더 열기" 단추가 하는 일
open -n "$app" --args --home "$home" --test-person
wait_log "$home/test-2/logs/jojal.log" "창을 띄움"
wait_log "$home/test-2/logs/jojal.log" "$tried"
pkill -x Jojal
