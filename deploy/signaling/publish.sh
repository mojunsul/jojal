#!/usr/bin/env bash
# main에서만 쓴다: package.sh가 묶은 것에 서명해 GitHub 릴리스에 올린다.
#   MAC_SIGNING_KEY=… publish.sh <묶은 폴더> <만든 시각(초)>
# 서버에 들어가는 것이 릴리스의 것과 같으면(source.txt) 올리지 않는다. FORCE=true면 늘 올린다.
# GITHUB_OUTPUT에 published(true, false)와 version을 적는다. published=true일 때만 서버 PC에 알린다.
set -euo pipefail
dist=$1 built=$2
here=$(cd "$(dirname "$0")" && pwd)
notes=$(mktemp)
trap 'rm -f -- "$notes"' EXIT
read -r version sum file < "$dist/latest.txt"

# 지문을 받지 못하면(처음이거나 GitHub의 잠깐 오류) 바뀐 것으로 본다. 한 번 더 올리는 것은 해가 없다.
if [ "${FORCE:-}" != true ] && gh release download "$TAG" --pattern source.txt --output - 2>/dev/null | cmp -s - "$dist/source.txt"; then
  echo "서버에 들어가는 것이 릴리스의 것과 같아 올리지 않습니다." | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
  echo "published=false" >> "$GITHUB_OUTPUT"
  exit 0
fi

# 아무것도 올리기 전에 서명한다. 열쇠가 없거나 맞지 않으면 여기서 멈춘다.
"$here/sign.sh" "$dist" "$built"
unset MAC_SIGNING_KEY

cat > "$notes" <<EOF
서버 PC에서 돌리는 Jojal 시그널링 서버입니다. main에 서버 변경이 머지되면 자동으로 새 판으로 바뀝니다.

- 판: \`$version\` (커밋 $GITHUB_SHA)
- SHA-256: \`$sum\`

설치와 업데이트: [deploy/signaling/README.md](https://github.com/$GH_REPO/blob/main/deploy/signaling/README.md)
EOF
# 앱 릴리스를 나중에 "Latest"로 쓸 수 있게 이 릴리스는 prerelease로 둔다
if ! gh release view "$TAG" >/dev/null 2>&1; then
  gh release create "$TAG" --target "$GITHUB_SHA" --prerelease --latest=false \
    --title "시그널링 서버 (서버 PC용)" --notes-file "$notes"
fi
# 안내를 묶음보다 나중에 바꾼다. 서버 PC는 안내를 먼저 보므로 올리는 중에 받아도 어긋나지 않는다.
# latest.txt는 서명을 모르는 옛 jojal-server가 본다.
gh release upload "$TAG" "$dist/$file" "$dist/jojal-server" --clobber
gh release upload "$TAG" "$dist/latest-signed.txt" "$dist/latest.txt" --clobber
gh release edit "$TAG" --title "시그널링 서버 (서버 PC용)" --notes-file "$notes"
# 지문은 다 올린 뒤에 바꾼다. 도중에 끊기면 옛 지문이 남아, 다시 돌릴 때 처음부터 올린다.
gh release upload "$TAG" "$dist/source.txt" --clobber
gh api -X PATCH "repos/$GH_REPO/git/refs/tags/$TAG" -f sha="$GITHUB_SHA" -F force=true >/dev/null ||
  echo "::warning::태그를 옮기지 못함 (받는 파일에는 영향 없음)"
# 지난 묶음은 최근 3개만 남긴다
gh release view "$TAG" --json assets \
  --jq '[.assets[] | select(.name | endswith(".tar.gz"))] | sort_by(.createdAt) | reverse | .[3:][].name' |
  while IFS= read -r old; do gh release delete-asset "$TAG" "$old" --yes; done
{ echo "published=true"; echo "version=$version"; } >> "$GITHUB_OUTPUT"
