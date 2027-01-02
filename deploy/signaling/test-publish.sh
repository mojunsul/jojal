#!/usr/bin/env bash
# 릴리스에 올리는 publish.sh를 시험한다 (#256). GitHub 대신 폴더 하나를 릴리스로 쓰는 가짜 gh로 돌려 진짜 릴리스는 건드리지 않는다.
#   test-publish.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=/bin/true port=0
# shellcheck source=deploy/signaling/test-release.sh
. "$here/test-release.sh"
work=$(mktemp -d)
export RELEASE=$work/release CALLS=$work/calls BREAK='' GITHUB_OUTPUT=$work/output
export GH_REPO=mojunsul/jojal GITHUB_SHA=0123abc TAG=signaling-latest FORCE=''
MAC_SIGNING_KEY=$(cat "$keys/ours.b64"); export MAC_SIGNING_KEY
A=20260101-aaaaaaa B=20260102-bbbbbbb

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
    if [[ "$*" == *--json* ]]; then (cd "$RELEASE" && ls -t -- *.tar.gz | tail -n +4); fi ;;
  "release create") mkdir "$RELEASE" ;;
  "release download") cat "$RELEASE/source.txt" ;;
  "release upload") for f in "${@:4}"; do if [[ $f != --* ]]; then cp "$f" "$RELEASE/"; fi; done ;;
  "release delete-asset") rm "$RELEASE/$4" ;;
  "release edit" | "api -X") ;;
  *) echo "가짜 gh가 모르는 명령: $*" >&2; exit 1 ;;
esac
GH
chmod +x "$work/bin/gh"

dist() { package "$bin" "$1"; echo "$2" > "$www/source.txt"; } # 판 지문
publish_now() { : > "$CALLS"; : > "$GITHUB_OUTPUT"; PATH="$work/bin:$PATH" "$here/publish.sh" "$www" "$1" > "$work/log" 2>&1; }
result() { grep -qxF "$1" "$GITHUB_OUTPUT" || fail "결과가 $1이어야 함 ($(cat "$GITHUB_OUTPUT"))"; }
shown() { sed -n 1p "$RELEASE/latest-signed.txt" | cut -d' ' -f2; }

dist "$A" 하나
publish_now 1767229200 || fail "처음 올리기"
result published=true; result "version=$A"
[ "$(shown)" = "$A" ] || fail "서명한 안내가 없음"
bash "$keys/jojal-server" __verify "$RELEASE/latest-signed.txt" >/dev/null || fail "올라간 서명이 맞지 않음"
for f in jojal-server latest.txt source.txt "jojal-signaling-$A-x86_64-linux.tar.gz"; do [ -e "$RELEASE/$f" ] || fail "$f가 없음"; done
ok "처음 올리기"

dist "$B" 하나
publish_now 1767315600 || fail "바뀐 것이 없을 때"
result published=false; [ "$(shown)" = "$A" ] || fail "바뀐 것이 없는데 올림"
if grep -qE 'upload|edit|create|delete|api' "$CALLS"; then fail "릴리스를 건드림"; fi
ok "서버에 바뀐 것이 없으면 올리지도 알리지도 않음"

FORCE=true publish_now 1767315600 || fail "손으로 돌리기"
result published=true; [ "$(shown)" = "$B" ] || fail "손으로 돌리면 올려야 함"
ok "손으로 돌리면 늘 올림"

dist "$A" 둘
for key in '' "$(cat "$keys/other.b64")"; do
  if MAC_SIGNING_KEY=$key publish_now 1767402000; then fail "열쇠가 없거나 다른데 올림"; fi
  if grep -qE 'upload|edit|create|delete|api' "$CALLS"; then fail "열쇠가 없거나 다른데 릴리스를 건드림"; fi
done
ok "열쇠가 없거나 다르면 올리지 않음"

# 도중에 끊기면 지문이 옛것이라 다시 돌렸을 때 처음부터 올린다
if BREAK=latest-signed.txt publish_now 1767402000; then fail "올리다 실패했는데 성공이라고 함"; fi
if grep -q published=true "$GITHUB_OUTPUT"; then fail "다 올리지 못했는데 알리려 함"; fi
publish_now 1767402000 || fail "다시 돌리기"
result published=true
[ "$(grep -n 'upload.*jojal-signaling-' "$CALLS" | cut -d: -f1)" -lt "$(grep -n 'upload.*latest-signed.txt' "$CALLS" | cut -d: -f1)" ] || fail "묶음보다 안내를 먼저 올림"
ok "올리다 끊기면 다시 올림"
