#!/usr/bin/env bash
# 서버 PC가 스스로 업데이트하는 것을 진짜 systemd에서 시험한다 (#256).
# 켜고 끄기, 신호 받기, 통화 중에는 기다리기, 서명, 낮추기 막기, 켜지지 않는 판, 손으로 되돌리기, 끊긴 인터넷.
# CI 러너 전용. 이 컴퓨터에 서비스를 실제로 설치했다 지우므로 서버 PC에서 돌리지 말 것.
#   test-auto.sh <서버 실행 파일>
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "CI 러너에서만 돌린다"; exit 1; }
bin=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
port=18082 sport=18789
unit=jojal-server-update calls=/run/jojal-signaling/calls wanted=/run/jojal-signaling/update-wanted
# shellcheck source=deploy/signaling/test-release.sh
. "$here/test-release.sh"
A=20260101-aaaaaaa B=20260102-bbbbbbb C=20260103-ccccccc D=20260104-ddddddd E=20260105-eeeeeee F=20260106-fffffff
G=20260107-abababa H=20260108-bcbcbcb I=20260109-cdcdcdc J=20260110-dededed

step() { echo "::group::$*"; }
ok() { echo "::endgroup::"; echo "통과: $*"; }
has() { grep -q -- "$1" <<<"$2"; }
fail() {
  echo "::endgroup::"; echo "::error::실패: $*"
  jojal-server status || true
  sudo journalctl -u jojal-signaling -u "$unit" -n 60 --no-pager || true
  exit 1
}
server() { sudo --preserve-env=JOJAL_RELEASE_URL jojal-server "$@"; }
pid() { systemctl show -P MainPID jojal-signaling; }
version() { cat /opt/jojal/current/VERSION; }
log() { sudo journalctl --sync; sudo journalctl -u "$unit" --no-pager -o cat; }
until_ok() { # 초 명령...: 될 때까지 기다린다
  local end=$((SECONDS + $1)); shift
  until "$@"; do [ "$SECONDS" -lt "$end" ] || return 1; sleep 0.3; done
}
# 부팅할 때처럼 한 번 확인하게 하고 결과가 나올 때까지 기다린다. 앞의 확인이 쉬거나 기다리는 중이면 끊고 새로 한다.
checked() { [ -n "$(find /opt/jojal/auto-last -mmin -30)" ]; }
check() {
  sudo systemctl stop "$unit.service"; sudo touch -d '1 hour ago' /opt/jojal/auto-last
  sudo systemctl start "$unit.service"
  until_ok 60 checked || fail "확인이 끝나지 않음"
}
signal_now() { "$here/notify.sh" "http://127.0.0.1:$sport" "$JOJAL_RELEASE_URL" "$1"; } # 판: Actions가 보내는 그대로
signal() { PAUSE=1 signal_now "$1"; }
seen() { grep -c 'GET /latest-signed.txt' "$keys/web.log" || true; } # 릴리스를 몇 번 확인했는지
quiet() { sudo touch -d '3 minutes ago' "$calls"; } # 통화가 없는 채로 3분이 지난 것처럼 한다
is() { [ "$(version)" = "$1" ] && has "$2" "$(jojal-server status)"; }
expect() { # 판 status에 나올 말
  until_ok 60 is "$1" "$2" || fail "판이 $1이고 status에 '$2'이(가) 나와야 함"
}
untouched() { # 하던 말 앞의PID
  [ "$(pid)" = "$2" ] || fail "$1: 서버를 다시 켬"
  (exec 3<>"/dev/tcp/127.0.0.1/$sport") 2>/dev/null || fail "$1: 서버가 꺼짐"
}

trap 'kill ${web:-} 2>/dev/null || true' EXIT
serve_release
sudo systemctl set-environment "JOJAL_RELEASE_URL=$JOJAL_RELEASE_URL"

step "서버 PC가 믿는 열쇠는 앱이 믿는 열쇠와 같음"
openssl rsa -RSAPublicKey_in -inform DER -in "$here/../../crates/update/release-key.der" -pubout -out "$keys/app.pub" 2>/dev/null
python3 -I - "$here/jojal-server" "$keys/app.pub" <<'PY' || fail "jojal-server의 공개키가 crates/update/release-key.der와 다름"
import sys
script, key = (open(p, encoding="utf-8").read() for p in sys.argv[1:])
sys.exit(key.strip() not in script)
PY
ok "같은 열쇠"

