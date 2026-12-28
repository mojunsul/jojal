set -x
mkdir -p out
A=$PWD/build/Jojal.app; mkdir -p "$A/Contents/MacOS" "$A/Contents/Resources"
sed -e s/@VERSION@/0.1.0/ -e s/@BUILD@/1/ -e s/@MIN_MACOS@/13.0/ packaging/mac/Info.plist > "$A/Contents/Info.plist"
cp crates/app/assets/jojal.icns "$A/Contents/Resources/"
swiftc -o "$A/Contents/MacOS/Jojal" probe/main.swift
codesign --force --sign - "$A"
touch out/log.txt
launchctl list | grep -i notif
launchctl print-disabled gui/$(id -u) | grep -i notif
launchctl enable gui/$(id -u)/com.apple.notificationcenterui.agent
launchctl enable gui/$(id -u)/com.apple.notificationcenterui
launchctl load -w /System/Library/LaunchAgents/com.apple.notificationcenterui.plist
launchctl kickstart gui/$(id -u)/com.apple.notificationcenterui.agent
sleep 3
launchctl list | grep -i notif
open -n "$A" --args "$PWD/out/log.txt"
sleep 4; screencapture -x out/1.png; cat out/log.txt
osascript -e 'tell application "System Events" to get name of every process'
osascript -e 'tell application "System Events" to get name of every process whose name contains "otific"'
cat > ui.applescript <<'S'
on dump(e, d)
  tell application "System Events"
    set out to ""
    try
      set out to d & (role of e as text) & " | " & (name of e as text) & " | " & (description of e as text) & " | " & ((position of e) as text) & linefeed
    end try
    try
      repeat with c in (UI elements of e)
        set out to out & my dump(c, d & "  ")
      end repeat
    end try
  end tell
  return out
end dump
tell application "System Events"
  set r to ""
  repeat with p in (every process whose name contains "otific" or name contains "알림")
    repeat with w in windows of p
      set r to r & (name of p) & linefeed & my dump(w, " ")
    end repeat
  end repeat
end tell
return r
S
osascript ui.applescript
bash probe/show.sh out/1.png
exit 0
