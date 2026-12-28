set -x
mkdir -p out; bash packaging/mac/package.sh | tail -3
A=$PWD/target/Jojal.app; H=$PWD/out/home; L=$H/logs/jojal.log
U=gui/$(id -u); launchctl enable $U/com.apple.notificationcenterui.agent
launchctl load -w /System/Library/LaunchAgents/com.apple.notificationcenterui.plist; sleep 3
cat > nc.applescript <<'S'
on run argv
  set want to item 1 of argv
  set act to item 2 of argv
  tell application "System Events" to tell process "NotificationCenter"
    set r to ""
    repeat with w in windows
      repeat with e in (entire contents of w)
        try
          set t to ""
          repeat with s in (static texts of e)
            set t to t & (value of s) & " / "
          end repeat
          if t contains want then
            repeat with a in (actions of e)
              set r to r & t & " :: " & (name of a) & " (" & (description of a) & ")" & linefeed
            end repeat
            if act is not "" then
              repeat with a in (actions of e)
                if (name of a) contains act or (description of a) is act then
                  perform a
                  return "눌렀음: " & (name of a)
                end if
              end repeat
            end if
          end if
        end try
      end repeat
    end repeat
    return r
  end tell
end run
S
open -n "$A" --args --home "$H"; sleep 5
echo 6 > "$(getconf DARWIN_USER_TEMP_DIR)/jojal-probe-notify"
screencapture -x out/ask.png
osascript nc.applescript "Notifications" ""
osascript nc.applescript "Notifications" "Allow"
sleep 1; cat "$L"
pkill -x Jojal; sleep 1
# 앞에 있을 때: 배너 없음
open -n "$A" --args --home "$H"; sleep 8; cat "$L"; osascript nc.applescript "나래" ""; screencapture -x out/front.png
# 뒤로 보내기
open -a TextEdit; sleep 5; screencapture -x out/back.png; osascript nc.applescript "나래" ""; cat "$L" | tail -4
osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'
osascript nc.applescript "나래" "AXPress"; sleep 1
osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'
screencapture -x out/clicked.png
# 최소화
osascript -e 'tell application "System Events" to tell process "Jojal" to set value of attribute "AXMinimized" of window 1 to true'
sleep 7; screencapture -x out/min.png; tail -4 "$L"
osascript nc.applescript "나래" "AXPress"; sleep 2
osascript -e 'tell application "System Events" to tell process "Jojal" to get value of attribute "AXMinimized" of window 1'
tail -5 "$L"
for f in ask front back clicked min; do bash probe/show.sh out/$f.png; done
exit 0
