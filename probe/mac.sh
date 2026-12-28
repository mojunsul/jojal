set -x
mkdir -p out; sw_vers
A=$PWD/build/Jojal.app; mkdir -p "$A/Contents/MacOS" "$A/Contents/Resources"
sed -e s/@VERSION@/0.1.0/ -e s/@BUILD@/1/ -e s/@MIN_MACOS@/13.0/ packaging/mac/Info.plist > "$A/Contents/Info.plist"
cp crates/app/assets/jojal.icns "$A/Contents/Resources/"
swiftc -o "$A/Contents/MacOS/Jojal" probe/main.swift
codesign --force --sign - "$A"
touch out/log.txt
screencapture -x out/0.png
open -n "$A" --args "$PWD/out/log.txt"
sleep 4; screencapture -x out/1.png; cat out/log.txt
sleep 3
osascript -e 'tell application "System Events" to tell process "NotificationCenter" to get entire contents of windows' > out/ui.txt 2>&1; cat out/ui.txt
osascript -e 'tell application "System Events" to tell process "UserNotificationCenter" to get entire contents of windows' 2>&1 | head -c 2000
plutil -p ~/Library/Preferences/com.apple.ncprefs.plist | grep -B8 -A12 -i jojal
sleep 5; screencapture -x out/2.png; cat out/log.txt
exit 0
