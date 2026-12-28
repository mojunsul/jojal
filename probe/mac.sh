mkdir -p out; ditto -x -k app/app.zip app
A=$PWD/app/Jojal.app; H=$PWD/out/home; L=$H/logs/jojal.log
U=gui/$(id -u); launchctl enable $U/com.apple.notificationcenterui.agent
launchctl load -w /System/Library/LaunchAgents/com.apple.notificationcenterui.plist; sleep 3
cat > nc.applescript <<'S'
-- 글이 들어 있는 알림을 찾아 할 수 있는 일을 적고, 두 번째 인자가 있으면 그 일을 한다
on scan(e, want, act)
  tell application "System Events"
    set t to ""
    try
      repeat with s in (static texts of e)
        set t to t & ((name of s) as text) & " / "
      end repeat
    end try
    if t contains want then
      set r to t & linefeed
      repeat with a in (actions of e)
        set d to ((name of a) as text) & " | " & ((description of a) as text)
        set r to r & "   할 수 있는 일: " & d & linefeed
        if act is not "" and d contains act then
          perform a
          return r & "   눌렀음: " & d
        end if
      end repeat
      return r
    end if
    set r to ""
    try
      repeat with c in (UI elements of e)
        set r to my scan(c, want, act)
        if r is not "" then return r
      end repeat
    end try
    return ""
  end tell
end scan
on run argv
  tell application "System Events" to tell process "NotificationCenter"
    repeat with w in windows
      set r to my scan(w, item 1 of argv, item 2 of argv)
      if r is not "" then return r
    end repeat
  end tell
  return "없음"
end run
S
nc() { osascript nc.applescript "$1" "$2" 2>&1; }
front() { osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'; }
waitnc() { for _ in $(seq 25); do r=$(nc "$1" ""); [ "$r" != 없음 ] && break; sleep .3; done; echo "$r" | head -1; }
say() { echo "=== $*"; }
echo 6 > "$(getconf DARWIN_USER_TEMP_DIR)/jojal-probe-notify"
open -n "$A" --args --home "$H"; sleep 4
say "허용 물음"; screencapture -x out/ask.png; nc "Notifications may" ""; nc "Notifications may" "| Allow"; sleep 1; grep 알림 "$L"
say "앞에 있을 때"; front; waitnc "전화"; screencapture -x out/front.png; grep 알림 "$L" | tail -2
say "뒤에 있을 때"; open -a TextEdit; sleep 3; front; waitnc "전화"; screencapture -x out/back.png; grep 알림 "$L" | tail -2
say "누르기"; nc "전화" "AXPress"; sleep 1.5; front; screencapture -x out/clicked.png; grep 알림 "$L" | tail -2
say "최소화"; osascript -e 'tell application "System Events" to tell process "Jojal" to set value of attribute "AXMinimized" of window 1 to true'
sleep 1; waitnc "전화"; front; screencapture -x out/min.png; nc "전화" "AXPress"; sleep 2; front
osascript -e 'tell application "System Events" to tell process "Jojal" to get value of attribute "AXMinimized" of window 1'
grep 알림 "$L" | tail -3
python3 -m pip install -q --break-system-packages pillow >/dev/null 2>&1
for f in ask front back clicked min; do python3 probe/show.py out/$f.png; done
exit 0
