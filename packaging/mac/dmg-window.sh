#!/usr/bin/env bash
# Mac: .dmg를 열었을 때 보이는 창 모양(dmg-window.DS_Store)을 다시 만든다. 창 크기나 아이콘 자리를 바꿀 때만 쓴다.
#   packaging/mac/dmg-window.sh <Jojal.app>
# Finder가 직접 저장하게 하므로, 처음에는 터미널이 Finder를 다뤄도 되는지 macOS가 묻는다.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/jojal-dmg.XXXXXX")
disk=/Volumes/Jojal
trap 'hdiutil detach -quiet "$disk" 2>/dev/null || true; rm -rf "$work"' EXIT
[ ! -e "$disk" ] || { echo "열려 있는 Jojal 디스크를 먼저 추출해 주세요."; exit 1; }

mkdir "$work/disk"
ditto "$1" "$work/disk/Jojal.app"
ln -s /Applications "$work/disk/응용 프로그램"
hdiutil create -quiet -volname Jojal -srcfolder "$work/disk" -fs HFS+ -format UDRW "$work/window.dmg"
hdiutil attach -quiet -noautoopen "$work/window.dmg"
osascript <<'SCRIPT'
tell application "Finder"
  tell disk "Jojal"
    open
    set w to container window
    set current view of w to icon view
    set toolbar visible of w to false
    set statusbar visible of w to false
    set bounds of w to {300, 200, 840, 540}
    set o to icon view options of w
    set arrangement of o to not arranged
    set icon size of o to 112
    set text size of o to 13
    set position of item "Jojal.app" to {150, 150}
    set position of item "응용 프로그램" to {390, 150}
    update without registering applications
    delay 2
    close
  end tell
end tell
SCRIPT
for _ in $(seq 20); do if [ -s "$disk/.DS_Store" ]; then break; fi; sleep 0.5; done
sync
cp "$disk/.DS_Store" "$here/dmg-window.DS_Store"
echo "만들었어요: $here/dmg-window.DS_Store"
