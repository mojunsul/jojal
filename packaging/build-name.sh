#!/usr/bin/env bash
# CI: 앱에 적을 버전을 GITHUB_ENV에 쓸 모양으로 낸다. 앱을 빌드할 때와 릴리스에 올릴 때 같은 값이 나온다.
#   packaging/build-name.sh <커밋>
# - JOJAL_BUILD: 사람이 보는 이름 (날짜와 커밋)
# - JOJAL_BUILT: 커밋 시각(초). 앱은 이 숫자가 큰 쪽을 새 버전으로 본다.
set -euo pipefail
echo "JOJAL_BUILD=$(git log -1 --format=%cd --date=format:%Y-%m-%d) ${1:0:7}"
echo "JOJAL_BUILT=$(git log -1 --format=%ct)"
