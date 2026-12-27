#!/usr/bin/env bash
# .cargo/audit.toml에서 뺀 경고를 빼도 되는 까닭이 아직 맞는지 본다. (#150)
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "::error::$1"; exit 1; }

# RUSTSEC-2026-0724: zbus 6.9.0에서 고침
fixed=6.9.0
versions=$(awk '/^name = "zbus"$/ { getline; gsub(/[^0-9.]/, ""); print }' Cargo.lock)
old=
for v in $versions; do
  [ "$(printf '%s\n' "$v" "$fixed" | sort -V | head -n 1)" = "$fixed" ] || old="$old $v"
done
[ -n "$old" ] ||
  fail "문제가 있는 zbus가 이제 없어요. .cargo/audit.toml에서 RUSTSEC-2026-0724를 지우고 이 스크립트와 CI 단계도 지워 주세요."

uses_zbus() { # 패키지 대상
  local tree
  tree=$(cargo tree --locked -p "$1" --target "$2" -e normal,build --prefix none)
  grep -q '^zbus v' <<<"$tree"
}
for where in "jojal-app aarch64-apple-darwin" "jojal-app x86_64-pc-windows-msvc" \
  "jojal-signaling x86_64-unknown-linux-gnu" \
  "jojal-cli aarch64-apple-darwin" "jojal-cli x86_64-pc-windows-msvc" "jojal-cli x86_64-unknown-linux-gnu"; do
  read -r package target <<<"$where"
  if uses_zbus "$package" "$target"; then
    fail "$package($target)에 zbus가 들어왔어요. Linux용 앱에만 있어서 뺀 경고이니, .cargo/audit.toml을 다시 봐 주세요."
  fi
done
echo "RUSTSEC-2026-0724: zbus$old, Linux용 앱에만 있음. 계속 빼 둬도 돼요."
