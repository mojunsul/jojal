#!/usr/bin/env bash
# 서버에 진짜로 들어가는 것이 바뀌었을 때만 source.sh의 지문이 바뀌는지 본다 (#256).
# 저장소의 사본을 만들어 고쳐 보므로 어디서 돌려도 된다. 라이브러리 판을 바꿔 보느라 crates.io를 쓴다.
#   test-source.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
copy=$work/jojal
mkdir "$copy"
(cd "$root" && git ls-files -z --cached --others --exclude-standard | xargs -0 cp --parents -t "$copy" --)
cd "$copy"
git init -q .; git add -A
git -c user.name=t -c user.email=t@example.invalid commit -qm 시작
source_now() { deploy/signaling/source.sh; }
source_now > "$work/first"
[ "$(grep -c . "$work/first")" -gt 20 ] || { echo "::error::지문이 너무 짧음"; cat "$work/first"; exit 1; }
[ "$(source_now)" = "$(cat "$work/first")" ] || { echo "::error::같은 코드인데 지문이 다름"; exit 1; }

try() { # same|differs 이름: 지금 고친 것을 보고 되돌린다
  local got=same
  [ -n "$(git status --porcelain)" ] || { echo "::error::$2: 시험이 아무것도 고치지 못함"; exit 1; }
  source_now > "$work/now"
  cmp -s "$work/first" "$work/now" || got=differs
  [ "$got" = "$1" ] || { echo "::error::$2: $1이어야 하는데 $got"; diff "$work/first" "$work/now" || true; exit 1; }
  git checkout -q .; git clean -qfd
  echo "통과: $2 ($1)"
}

sed -i '/^\[workspace.package\]/,/^version/s/^version = .*/version = "9.8.7"/' Cargo.toml
cargo update --quiet --offline --workspace
try same "앱 버전 번호"
echo '// 바뀜' >> crates/app/src/main.rs; try same "앱 코드"
echo 바뀜 >> deploy/signaling/README.md; try same "설명서"
echo '// 바뀜' >> crates/signaling/tests/server.rs; echo '# 바뀜' >> deploy/signaling/test-install.sh; try same "시험"
cargo update --quiet ureq --precise 3.6.0; try same "앱만 쓰는 라이브러리"

echo '// 바뀜' >> crates/signaling/src/limits.rs; try differs "서버 코드"
echo '// 바뀜' > crates/signaling/src/new.rs; git add -A; try differs "서버 코드의 새 파일"
git reset -q --hard
echo '// 바뀜' >> crates/protocol/src/wire.rs; try differs "서버가 쓰는 우리 코드"
echo '# 바뀜' >> deploy/signaling/jojal-server; try differs "jojal-server"
echo '# 바뀜' >> deploy/signaling/jojal-signaling.service; try differs "서비스 파일"
sed -i 's/^lto = .*/lto = "fat"/' Cargo.toml; try differs "빌드 설정"
cargo update --quiet log --precise 0.4.29; try differs "서버가 쓰는 라이브러리"
