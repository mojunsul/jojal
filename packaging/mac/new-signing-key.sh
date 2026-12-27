#!/usr/bin/env bash
# Mac: 앱을 서명할 키와 자체 서명 인증서를 만들어 클립보드에 넣는다. 저장소 주인이 자기 Mac에서 한 번만 돌린다.
#   packaging/mac/new-signing-key.sh
# 키는 화면에 나오지 않고, 이 Mac에 파일로 남지도 않는다. GitHub secret MAC_SIGNING_KEY에만 들어간다.
# 새로 만든 키로 바꾸면 다른 앱이 되므로, 모두 권한을 한 번 다시 허용해야 한다.
set -euo pipefail
umask 077
openssl=/usr/bin/openssl
work=$(mktemp -d "${TMPDIR:-/tmp}/jojal-key.XXXXXX")
copied=
cleanup() {
  rm -rf "$work"
  if [ -n "$copied" ]; then pbcopy < /dev/null; fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM

cat > "$work/cert.cnf" <<CNF
[req]
distinguished_name = name
x509_extensions = signing
prompt = no
[name]
CN = Jojal Code Signing
[signing]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CNF
# 기한이 지나면 인증서를 바꿔야 하고, 그러면 권한도 다시 허용해야 하므로 길게 둔다 (20년).
"$openssl" req -x509 -newkey rsa:3072 -nodes -sha256 -days 7300 -config "$work/cert.cnf" \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
copied=yes
cat "$work/key.pem" "$work/cert.pem" | "$openssl" base64 -A | pbcopy
rm -f "$work/key.pem"

cat <<'TEXT'
키를 만들어 클립보드에 넣었어요. 채팅이나 메모에는 붙여 넣지 마세요.

브라우저에 열린 GitHub 화면에서
  1. Name에    MAC_SIGNING_KEY
  2. Secret에  붙여넣기 (⌘V)
  3. Add secret 누르기
TEXT
open "https://github.com/mojunsul/jojal/settings/secrets/actions/new"
printf '\n다 했으면 Enter를 누르세요. 클립보드를 비웁니다. '
read -r _ || true
echo
echo "끝났어요. 다음에 만들어지는 앱부터 이 키로 서명해요."
