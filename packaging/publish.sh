#!/usr/bin/env bash
# CI: 앱 묶기가 만든 설치 파일을 릴리스에 올린다. 받는 사람이 늘 다 갖춰진 릴리스를 보게, 새 파일이 다 올라간 다음에 옛 파일을 지운다.
#   GH_REPO=… GITHUB_SHA=… TAG=… MAC_SIGNATURE=… MAC_SIGNING_KEY=… JOJAL_BUILD=… packaging/publish.sh <설치 파일이 든 폴더>
# 시험은 test-publish.sh가 한다.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$1"
files=(Jojal-mac.dmg Jojal-windows-setup.exe)

# build-name.sh가 정한 것. 시험용(-test)이거나 다른 커밋의 것이면 올리지 않는다.
[[ $JOJAL_BUILD =~ ^([0-9]+\.[0-9]+\.[0-9]+)\ ([0-9a-f]{7})\ ([0-9]+)$ && $GITHUB_SHA == "${BASH_REMATCH[2]}"* ]] ||
  { echo "::error::올릴 번호가 아님: '$JOJAL_BUILD'"; exit 1; }
version=${BASH_REMATCH[1]} built=${BASH_REMATCH[3]}
title="Jojal $version (시험판)"

# 하나라도 없으면 여기서 멈춘다.
sha256sum "${files[@]}" | tee SHA256SUMS.txt
files+=(SHA256SUMS.txt)
# 앱이 새 버전을 알아보는 안내. 서명할 수 없거나 앱에 든 공개키와 맞지 않으면 여기서 멈춘다.
python3 "$here/update-notice.py" . "$built" "$version" > update.json
unset MAC_SIGNING_KEY

# 이 번호를 이 커밋의 것으로 맡아 둔다. GitHub은 같은 이름의 태그를 두 번 만들어 주지 않아서,
# 다른 앱이 이미 쓴 번호면 여기서 멈춘다. 이 커밋을 다시 올리는 것이면 태그가 벌써 있다.
if ! gh api "repos/$GH_REPO/git/refs" -f ref="refs/tags/v$version" -f sha="$GITHUB_SHA" >/dev/null &&
  [ "$(gh api "repos/$GH_REPO/git/ref/tags/v$version" --jq .object.sha)" != "$GITHUB_SHA" ]; then
  echo "::error::v$version 태그를 만들지 못함. ${version}은 이미 다른 앱이 쓴 번호일 수 있음"
  exit 1
fi

notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
cat > "$notes" <<EOF
버전 $version (커밋 $GITHUB_SHA)

main에 들어간 가장 새 앱입니다. main이 바뀌면 자동으로 새 버전으로 바뀝니다.

- Mac (Apple 실리콘): \`Jojal-mac.dmg\`
- Windows (64비트): \`Jojal-windows-setup.exe\`

Mac 서명: ${MAC_SIGNATURE:-알 수 없음}

처음 여는 방법: [README의 "앱 받아서 열기"](https://github.com/$GH_REPO#앱-받아서-열기-mac-windows)

\`update.json\`은 앱이 새 버전을 확인할 때 읽는 파일이라 받지 않아도 됩니다.

SHA-256 (받은 파일이 여기 올린 그대로인지 확인할 때)
\`\`\`
$(cat SHA256SUMS.txt)
\`\`\`
EOF

if ! gh release view "$TAG" >/dev/null 2>&1; then
  gh release create "$TAG" --target "$GITHUB_SHA" --prerelease --latest=false --title "$title" --notes-file "$notes"
fi
gh release upload "$TAG" "${files[@]}" --clobber
# 안내는 맨 마지막에 올린다. 그전까지 앱은 옛 안내와 새 파일이 다른 것을 알아보고 바꾸지 않는다.
gh release upload "$TAG" update.json --clobber
files+=(update.json)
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
