#!/usr/bin/env bash
# CI: 번호를 정하는 build-name.sh를 시험한다. 여기서 만든 작은 저장소로 돌려 진짜 태그는 건드리지 않는다.
#   packaging/test-build-name.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_AUTHOR_NAME=시험 GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=시험 GIT_COMMITTER_EMAIL=a@b
git init -q --bare "$work/origin"
git init -q -b main "$work/repo"
cd "$work/repo"
git remote add origin "$work/origin"
mkdir packaging
cp "$here/build-name.sh" packaging/

ok() { echo "통과: $*"; }
fail() { echo "::error::실패: $*"; exit 1; }
change() { # <Cargo.toml의 번호>: 커밋 하나를 더한다. 커밋 시각은 1초씩 늘어난다.
  printf '[package]\nversion = "9.9.9"\n\n[workspace.package]\nedition = "2021"\nversion = "%s" # 글\n\n[x]\nversion = "9.9.9"\n' "$1" > Cargo.toml
  at=$((${at:-1767340000} + 1))
  git add -A
  GIT_COMMITTER_DATE="@$at +0900" git commit -q --allow-empty -m 바꿈
  head=$(git rev-parse HEAD)
}
release() { git push -q origin "HEAD:refs/tags/$1"; }
is() { # <기대하는 번호> <설명> [뒤에 붙일 것]
  local got
  got=$(packaging/build-name.sh "$head" ${3:+"$3"}) || fail "$2: 번호를 정하지 못함"
  [ "$got" = "JOJAL_BUILD=$1 ${head:0:7} $at" ] || fail "$2: $got"
  ok "$2: $1"
}

change 0.1.0
is 0.1.0 "올린 것이 없으면 Cargo.toml의 번호"
release app-latest; release v0.1.0-test; release version9.9.9; release v0.1
is 0.1.0 "번호가 아닌 태그는 세지 않음"
release v0.1.0
is 0.1.0 "같은 커밋을 다시 올리면 같은 번호"
change 0.1.0
is 0.1.1 "다음 커밋은 끝자리가 하나 오름"
is 0.1.1-test "시험용은 뒤에 표시가 붙음" -test
release v0.1.9; release v0.1.2
change 0.1.0
is 0.1.10 "9 다음은 10"
release v0.1.10
change 0.1.0
is 0.1.11 "10은 9보다 큼"
change 0.2.0
is 0.2.0 "Cargo.toml의 번호를 올리면 그 번호"
release v0.2.0
change 0.2.0
is 0.2.1 "올린 다음에는 다시 끝자리가 오름"
change 0.1.5
is 0.2.1 "번호를 작게 고쳐도 뒤로 가지 않음"
change 1.0.0
is 1.0.0 "정식 버전"

for bad in 1.0 1.0.0-beta ""; do
  change "$bad"
  if packaging/build-name.sh "$head" >/dev/null 2>&1; then fail "알아볼 수 없는 번호인데 넘어감: '$bad'"; fi
done
ok "알아볼 수 없는 번호면 멈춤"
change 1.0.0
git remote set-url origin "$work/없음"
if packaging/build-name.sh "$head" >/dev/null 2>&1; then fail "태그를 읽지 못했는데 넘어감"; fi
ok "태그를 읽지 못하면 멈춤"
