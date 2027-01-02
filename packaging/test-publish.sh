#!/usr/bin/env bash
# CI: 릴리스에 올리는 publish.sh를 시험한다. GitHub 대신 폴더 하나를 릴리스로 쓰는 가짜 gh로 돌려 진짜 릴리스는 건드리지 않는다.
#   packaging/test-publish.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
release=$work/release
export GH_REPO=mojunsul/jojal GITHUB_SHA=0123abcdef0123 TAG=app-latest MAC_SIGNATURE="고정 서명 (시험)"
export RELEASE=$release CALLS=$work/calls TAGS=$work/tags BREAK=
mkdir "$TAGS"
# 진짜 열쇠 대신 여기서 만든 것을 쓴다. 앱에 든 공개키도 이것으로 바꾼 사본으로 시험한다.
new_key() { # <이름>: 열쇠를 만들어 MAC_SIGNING_KEY와 같은 모양으로 <이름>.b64에 둔다
  openssl genrsa -out "$work/$1.pem" 2048 2>/dev/null
  openssl base64 -A -in "$work/$1.pem" > "$work/$1.b64"
}
new_key ours; new_key other
mkdir -p "$work/repo/packaging" "$work/repo/crates/update"
cp "$here/publish.sh" "$here/update-notice.py" "$work/repo/packaging/"
openssl rsa -in "$work/ours.pem" -RSAPublicKey_out -outform DER -out "$work/repo/crates/update/release-key.der" 2>/dev/null
MAC_SIGNING_KEY=$(cat "$work/ours.b64")
export MAC_SIGNING_KEY JOJAL_BUILD="0.1.7 0123abc 1767340000"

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
  # 진짜처럼 같은 이름의 태그는 두 번 만들지 못한다.
  "api repos/$GH_REPO/git/refs")
    [ "$3 $5 ${4%%/v*}" = "-f -f ref=refs/tags" ] || { echo "가짜 gh: 태그가 아님: $*" >&2; exit 1; }
    tag=$TAGS/${4##*/}
    [ ! -e "$tag" ] || { echo "Reference already exists"; exit 1; }
    echo "${6#sha=}" > "$tag" ;;
  "api repos/$GH_REPO/git/ref/tags/"*) cat "$TAGS/${2##*/}" ;;
  *) echo "가짜 gh가 모르는 명령: $*" >&2; exit 1 ;;
esac
GH
chmod +x "$work/bin/gh"

dist() { # <판>: 앱 묶기가 만든 파일들
  rm -rf "$work/dist"; mkdir "$work/dist"
  for f in Jojal-mac.dmg Jojal-windows-setup.exe; do echo "$f $1" > "$work/dist/$f"; done
}
publish() { : > "$CALLS"; PATH="$work/bin:$PATH" "$work/repo/packaging/publish.sh" "$work/dist" > "$work/log" 2>&1; }
shown() { (cd "$release" && echo *); }
now="Jojal-mac.dmg Jojal-windows-setup.exe SHA256SUMS.txt update.json"
old="Jojal-mac.dmg Jojal-mac.zip Jojal-windows-setup.exe Jojal-windows.zip SHA256SUMS.txt"
old_release() { rm -rf "$release"; mkdir "$release"; for f in $old; do echo "옛 $f" > "$release/$f"; done; }

dist 1
publish || fail "릴리스가 없을 때 올리지 못함"
[ "$(shown)" = "$now" ] || fail "올라간 파일이 다름: $(shown)"
ok "처음이면 릴리스를 만들어 설치 파일을 올림"

[ "$(cd "$TAGS" && grep . *)" = "$GITHUB_SHA" ] && [ -e "$TAGS/v0.1.7" ] || fail "태그가 다름: $(cd "$TAGS" && grep -H . *)"
first=$(grep -nE "git/refs |release (create|upload|edit)" "$CALLS" | head -1)
[[ $first == *"git/refs -f ref=refs/tags/v0.1.7"* ]] || fail "올리기 전에 태그를 만들지 않음: $first"
ok "올리기 전에 번호를 태그로 맡아 둠"

grep -q -- "release edit app-latest --title Jojal 0.1.7 (시험판) " "$CALLS" || fail "릴리스 제목에 번호가 없음: $(grep "release edit" "$CALLS")"
ok "릴리스 제목에 번호가 나옴"

