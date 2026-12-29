#!/usr/bin/env bash
# CI: 앱 묶기가 만든 설치 파일을 릴리스에 올린다. 받는 사람이 늘 다 갖춰진 릴리스를 보게, 새 파일이 다 올라간 다음에 옛 파일을 지운다.
#   GH_REPO=… GITHUB_SHA=… TAG=… MAC_SIGNATURE=… packaging/publish.sh <설치 파일이 든 폴더>
# 시험은 test-publish.sh가 한다.
set -euo pipefail
cd "$1"
files=(Jojal-mac.dmg Jojal-windows-setup.exe)
title="Jojal 앱 (시험판)"

# 하나라도 없으면 여기서 멈춘다.
sha256sum "${files[@]}" | tee SHA256SUMS.txt
files+=(SHA256SUMS.txt)

notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
cat > "$notes" <<EOF
main에 들어간 가장 새 앱입니다. main이 바뀌면 자동으로 새 판으로 바뀝니다. (커밋 $GITHUB_SHA)

- Mac (Apple 실리콘): \`Jojal-mac.dmg\`
- Windows (64비트): \`Jojal-windows-setup.exe\`

Mac 서명: ${MAC_SIGNATURE:-알 수 없음}

처음 여는 방법: [README의 "앱 받아서 열기"](https://github.com/$GH_REPO#앱-받아서-열기-mac-windows)

SHA-256 (받은 파일이 여기 올린 그대로인지 확인할 때)
\`\`\`
$(cat SHA256SUMS.txt)
\`\`\`
EOF

if ! gh release view "$TAG" >/dev/null 2>&1; then
  gh release create "$TAG" --target "$GITHUB_SHA" --prerelease --latest=false --title "$title" --notes-file "$notes"
fi
gh release upload "$TAG" "${files[@]}" --clobber
gh release edit "$TAG" --title "$title" --notes-file "$notes"

# 이번에 올리지 않은 파일(예전에 올리던 .zip)은 뺀다.
uploaded=$(gh release view "$TAG" --json assets --jq '.assets[].name')
while IFS= read -r name; do
  if [ -n "$name" ] && [[ " ${files[*]} " != *" $name "* ]]; then
    echo "릴리스에서 뺌: $name"
    gh release delete-asset "$TAG" "$name" --yes
  fi
done <<< "$uploaded"

gh api -X PATCH "repos/$GH_REPO/git/refs/tags/$TAG" -f sha="$GITHUB_SHA" -F force=true >/dev/null ||
  echo "::warning::태그를 옮기지 못함 (받는 파일에는 영향 없음)"