step "열쇠가 없거나 다르면 릴리스에 올릴 서명을 만들지 않음"
package "$bin" "$A"
if MAC_SIGNING_KEY='' "$here/sign.sh" "$www" 1767229200; then fail "열쇠가 없는데 성공"; fi
if sign 1767229200 other; then fail "다른 열쇠인데 성공"; fi
if MAC_SIGNING_KEY='망가진 값' "$here/sign.sh" "$www" 1767229200; then fail "망가진 열쇠인데 성공"; fi
[ ! -e "$www/latest-signed.txt" ] || fail "서명 파일이 남음"
ok "열쇠 확인"

step "서명이 없으면 처음 설치도 하지 않음"
if sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$sport"; then fail "서명 없이 설치됨"; fi
[ ! -e /opt/jojal ] || fail "파일이 남음"
ok "처음 설치의 서명"

step "설치만 하면 스스로 업데이트하지 않음"
if sudo bash "$www/jojal-server" auto on; then fail "설치하기 전인데 켜짐"; fi
publish "$bin" "$A"
sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$sport" || fail "설치"
[ ! -e "/etc/systemd/system/$unit.path" ] || fail "켜지 않았는데 신호를 기다림"
expect "$A" "자동 업데이트: 꺼짐"
if sudo -u nobody jojal-server auto on; then fail "관리자가 아닌데 켜짐"; fi
if server auto 이상한말; then fail "모르는 말을 받아들임"; fi
ok "저절로 켜지지 않음"

step "통화가 있는지는 관리자만 볼 수 있음"
[ "$(sudo cat "$calls")" = idle ] || fail "서버가 통화가 있는지 적지 않음"
[ "$(sudo stat -c '%U %a' "$(dirname "$calls")")" = "jojal 700" ] || fail "폴더 권한"
if sudo -u nobody cat "$calls" 2>/dev/null; then fail "아무나 읽을 수 있음"; fi
if grep -qE 'idle|busy' <<<"$(curl -si --noproxy '*' "http://127.0.0.1:$sport/calls")"; then fail "서버 포트로 나감"; fi
ok "새지 않음"

step "켜지 않았으면 신호를 받아도 아무것도 하지 않음"
out=$(signal "$A") || fail "꺼 둔 것은 실패가 아님"
has "::warning" "$out" || fail "꺼져 있다고 알려 주지 않음"
[ ! -e "$wanted" ] || fail "꺼져 있는데 파일을 만듦"
ok "꺼 둔 동안의 신호"

step "켜기"
server auto on || fail "켜기"
server auto on || fail "두 번 켜기"
systemctl is-active --quiet "$unit.path" || fail "신호를 기다리지 않음"
systemctl is-enabled --quiet "$unit.path" || fail "재부팅하면 신호를 기다리지 않음"
systemctl is-enabled --quiet "$unit.service" || fail "부팅할 때 확인하지 않음"
systemd-analyze verify "/etc/systemd/system/$unit.service" "/etc/systemd/system/$unit.path" || fail "서비스 파일"
expect "$A" "최신 판"
has "자동 업데이트: 켜짐" "$(jojal-server status)" || fail "켜졌다고 알려 주지 않음"
if grep -q jojal <<<"$(systemctl list-timers --all --no-legend)"; then fail "주기적으로 확인함"; fi
ok "켜기"

step "새 판이 없으면 아무것도 하지 않음"
quiet; was=$(pid); before=$(log)
check
untouched "새 판이 없음" "$was"; expect "$A" "최신 판"
[ "$(log)" = "$before" ] || fail "확인할 때마다 로그가 늘어남"
ok "새 판이 없을 때"

