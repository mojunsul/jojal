#!/usr/bin/env bash
# jojal-server public을 시험한다: 공개 주소 켜기, 확인하기, 터널 뒤에서 주소마다 세기, 끄기.
# CI 러너 전용. 서비스 설치, 시험용 인증 기관, /etc/hosts까지 실제로 바꾸므로 서버 PC에서 돌리지 말 것.
#   test-public.sh <서버 실행 파일>
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "CI 러너에서만 돌린다"; exit 1; }
bin=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
www=$(mktemp -d); chmod 755 "$www"
tls=$(mktemp -d)
port=18081 sport=18788 host=jojal.example.test
conf=/etc/jojal/signaling.env
export JOJAL_RELEASE_URL=http://127.0.0.1:$port

step() { echo "::group::$*"; }
ok() { echo "::endgroup::"; echo "통과: $*"; }
fail() { echo "::endgroup::"; echo "::error::실패: $*"; sudo cat "$conf" || true; sudo journalctl -u jojal-signaling -n 40 --no-pager || true; exit 1; }
server() { sudo --preserve-env=JOJAL_RELEASE_URL jojal-server "$@"; }
has() { sudo grep -qxF -- "$1" "$conf"; }

"$here/package.sh" "$bin" 20260101-aaaaaaa "$www"
python3 -I -m http.server "$port" --bind 127.0.0.1 --directory "$www" >/dev/null 2>&1 &
web=$! tunnel=
trap 'kill $web $tunnel 2>/dev/null || true' EXIT
sleep 1

# Cloudflare와 cloudflared가 하는 일을 흉내 낸다: TLS를 풀고, 실제 주소를 헤더에 적어 서버로 넘긴다.
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=$host" -addext "subjectAltName=DNS:$host" \
  -keyout "$tls/key.pem" -out "$tls/cert.pem" 2>/dev/null
sudo cp "$tls/cert.pem" /usr/local/share/ca-certificates/jojal-test.crt
sudo update-ca-certificates >/dev/null
echo "127.0.0.1 $host" | sudo tee -a /etc/hosts >/dev/null
cat > "$tls/tunnel.py" <<'PY'
import socket, ssl, sys, threading
cert, key, inner = sys.argv[1], sys.argv[2], int(sys.argv[3])
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(cert, key)
outer = socket.create_server(("127.0.0.1", 443), backlog=128)
def pump(a, b):
    try:
        while data := a.recv(65536): b.sendall(data)
    except OSError: pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass
def serve(raw):
    try:
        c = ctx.wrap_socket(raw, server_side=True)
        line, rest = c.recv(65536).split(b"\r\n", 1)
        s = socket.create_connection(("127.0.0.1", inner))
    except (OSError, ValueError): return
    s.sendall(line + b"\r\nCF-Connecting-IP: 203.0.113.7\r\n" + rest)
    threading.Thread(target=pump, args=(s, c), daemon=True).start()
    pump(c, s)
while True: threading.Thread(target=serve, args=(outer.accept()[0],), daemon=True).start()
PY
start_tunnel() {
  sudo python3 -I "$tls/tunnel.py" "$tls/cert.pem" "$tls/key.pem" "$sport" & tunnel=$!
  sleep 1
}
stop_tunnel() { sudo pkill -f "$tls/tunnel.py" || true; tunnel=; sleep 1; }

step "설치만 하면 공개되지 않음"
if server public "$host" 2>/dev/null; then fail "설치하기 전인데 켜짐"; fi
sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$sport" || fail "설치"
echo '# keep' | sudo tee -a "$conf" >/dev/null
before=$(sudo cat "$conf")
if grep -q wss:// <<<"$(jojal-server status)"; then fail "공개 주소가 나옴"; fi
ok "설치만 하면 공개되지 않음"

step "잘못된 주소는 거절하고 설정을 그대로 둠"
for bad in localhost 192.168.0.10 'a b.com' 'a.com;reboot' 'a.com:8787' 'https://a.com/x' -x '' 'JOJAL=1'; do
  if server public "$bad"; then fail "'$bad'를 받아들임"; fi
done
[ "$(sudo cat "$conf")" = "$before" ] || fail "설정이 바뀜"
ok "잘못된 주소"