old_release; dist 2
publish || fail "옛 .zip이 있는 릴리스에 올리지 못함"
[ "$(shown)" = "$now" ] || fail "남은 파일이 다름: $(shown)"
[ "$(cat "$release/Jojal-mac.dmg")" = "Jojal-mac.dmg 2" ] || fail "새 설치 파일이 아님"
ok "새 설치 파일을 올리고 옛 .zip을 지움"

(cd "$release" && sha256sum --check --quiet SHA256SUMS.txt) || fail "체크섬이 맞지 않음"
[ "$(wc -l < "$release/SHA256SUMS.txt")" = 2 ] || fail "체크섬에 설치 파일이 아닌 것이 있음"
for word in "버전 0.1.7" Jojal-mac.dmg Jojal-windows-setup.exe "$GITHUB_SHA" "$MAC_SIGNATURE" "$(head -c 64 "$release/SHA256SUMS.txt")"; do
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

old_release; dist 6
publish || fail "안내와 함께 올리지 못함"
python3 - "$release/update.json" "$work" <<'PY' || fail "안내가 다름"
import base64, hashlib, json, sys
from pathlib import Path
outer, work = json.loads(Path(sys.argv[1]).read_text()), Path(sys.argv[2])
notice = json.loads(outer["signed"])
assert (notice["app"], notice["built"], notice["label"]) == ("jojal", 1767340000, "0.1.7"), notice
assert sorted(notice["files"]) == ["Jojal-mac.dmg", "Jojal-windows-setup.exe"]
for name, about in notice["files"].items():
    file = (work / "release" / name).read_bytes()
    assert about == {"size": len(file), "sha256": hashlib.sha256(file).hexdigest()}, name
(work / "text").write_bytes(outer["signed"].encode())
(work / "signature").write_bytes(base64.b64decode(outer["signature"]))
PY
openssl rsa -in "$work/ours.pem" -pubout -out "$work/ours.pub" 2>/dev/null
openssl dgst -sha256 -verify "$work/ours.pub" -signature "$work/signature" "$work/text" >/dev/null || fail "안내의 서명이 맞지 않음"
ok "안내에 설치 파일의 크기와 체크섬이 서명돼 있음"

# 안내가 먼저 올라가면 아직 없는 파일을 받으라고 하게 된다.
last=$(grep "release upload" "$CALLS" | tail -1)
[[ $last == *update.json* && $last != *Jojal-* ]] || fail "안내를 맨 마지막에 따로 올리지 않음: $last"
ok "설치 파일이 다 올라간 다음에 안내를 올림"

refuses() { # <까닭>: 올리지 않고 멈추고, 있던 릴리스를 건드리지 않아야 한다
  if publish; then fail "$1 넘어감"; fi
  [ "$(shown)" = "$old" ] && [ "$(cat "$release/Jojal-mac.dmg")" = "옛 Jojal-mac.dmg" ] || fail "$1 릴리스를 바꿈"
  if grep -qF "$(head -c 40 "$work/ours.b64")" "$work/log"; then fail "열쇠가 기록에 나옴"; fi
}
old_release; dist 7
MAC_SIGNING_KEY='' refuses "서명할 열쇠가 없는데"
MAC_SIGNING_KEY=$(cat "$work/other.b64") refuses "앱에 든 공개키와 다른 열쇠인데"
MAC_SIGNING_KEY=깨짐 refuses "열쇠를 읽을 수 없는데"
ok "서명할 수 없으면 릴리스를 건드리지 않음"

for wrong in "" "0.1.7" "0.1.7 0123abc" "0.1.7 0123abc 어제" "0.1.7-test 0123abc 1767340000" "0.1.7 fffffff 1767340000"; do
  JOJAL_BUILD=$wrong refuses "올릴 번호가 아닌데 ('$wrong')"
done
ok "시험용이거나 번호를 모르면 올리지 않음"

[ "$(ls "$TAGS")" = v0.1.7 ] || fail "올리지 않은 번호의 태그가 생김: $(ls "$TAGS")"
BREAK="git/refs " JOJAL_BUILD="0.1.8 0123abc 1767340000" refuses "태그를 만들지 못했는데"
echo 다른커밋 > "$TAGS/v0.1.7"
refuses "다른 커밋이 쓴 번호인데"
grep -q "0.1.7은 이미 다른 앱이 쓴 번호일 수 있음" "$work/log" || fail "까닭을 알리지 않음"
ok "다른 앱이 쓴 번호로는 올리지 않음"
