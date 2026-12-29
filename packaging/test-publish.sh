#!/usr/bin/env bash
# CI: 릴리스에 올리는 publish.sh를 시험한다. GitHub 대신 폴더 하나를 릴리스로 쓰는 가짜 gh로 돌려 진짜 릴리스는 건드리지 않는다.
#   packaging/test-publish.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
release=$work/release
export GH_REPO=mojunsul/jojal GITHUB_SHA=0123abc TAG=app-latest MAC_SIGNATURE="고정 서명 (시험)"
export RELEASE=$release CALLS=$work/calls BREAK=

ok() { echo "통과: $*"; }
fail() { echo "::error::실패: $*"; sed 's/^/  | /' "$work/log"; exit 1; }

mkdir "$work/bin"
cat > "$work/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "$*" >> "$CALLS"
[ -z "$BREAK" ] || [[ "$*" != *"$BREAK"* ]] || { echo "가짜 gh: $BREAK 실패" >&2; exit 1; }
case "$1 $2" in
  "release view")
    [ -d "$RELEASE" ] || exit 1
    if [[ "$*" == *--json* ]]; then ls "$RELEASE"; fi ;;
  "release create") mkdir "$RELEASE" ;;
  "release upload")
    for f in "${@:4}"; do if [[ $f != --* ]]; then cp "$f" "$RELEASE/"; fi; done ;;
  "release edit") while [ "$1" != --notes-file ]; do shift; done; cp "$2" "$RELEASE/../notes" ;;
  "release delete-asset") rm "$RELEASE/$4" ;;
  "api -X") ;;
  *) echo "가짜 gh가 모르는 명령: $*" >&2; exit 1 ;;
esac
GH
chmod +x "$work/bin/gh"

dist() { # <판>: 앱 묶기가 만든 파일들
  rm -rf "$work/dist"; mkdir "$work/dist"
  for f in Jojal-mac.dmg Jojal-windows-setup.exe; do echo "$f $1" > "$work/dist/$f"; done
}
publish() { : > "$CALLS"; PATH="$work/bin:$PATH" "$here/publish.sh" "$work/dist" > "$work/log" 2>&1; }
shown() { (cd "$release" && echo *); }
now="Jojal-mac.dmg Jojal-windows-setup.exe SHA256SUMS.txt"
old="Jojal-mac.dmg Jojal-mac.zip Jojal-windows-setup.exe Jojal-windows.zip SHA256SUMS.txt"
old_release() { rm -rf "$release"; mkdir "$release"; for f in $old; do echo "옛 $f" > "$release/$f"; done; }

dist 1
publish || fail "릴리스가 없을 때 올리지 못함"
[ "$(shown)" = "$now" ] || fail "올라간 파일이 다름: $(shown)"
ok "처음이면 릴리스를 만들어 설치 파일을 올림"

old_release; dist 2
publish || fail "옛 .zip이 있는 릴리스에 올리지 못함"
[ "$(shown)" = "$now" ] || fail "남은 파일이 다름: $(shown)"
[ "$(cat "$release/Jojal-mac.dmg")" = "Jojal-mac.dmg 2" ] || fail "새 설치 파일이 아님"
ok "새 설치 파일을 올리고 옛 .zip을 지움"

(cd "$release" && sha256sum --check --quiet SHA256SUMS.txt) || fail "체크섬이 맞지 않음"
[ "$(wc -l < "$release/SHA256SUMS.txt")" = 2 ] || fail "체크섬에 설치 파일이 아닌 것이 있음"
for word in Jojal-mac.dmg Jojal-windows-setup.exe "$GITHUB_SHA" "$MAC_SIGNATURE" "$(head -c 64 "$release/SHA256SUMS.txt")"; do
  grep -qF "$word" "$work/notes" || fail "릴리스 설명에 없음: $word"
done
if grep -q "\.zip" "$work/notes"; then fail "릴리스 설명에 .zip이 나옴"; fi
ok "체크섬과 릴리스 설명에 설치 파일만 나옴"

dist 3
publish || fail "지울 것이 없을 때 실패함"
if grep -q delete-asset "$CALLS"; then fail "지울 것이 없는데 지움"; fi
[ "$(shown)" = "$now" ] || fail "남은 파일이 다름: $(shown)"
ok "다음부터는 지울 것이 없음"

old_release; dist 4
if BREAK="release upload" publish; then fail "올리지 못했는데 넘어감"; fi
[ "$(shown)" = "$old" ] || fail "올리지 못했는데 지운 것이 있음: $(shown)"
ok "올리지 못하면 있던 파일을 지우지 않음"

for missing in Jojal-mac.dmg Jojal-windows-setup.exe; do
  old_release; dist 5; rm "$work/dist/$missing"
  if publish; then fail "$missing 없이 넘어감"; fi
  [ "$(shown)" = "$old" ] && [ "$(cat "$release/Jojal-mac.dmg")" = "옛 Jojal-mac.dmg" ] || fail "$missing 없이 릴리스를 바꿈"
done
ok "설치 파일이 하나라도 없으면 릴리스를 건드리지 않음"