step "신호를 받으면 바로 확인하고, 통화 중이면 끝날 때까지 기다렸다가 바꿈"
# 1분에 한 번만 확인하려고 쉬는 것을 끊고, 신호만 기다리는 처음 상태로 돌린다
idle() { sudo systemctl stop "$unit.service"; sudo rm -f "$wanted"; }
idle; publish "$bin" "$B"; was=$(pid)
echo -n busy | sudo tee "$calls" >/dev/null; quiet
signal "$B" || fail "신호가 닿지 않음"
expect "$A" "새 판($B)이 있어요"
asked=$(seen); sleep 6
untouched "통화 중" "$was"
[ "$(seen)" = "$asked" ] || fail "기다리는 동안 릴리스를 자꾸 확인함"
echo -n idle | sudo tee "$calls" >/dev/null; sleep 6
untouched "통화가 방금 끝남" "$was"
sudo rm "$calls"; sleep 6
untouched "통화가 있는지 모름" "$was"
echo -n idle | sudo tee "$calls" >/dev/null; quiet
expect "$B" "최신 판"
has "$B 판으로 바꿨어요" "$(log)" || fail "바꾼 것이 로그에 없음"
ok "신호를 받고 스스로 업데이트"

step "신호가 쏟아져도 1분에 한 번만 확인하고, 마지막 신호는 놓치지 않음"
idle; asked=$(seen); signal "$B" || fail "신호"
checked_since() { [ "$(seen)" -gt "$1" ]; }
until_ok 20 checked_since $((asked + 1)) || fail "신호를 받고 확인하지 않음" # 한 번은 notify.sh가 본 것이다
if sudo test -e "$wanted"; then fail "처리한 신호가 남아 1분마다 다시 확인하게 됨"; fi
idle; asked=$(seen)
for _ in $(seq 40); do
  curl -s -o /dev/null --noproxy '*' --max-time 2 --http1.1 -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
    -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: am9qYWwtc3RhdHVzLWNoaw==' "http://127.0.0.1:$sport/new-version" || true
done
sleep 3
[ $(($(seen) - asked)) = 1 ] || fail "신호 40번에 $(($(seen) - asked))번 확인함"
publish "$bin" "$C"; quiet
signal "$C" || fail "신호"
until_ok 75 is "$C" "최신 판" || fail "쉬는 동안 온 신호를 놓침"
ok "쏟아지는 신호"

step "꺼져 있는 동안 놓친 신호는 부팅할 때 확인하고, 꺼 둔 서버는 켜지 않음"
idle; publish "$bin" "$D"
sudo systemctl stop jojal-signaling
[ ! -e "$calls" ] || fail "서버가 꺼져도 통화 파일이 남음"
check; sleep 6
[ "$(systemctl is-active jojal-signaling)" = inactive ] || fail "꺼 둔 서버를 켬"
[ "$(version)" = "$C" ] || fail "꺼 둔 서버의 판을 바꿈"
if PAUSE=0 signal_now "$D" > "$keys/out"; then fail "닿지 않은 신호를 성공이라고 함"; fi
has "::error" "$(cat "$keys/out")" || fail "까닭을 적지 않음"
sudo systemctl start jojal-signaling
until_ok 5 sudo test -e "$calls"; quiet
expect "$D" "최신 판"
idle
if PAUSE=0 signal_now "$E" >/dev/null; then fail "릴리스에 아직 없는 판을 알림"; fi
if sudo test -e "$wanted"; then fail "릴리스에 아직 없는데 신호를 보냄"; fi
ok "놓친 신호"

step "서명이 맞지 않으면 바꾸지 않음"
publish "$bin" "$E"
cp "$www/latest-signed.txt" "$keys/good"
refused() { # 까닭
  quiet; was=$(pid)
  check
  untouched "$1" "$was"; expect "$D" "${2:-서명}"
  if server update; then fail "$1: 손으로 하는 update가 설치함"; fi
  untouched "$1 (손으로)" "$was"; expect "$D" "${2:-서명}"
}
sed -n 1p "$keys/good" > "$www/latest-signed.txt"; refused "서명이 없음"
sed 's/ [0-9a-f]\{64\} / 0000000000000000000000000000000000000000000000000000000000000000 /' "$keys/good" > "$www/latest-signed.txt"
refused "안내가 바뀜"
{ sed -n 1p "$keys/good"; openssl dgst -sha256 -sign "$keys/other.pem" <(sed -n 1p "$keys/good") | openssl base64 -A; echo; } > "$www/latest-signed.txt"
refused "다른 열쇠"
{ echo "app 1 2 3"; openssl dgst -sha256 -sign "$keys/ours.pem" <(echo "app 1 2 3") | openssl base64 -A; echo; } > "$www/latest-signed.txt"
refused "같은 열쇠로 다른 것에 한 서명" "형식"
cp "$keys/good" "$www/latest-signed.txt"; echo x >> "$www/jojal-signaling-$E-x86_64-linux.tar.gz"
refused "파일이 바뀜" "체크섬"
ok "서명"