step "공개 주소 켜기"
server public "wss://JOJAL.example.test/" | tee "$tls/out" || fail "켜기"
grep -q "http://localhost:$sport" "$tls/out" || fail "터널에 넣을 주소를 알려 주지 않음"
grep -q "wss://$host" "$tls/out" || fail "앱이 접속할 주소를 알려 주지 않음"
has "JOJAL_PUBLIC_HOST=$host" || fail "공개 주소가 적히지 않음"
has JOJAL_SIGNALING_CLOUDFLARE_TUNNEL=1 || fail "터널 설정이 꺼져 있음"
has JOJAL_ICE_STUN=stun:stun.cloudflare.com:3478 || fail "STUN이 없음"
has '# keep' && has "JOJAL_SIGNALING_LISTEN=0.0.0.0:$sport" || fail "다른 설정이 바뀜"
server public "$host" >/dev/null || fail "두 번 켜기"
[ "$(sudo grep -c '^JOJAL_' "$conf")" = 4 ] || fail "두 번 켜면 줄이 늘어남"
ok "켜기"

step "status가 공개 주소로 실제 접속해 봄"
if jojal-server status | tee "$tls/out"; then fail "터널이 없는데 괜찮다고 함"; fi
grep -q "✅ 켜져 있고" "$tls/out" && grep -q "❌.*$host" "$tls/out" || fail "집 안과 공개 주소를 따로 알려 줘야 함"
start_tunnel
jojal-server status | tee "$tls/out" || fail "터널이 있는데 안 된다고 함"
grep -q "✅.*$host" "$tls/out" || fail "공개 주소 확인"
ok "status"

step "터널 뒤에서 한 주소가 자리를 다 차지하지 못함"
python3 -I - "$host" "$sport" <<'PY' || fail "주소마다 세지 않음"
import socket, ssl, sys
host, port = sys.argv[1], int(sys.argv[2])
hello = (f"GET / HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
         "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: am9qYWwtc3RhdHVzLWNoaw==\r\n\r\n").encode()
ctx = ssl.create_default_context()
def code(s):
    s.settimeout(5); s.sendall(hello); return int(s.recv(4096).split()[1])
held = [ctx.wrap_socket(socket.create_connection((host, 443)), server_hostname=host) for _ in range(33)]
codes = [code(s) for s in held]
assert codes == [101] * 32 + [429], codes
home = [socket.create_connection(("127.0.0.1", port)) for _ in range(40)]
assert all(code(s) == 101 for s in home), "집 안 접속까지 막힘"
PY
ok "주소마다 세기"

step "직접 고친 STUN은 바꾸지 않음"
sudo sed -i 's/^JOJAL_ICE_STUN=.*/JOJAL_ICE_STUN=stun:my.example.com:3478/' "$conf"
server public "$host" >/dev/null || fail "다시 켜기"
has JOJAL_ICE_STUN=stun:my.example.com:3478 || fail "고친 STUN이 바뀜"
sudo sed -i 's/^JOJAL_ICE_STUN=.*/JOJAL_ICE_STUN=stun:stun.cloudflare.com:3478/' "$conf"
ok "직접 고친 STUN"

step "공개 주소 끄기"
stop_tunnel
server public off || fail "끄기"
[ "$(sudo cat "$conf")" = "$before" ] || fail "켜기 전 설정으로 돌아가지 않음"
jojal-server status | tee "$tls/out" || fail "끈 뒤 상태"
if grep -q "$host" "$tls/out"; then fail "끈 뒤에도 공개 주소가 나옴"; fi
ok "끄기"

step "서버가 켜지지 않으면 설정을 되돌림"
sudo sed -i "s/^JOJAL_SIGNALING_LISTEN=.*/JOJAL_SIGNALING_LISTEN=이상한값/" "$conf"
broken=$(sudo cat "$conf")
if server public "$host"; then fail "켜지지 않았는데 성공이라고 함"; fi
[ "$(sudo cat "$conf")" = "$broken" ] || fail "실패했는데 설정이 바뀐 채로 남음"
ok "되돌리기"

server uninstall --purge
sudo rm -f /usr/local/share/ca-certificates/jojal-test.crt
sudo update-ca-certificates --fresh >/dev/null
