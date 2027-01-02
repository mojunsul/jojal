#!/usr/bin/env bash
# CI: 이번에 만드는 앱의 번호를 정해 "JOJAL_BUILD=<번호> <커밋> <커밋 시각(초)>"로 낸다.
#   packaging/build-name.sh <커밋> [번호 뒤에 붙일 것 (-test)]
# 릴리스에 올린 앱의 커밋에는 v0.1.0 같은 태그가 있다 (publish.sh가 만든다).
# - Cargo.toml의 번호가 올린 번호들보다 크면 그 번호, 아니면 마지막에 올린 번호에서 끝자리를 하나 올린다.
# - 이미 올린 커밋이면 그때의 번호 그대로다.
# 앱은 커밋 시각이 큰 쪽을 새 버전으로 본다.
set -euo pipefail
cd "$(dirname "$0")/.."
commit=$1
number='[0-9]+\.[0-9]+\.[0-9]+'

first=$(sed -nE '/^\[workspace\.package\]/,/^\[/ s/^version = "([^"]*)".*/\1/p' Cargo.toml)
[[ $first =~ ^$number$ ]] || { echo "::error::Cargo.toml의 version이 0.1.0 같은 모양이 아님: '$first'" >&2; exit 1; }

tags=$(git ls-remote --tags origin)
tags=$(sed -nE "s|^([0-9a-f]+)[[:space:]]refs/tags/v($number)$|\1 \2|p" <<< "$tags")
version=$(awk -v commit="$commit" '$1 == commit {print $2; exit}' <<< "$tags")
if [ -z "$version" ]; then
  last=$(cut -d' ' -f2 <<< "$tags" | sort -V | tail -1)
  version=$(printf '%s\n' "$first" "$last" | sort -V | tail -1)
  if [ "$version" = "$last" ]; then version=${last%.*}.$((${last##*.} + 1)); fi
fi
echo "JOJAL_BUILD=$version${2:-} ${commit:0:7} $(git log -1 --format=%ct)"
