#!/usr/bin/env bash
# Mac: 앱을 빌드해서 더블클릭으로 열리는 target/Jojal.app으로 묶는다.
#   packaging/mac/package.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo build --release --locked -p jojal-app
bin=target/release/jojal-app
app=target/Jojal.app

rm -rf target/Jojal.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/Jojal"
cp crates/app/assets/jojal.icns "$app/Contents/Resources/"
# CI가 만들어 둔 오픈소스 라이선스 글이 있으면 함께 넣는다.
if [ -f target/THIRD-PARTY-LICENSES.txt ]; then
  cp target/THIRD-PARTY-LICENSES.txt "$app/Contents/Resources/"
fi

# CI는 build-name.sh가 정한 번호를 준다. 여기에는 숫자만 쓸 수 있어 시험용 표시(-test)는 뺀다.
version=${JOJAL_BUILD:-$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)}
version=${version%%[ -]*}
build=$(git log -1 --format=%cd --date=format:%Y%m%d.%H%M)
min_macos=$(otool -l "$bin" | awk '/LC_BUILD_VERSION/ {f=1} f && /minos/ {print $2; exit}')
sed -e "s/@VERSION@/$version/" -e "s/@BUILD@/$build/" -e "s/@MIN_MACOS@/$min_macos/" \
  packaging/mac/Info.plist > "$app/Contents/Info.plist"

# 임시(ad-hoc) 서명. 개발자 인증서 없이 "이 앱이 바뀌지 않았다"만 보인다.
# 릴리스에 올리는 앱은 CI가 이어서 sign.sh로 고정 인증서로 다시 서명한다.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "만들었어요: $PWD/$app"
if [ -t 1 ]; then open -R "$app"; fi
