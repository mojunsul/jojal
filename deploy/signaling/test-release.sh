# shellcheck shell=bash
# 시험에서 함께 쓰는 것: 이 컴퓨터 안의 가짜 릴리스와 시험용 열쇠. test-*.sh가 source로 부른다.
#   쓰기 전에 정할 것: here(이 폴더), bin(서버 실행 파일), port(가짜 릴리스의 포트)
# 진짜 열쇠는 시험에 쓰지 않는다. 공개키만 시험용으로 바꾼 jojal-server 사본을 묶어서 시험한다.
# shellcheck disable=SC2034,SC2154
www=$(mktemp -d); chmod 755 "$www"
keys=$(mktemp -d)
export JOJAL_RELEASE_URL=http://127.0.0.1:$port

new_key() { # 이름: MAC_SIGNING_KEY와 같은 모양으로 <이름>.b64에 둔다
  openssl genrsa -out "$keys/$1.pem" 2048 2>/dev/null
  openssl base64 -A -in "$keys/$1.pem" -out "$keys/$1.b64"
}
new_key ours; new_key other
openssl rsa -in "$keys/ours.pem" -pubout -out "$keys/ours.pub" 2>/dev/null
python3 -I - "$here/jojal-server" "$keys/ours.pub" > "$keys/jojal-server" <<'PY'
import re, sys
script, key = (open(p, encoding="utf-8").read() for p in sys.argv[1:])
script, n = re.subn(r"-----BEGIN PUBLIC KEY-----.*?-----END PUBLIC KEY-----", lambda _: key.strip(), script, flags=re.S)
assert n == 1, "jojal-server에 공개키가 하나 있어야 함"
print(script, end="")
PY

built_at() { echo $(($(date -u -d "${1:0:8}" +%s) + 3600)); } # 시험용 판 이름의 날짜로 만든 시각을 정한다
sign() { # 만든시각 [열쇠]
  MAC_SIGNING_KEY=$(cat "$keys/${2:-ours}.b64") "$here/sign.sh" "$www" "$1"
}
package() { # 실행파일 판 [jojal-server]: 서명하지 않고 묶는다
  rm -f "$www"/*; "$here/package.sh" "$1" "$2" "$www" "${3:-$keys/jojal-server}"
}
publish() { package "$@" && sign "$(built_at "$2")"; } # 실행파일 판 [jojal-server]

serve_release() { # 가짜 릴리스를 켠다. 끌 때는 kill $web
  python3 -I -m http.server "$port" --bind 127.0.0.1 --directory "$www" >/dev/null 2>"$keys/web.log" &
  web=$!
  for _ in $(seq 50); do
    if curl -s -o /dev/null --noproxy '*' "$JOJAL_RELEASE_URL/"; then return 0; fi
    sleep 0.1
  done
  return 1
}