step "서명이 맞아도 오래된 판으로는 낮추지 않음"
publish "$bin" "$B"; quiet; was=$(pid)
check
untouched "낮추기" "$was"; expect "$D" "오래된"
if server update; then fail "손으로 하는 update가 낮춤"; fi
untouched "낮추기 (손으로)" "$was"; expect "$D" "오래된"
ok "낮추기 막기"

step "켜지지 않는 판이면 되돌리고 다시 설치하지 않음"
publish /bin/false "$E"; quiet
check
expect "$D" "앞 판($D)"
quiet; was=$(pid)
check
untouched "실패한 판" "$was"; expect "$D" "$E 판은"
ok "켜지지 않는 판"

step "새 판의 설치 스크립트가 죽어도 앞 판이 다시 켜짐"
sed 's|^    __apply) .*|    __apply) systemctl stop jojal-signaling; ln -sfn versions/nowhere /opt/jojal/current; exit 1 ;;|' \
  "$keys/jojal-server" > "$keys/broken"
if cmp -s "$keys/jojal-server" "$keys/broken"; then fail "시험이 스크립트를 깨지 못함"; fi
publish "$bin" "$F" "$keys/broken"; quiet
check
expect "$D" "앞 판($D)"
expect "$D" "접속을 받아요"
ok "설치 스크립트가 죽음"

step "손으로 되돌린 판은 건너뜀"
publish "$bin" "$F"; server update || fail "손으로 하면 건너뛰던 판도 설치해야 함"
expect "$F" "접속을 받아요"
server rollback || fail "되돌리기"
quiet; was=$(pid)
check
untouched "되돌린 판" "$was"; expect "$D" "$F 판은"
publish "$bin" "$G"; quiet
check
expect "$G" "최신 판"
systemctl is-enabled --quiet "$unit.path" || fail "업데이트한 뒤 자동 업데이트가 꺼짐"
ok "손으로 되돌린 판"

step "손으로 하는 명령과 겹치지 않음"
idle; publish "$bin" "$H"; quiet; was=$(pid)
sudo flock /run/jojal-server.lock sleep 16 & sleep 1
sudo systemctl start "$unit.service"
if server update; then fail "겹쳤는데 손으로 하는 update가 돎"; fi
untouched "겹침" "$was"; [ "$(version)" = "$G" ] || fail "겹쳤는데 바꿈"
expect "$H" "최신 판"
ok "겹치지 않음"

step "통화가 끝나기를 기다리는 동안에도 손으로 업데이트할 수 있음"
publish "$bin" "$I"; echo -n busy | sudo tee "$calls" >/dev/null
check; expect "$H" "새 판($I)이 있어요"
server update || fail "기다리는 동안 손으로 업데이트할 수 없음"
expect "$I" "접속을 받아요"
ok "기다리는 동안 손으로"

step "인터넷이 끊겨 있으면 몇 번 더 해 봄"
idle; kill "$web"; wait "$web" 2>/dev/null || true
quiet; was=$(pid)
check
untouched "인터넷이 없음" "$was"; expect "$I" "받지 못했어요"
publish "$bin" "$J"; serve_release; quiet
until_ok 90 is "$J" "최신 판" || fail "인터넷이 돌아와도 다시 해 보지 않음"
ok "끊긴 인터넷"

step "끄기"
server auto off || fail "끄기"
gone() { for f in path service; do [ ! -e "/etc/systemd/system/$unit.$f" ] || return 1; done; ! systemctl is-active --quiet "$unit.path" "$unit.service"; }
gone || fail "남은 것이 있음"
expect "$J" "자동 업데이트: 꺼짐"
server auto off || fail "두 번 끄기"
ok "끄기"

step "지우면 함께 없어짐"
server auto on; server uninstall --purge
gone || fail "남은 것이 있음"
ok "지우기"
sudo systemctl unset-environment JOJAL_RELEASE_URL
