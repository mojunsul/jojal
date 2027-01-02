#!/usr/bin/env bash
# CI가 쓰는 묶기 스크립트: 빌드한 서버 실행 파일을 서버 PC가 받을 모양으로 만든다.
#   package.sh <실행 파일> <판> <나갈 폴더> [jojal-server]   (마지막은 시험용 열쇠가 든 사본을 묶을 때만)
# 나오는 것: jojal-signaling-<판>-x86_64-linux.tar.gz, latest.txt(판, 체크섬, 파일 이름), jojal-server
# 여기에 sign.sh가 서명한 latest-signed.txt를 더해야 서버 PC가 받아들인다.
# latest.txt는 서명을 모르는 옛 jojal-server도 이 판으로 올 수 있게 남긴다.
set -euo pipefail
bin=$1 version=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
script=${4:-$here/jojal-server}
target=x86_64-unknown-linux-musl
name=jojal-signaling-$version-x86_64-linux.tar.gz

work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
mkdir -p "$out"
install -m 0755 "$bin" "$work/jojal-signaling"
install -m 0755 "$script" "$work/jojal-server"
install -m 0644 "$here/jojal-signaling.service" "$work/"
echo "$version" > "$work/VERSION"

# 실행 파일에 들어간 오픈소스 라이브러리의 라이선스 글을 모은다 (배포할 때 함께 줘야 함)
{
  echo "jojal-signaling에 들어간 오픈소스 라이브러리와 라이선스"
  sysroot=$(rustc --print sysroot)
  for f in "$sysroot"/share/doc/rust/{COPYRIGHT,LICENSE-MIT}; do
    if [ -f "$f" ]; then printf '\n==== Rust 표준 라이브러리: %s ====\n' "$(basename "$f")"; cat "$f"; fi
  done
  cd "$here/../.."
  cargo tree --locked -p jojal-signaling --target "$target" -e normal --prefix none --no-dedupe -f '{p}' |
    awk '{sub(/^v/, "", $2); print $1 "\t" $2}' | sort -u > "$work/.crates"
  cargo metadata --quiet --locked --format-version 1 --filter-platform "$target" |
    jq -r '.packages[] | select(.source) | [.name, .version, (.license // "?"), (.manifest_path | rtrimstr("/Cargo.toml"))] | @tsv' |
    while IFS=$'\t' read -r crate ver license dir; do
      grep -qxF "$crate	$ver" "$work/.crates" || continue
      printf '\n==== %s %s (%s) ====\n' "$crate" "$ver" "$license"
      find "$dir" -maxdepth 1 -type f \( -iname 'license*' -o -iname 'copying*' -o -iname 'notice*' \) -print0 |
        sort -z | xargs -0 -r cat
    done
} > "$work/THIRD-PARTY-LICENSES.txt"
rm "$work/.crates"

tar -czf "$out/$name" --sort=name --owner=0 --group=0 --numeric-owner \
  --mtime="@${SOURCE_DATE_EPOCH:-0}" -C "$work" \
  VERSION jojal-signaling jojal-server jojal-signaling.service THIRD-PARTY-LICENSES.txt
printf '%s %s %s\n' "$version" "$(sha256sum "$out/$name" | cut -d' ' -f1)" "$name" > "$out/latest.txt"
install -m 0755 "$script" "$out/jojal-server"
