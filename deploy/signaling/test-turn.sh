#!/usr/bin/env bash
# jojal-server turn을 시험한다: 켜기, 아무나 못 쓰게 막기, 상한, 업데이트, 끄기.
# CI 러너 전용. 서비스와 coturn을 실제로 설치하므로 서버 PC에서 돌리지 말 것.
#   test-turn.sh <서버 실행 파일>
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "CI 러너에서만 돌린다"; exit 1; }
bin=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
www=$(mktemp -d); chmod 755 "$www"
tmp=$(mktemp -d)
port=18082 sport=18789 host=jojal.example.test
conf=/etc/jojal/signaling.env
A=20260101-aaaaaaa B=20260102-bbbbbbb
export JOJAL_RELEASE_URL=http://127.0.0.1:$port

step() { echo "::group::$*"; }
ok() { echo "::endgroup::"; echo "통과: $*"; }
fail() {
  echo "::endgroup::"; echo "::error::실패: $*"
  sudo journalctl -u jojal-turn -u jojal-signaling -n 60 --no-pager || true
  exit 1
}
has() { grep -q -- "$1" <<<"$2"; }
publish() { rm -f "$www"/*; "$here/package.sh" "$1" "$2" "$www"; }
server() { sudo --preserve-env=JOJAL_RELEASE_URL jojal-server "$@"; }
listening() { [ -n "$(ss -H -lun "sport = :3478")" ]; }
# 남은 것이 하나도 없는지. 비밀 값, 서비스, 방화벽 규칙, 열린 포트
gone() {
  local f
  for f in /etc/jojal/turn.env /etc/jojal/turn.conf /etc/jojal/turn.nft /etc/systemd/system/jojal-turn.service; do
    if sudo test -e "$f"; then echo "남음: $f"; return 1; fi
  done
  if sudo grep -q TURN "$conf" 2>/dev/null; then echo "설정에 TURN이 남음"; return 1; fi
  if has jojal_turn "$(sudo nft list tables)"; then echo "방화벽 규칙이 남음"; return 1; fi
  if listening; then echo "포트가 열려 있음"; return 1; fi
}

publish "$bin" "$A"
python3 -I -m http.server "$port" --bind 127.0.0.1 --directory "$www" >/dev/null 2>&1 &
web=$! stun=
trap 'kill $web $stun 2>/dev/null || true' EXIT
sleep 1

# 물어보면 $tmp/address에 적힌 주소를 "당신 주소"라고 답하는 STUN 서버
cat > "$tmp/stun.py" <<'PY'
import socket, struct, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("127.0.0.1", 13478))
while True:
    q, who = s.recvfrom(2048)
    ip = struct.unpack("!I", socket.inet_aton(open(sys.argv[1]).read().strip()))[0] ^ 0x2112A442
    s.sendto(b"\1\1\0\x0c" + q[4:20] + struct.pack("!HHBBHI", 0x20, 8, 0, 1, 0, ip), who)
PY
echo 127.0.0.1 > "$tmp/address"
python3 -I "$tmp/stun.py" "$tmp/address" & stun=$!

step "공개 주소가 없으면 켜지 않음"
sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$sport" >/dev/null || fail "설치"
if server turn on; then fail "앱이 접속할 수 없는데 켜짐"; fi
gone || fail "실패했는데 무언가 남음"
server public "$host" >/dev/null || fail "public"
sudo sed -i 's/^JOJAL_ICE_STUN=.*/JOJAL_ICE_STUN=stun:127.0.0.1:13478/' "$conf"
if server turn; then fail "on이나 off 없이 됨"; fi
ok "공개 주소가 먼저"

step "포트를 다른 프로그램이 쓰면 바꾸지 않고 멈춤"
before=$(sudo cat "$conf")
python3 -I -c 'import socket, time; s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("0.0.0.0", 3478)); time.sleep(600)' &
busy=$!; sleep 1
if server turn on; then fail "쓰는 포트인데 켜짐"; fi
kill "$busy"; wait "$busy" 2>/dev/null || true
gone || fail "무언가 남음"
[ "$(sudo cat "$conf")" = "$before" ] || fail "설정이 바뀜"
ok "포트 충돌"

step "켜기"
server turn on | tee "$tmp/out" || fail "켜기"
grep -q "UDP.*3478" "$tmp/out" || fail "공유기에서 열 포트를 알려 주지 않음"
systemctl is-active jojal-turn && systemctl is-enabled jojal-turn || fail "서비스"
if systemctl is-active coturn; then fail "패키지가 켠 기본 coturn이 돌고 있음"; fi
secret=$(sudo sed -n 's/^JOJAL_ICE_TURN_SECRET=//p' /etc/jojal/turn.env)
[ "${#secret}" -ge 32 ] || fail "비밀 값이 짧음"
[ "$(sudo stat -c '%U:%G %a' /etc/jojal/turn.env)" = "root:root 600" ] || fail "비밀 값을 아무나 읽을 수 있음"
[ "$(sudo stat -c '%U:%G %a' /etc/jojal/turn.conf)" = "root:jojal-turn 640" ] || fail "coturn 설정을 아무나 읽을 수 있음"
user=$(ps -o user= -p "$(systemctl show -P MainPID jojal-turn)" | tr -d ' ')
[ "$user" != root ] || fail "coturn이 관리자 권한으로 돎"
[ "$(systemctl show -P MemoryMax jojal-turn)" != infinity ] || fail "메모리 상한 없음"
[ "$(systemctl show -P CPUQuotaPerSecUSec jojal-turn)" != infinity ] || fail "CPU 상한 없음"
systemd-analyze security jojal-turn --no-pager | tail -n 1
jojal-server status > "$tmp/status" || true
cat "$tmp/status"
grep -q "✅.*중계" "$tmp/status" || fail "닿는데 아니라고 함"
ok "켜기"

step "앱에 알려 주는 주소"
# 방에 들어가 보면 서버가 TURN 주소를 준다. 서명까지 하는 진짜 접속은 cargo test가 본다.
"$bin" --ask stun:127.0.0.1:3478 | grep -qx 127.0.0.1 || fail "coturn이 답하지 않음"
sudo journalctl -u jojal-signaling --no-pager -o cat | grep -c "알려 줄 주소가 바뀜" | grep -qx 1 || fail "공인 주소를 알아내지 못함"
echo 203.0.113.9 > "$tmp/address"
jojal-server status > "$tmp/status" || true
cat "$tmp/status"
grep -q "✅.*중계" "$tmp/status" && fail "바깥에서 닿지 않는데 된다고 함"
grep -q "UDP 3478" "$tmp/status" || fail "공유기에서 무엇을 할지 알려 주지 않음"
echo 127.0.0.1 > "$tmp/address"
ok "주소"

step "아무나 쓰지 못하고 상한이 있음"
python3 -I "$here/test-turn.py" 127.0.0.1 "$secret" || fail "중계 시험"
if (exec 3<>/dev/tcp/127.0.0.1/3478) 2>/dev/null; then fail "TCP 포트도 열림"; fi
journal=$(sudo journalctl -u jojal-turn -u jojal-signaling --no-pager)
if has "$secret" "$journal$(cat "$tmp/out" "$tmp/status")$(ps axww -o args=)"; then fail "비밀 값이 로그나 화면에 나옴"; fi
ok "막기와 상한"

step "설정을 읽지 못해도 열린 중계가 되지 않음"
sudo chmod 600 /etc/jojal/turn.conf
sudo systemctl restart jojal-turn; sleep 2
"$bin" --ask stun:127.0.0.1:3478 >/dev/null || fail "coturn이 켜지지 않음 (이 시험이 아무것도 보지 못함)"
python3 -I "$here/test-turn.py" 127.0.0.1 "$secret" closed || fail "비밀번호 없이 쓸 수 있음"
server turn on >/dev/null || fail "권한 되돌리기"
sudo systemctl restart jojal-turn; sleep 2
ok "열린 중계 막기"

step "다시 켜도, 죽어도, 업데이트해도 그대로"
pid=$(systemctl show -P MainPID jojal-turn)
server turn on >/dev/null || fail "두 번 켜기"
[ "$(sudo sed -n 's/^JOJAL_ICE_TURN_SECRET=//p' /etc/jojal/turn.env)" = "$secret" ] || fail "비밀 값이 바뀜"
[ "$(systemctl show -P MainPID jojal-turn)" = "$pid" ] || fail "바뀐 것이 없는데 통화를 끊음"
[ "$(sudo grep -c TURN "$conf")" = 1 ] || fail "두 번 켜면 설정 줄이 늘어남"
sudo kill -9 "$pid"; sleep 5
"$bin" --ask stun:127.0.0.1:3478 >/dev/null || fail "죽은 뒤 다시 켜지지 않음"
publish "$bin" "$B"
echo '# 옛 설정' | sudo tee -a /etc/jojal/turn.conf >/dev/null
server update || fail "업데이트"
sudo grep -q '옛 설정' /etc/jojal/turn.conf && fail "새 판의 설정으로 바뀌지 않음"
"$bin" --ask stun:127.0.0.1:3478 >/dev/null || fail "업데이트 뒤 꺼짐"
[ "$(sudo sed -n 's/^JOJAL_ICE_TURN_SECRET=//p' /etc/jojal/turn.env)" = "$secret" ] || fail "업데이트하며 비밀 값이 바뀜"
ok "그대로"

step "끄기"
server turn off || fail "끄기"
gone || fail "turn off"
jojal-server status > "$tmp/status" || true
if has 중계 "$(cat "$tmp/status")"; then fail "껐는데 상태에 나옴"; fi
server turn off || fail "꺼진 것을 또 끄기"
ok "끄기"

step "공개 주소를 끄거나 지우면 함께 꺼짐"
server turn on >/dev/null || fail "다시 켜기"
server public off || fail "public off"
gone || fail "public off"
server public "$host" >/dev/null && server turn on >/dev/null || fail "다시 켜기"
server uninstall || fail "지우기"
gone || fail "uninstall"
sudo rm -rf /etc/jojal /var/lib/jojal /var/backups/jojal
ok "함께 끄기"
