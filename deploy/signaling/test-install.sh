#!/usr/bin/env bash
# jojal-server를 진짜 systemd에서 시험한다: 설치, 죽었을 때 재시작, 업데이트, 되돌리기, 지우기.
# CI 러너 전용. 이 컴퓨터에 서비스를 실제로 설치했다 지우므로 서버 PC에서 돌리지 말 것.
#   test-install.sh <서버 실행 파일>
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "CI 러너에서만 돌린다"; exit 1; }
bin=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
www=$(mktemp -d); chmod 755 "$www"
port=18080 sport=18787
export JOJAL_RELEASE_URL=http://127.0.0.1:$port
A=20260101-aaaaaaa B=20260102-bbbbbbb C=20260103-ccccccc

step() { echo "::group::$*"; }
ok() { echo "::endgroup::"; echo "통과: $*"; }
# grep -q는 찾자마자 끝나서, 아직 쓰는 중인 앞 명령을 죽인다(pipefail이면 실패로 보인다). 그래서 다 받은 뒤에 찾는다.
has() { grep -q -- "$1" <<<"$2"; }
fail() { echo "::endgroup::"; echo "::error::실패: $*"; sudo journalctl -u jojal-signaling -n 40 --no-pager || true; exit 1; }
publish() { rm -f "$www"/*; "$here/package.sh" "$1" "$2" "$www"; }
server() { sudo --preserve-env=JOJAL_RELEASE_URL jojal-server "$@"; }
expect_version() { [ "$(cat /opt/jojal/current/VERSION)" = "$1" ] || fail "판이 $1이어야 함 (지금 $(cat /opt/jojal/current/VERSION))"; }

python3 -m http.server "$port" --bind 127.0.0.1 --directory "$www" >/dev/null 2>&1 &
web=$!
trap 'kill $web 2>/dev/null || true' EXIT

step "포트를 다른 프로그램이 쓰면 설치하지 않음"
publish "$bin" "$A"; sleep 1
if sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$port"; then fail "쓰는 포트인데 설치됨"; fi
[ ! -e /opt/jojal ] || fail "실패한 설치가 파일을 남김"
ok "포트 충돌 막기"

step "처음 설치"
sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install --port "$sport" || fail "설치"
expect_version "$A"
jojal-server status || fail "일반 사용자로 status"
systemctl is-enabled jojal-signaling || fail "부팅할 때 켜지지 않음"
[ "$(ps -o user= -p "$(systemctl show -P MainPID jojal-signaling)" | tr -d ' ')" = jojal ] || fail "전용 사용자로 돌지 않음"
[ "$(sudo stat -c '%U %a' /var/lib/jojal)" = "jojal 700" ] || fail "데이터 폴더 권한"
systemd-analyze security jojal-signaling --no-pager | tail -n 1
ok "처음 설치"

step "같은 네트워크에서 저절로 찾기 (UDP)"
if has --no-discovery "$("$bin" --help)"; then
  python3 -I - "$sport" <<'PY' || fail "systemd 제한 안에서 UDP 답이 오지 않음"
import json, socket, subprocess, sys
port = int(sys.argv[1])
query = b"jojal-find-v1\0".ljust(128, b"\0")
out = subprocess.run(["ip", "-4", "-o", "addr", "show", "scope", "global"], capture_output=True, text=True, check=True).stdout
brd = [w[w.index("brd") + 1] for w in map(str.split, out.splitlines()) if "brd" in w and w[1].startswith(("e", "w"))]
for target in ["127.0.0.1", *brd]:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
    s.settimeout(3)
    s.sendto(query, (target, port))
    data, addr = s.recvfrom(256)
    assert json.loads(data)["port"] == port, data
    print(f"{target} 로 물으니 {addr[0]} 이 답함: {data.decode()}")
PY
else
  echo "이 판의 서버에는 찾기 기능이 없어 건너뜀"
fi
# 안내하는 방화벽 명령이 맞는 문법이고 TCP와 UDP를 모두 여는지 (실제로 바꾸지는 않음)
sudo ufw --dry-run allow from 192.168.0.0/24 to any port "$sport" | tee /tmp/ufw.txt
grep -q -- "-p tcp --dport $sport -s 192.168.0.0/24" /tmp/ufw.txt && grep -q -- "-p udp --dport $sport -s 192.168.0.0/24" /tmp/ufw.txt ||
  fail "ufw 명령이 TCP와 UDP를 함께 열지 않음"
ok "저절로 찾기와 방화벽 안내"

step "죽으면 저절로 다시 켜짐"
old_pid=$(systemctl show -P MainPID jojal-signaling)
sudo kill -9 "$old_pid"; sleep 6
jojal-server status || fail "다시 켜지지 않음"
[ "$(systemctl show -P MainPID jojal-signaling)" != "$old_pid" ] || fail "같은 프로세스"
ok "자동 재시작"

step "정상 종료"
sudo systemctl stop jojal-signaling
[ "$(systemctl show -P Result jojal-signaling)" = success ] || fail "종료 결과"
sudo journalctl --sync
has '종료' "$(sudo journalctl -u jojal-signaling -n 5 --no-pager -o cat)" || fail "종료 로그가 없음"
sudo systemctl start jojal-signaling
ok "정상 종료"

step "업데이트해도 데이터와 설정이 남음"
echo keep | sudo -u jojal tee /var/lib/jojal/test-data >/dev/null
echo '# keep' | sudo tee -a /etc/jojal/signaling.env >/dev/null
has "이미 최신" "$(server update)" || fail "같은 판이면 그대로여야 함"
publish "$bin" "$B"
server update || fail "업데이트"
expect_version "$B"
[ "$(sudo cat /var/lib/jojal/test-data)" = keep ] || fail "데이터가 없어짐"
grep -q '^# keep' /etc/jojal/signaling.env || fail "설정이 바뀜"
has "before-$B" "$(sudo ls /var/backups/jojal)" || fail "데이터 백업이 없음"
ok "업데이트"

step "체크섬이 다르면 설치하지 않음"
publish "$bin" "$C"; echo x >> "$www/jojal-signaling-$C-x86_64-linux.tar.gz"
if server update; then fail "망가진 파일을 설치함"; fi
expect_version "$B"; jojal-server status || fail "계속 돌고 있어야 함"
ok "체크섬 확인"

step "켜지지 않는 판이면 앞 판으로 되돌림"
publish /bin/false "$C"
if server update; then fail "켜지지 않는 판인데 성공이라고 함"; fi
expect_version "$B"; jojal-server status || fail "되돌린 뒤 켜져 있어야 함"
[ "$(sudo cat /var/lib/jojal/test-data)" = keep ] || fail "데이터가 없어짐"
ok "자동 되돌리기"

step "손으로 되돌리기"
publish "$bin" "$C"; server update || fail "업데이트"
expect_version "$C"
server rollback || fail "되돌리기"
expect_version "$B"; jojal-server status || fail "되돌린 뒤 상태"
ok "손으로 되돌리기"

step "지우기"
server uninstall; [ ! -e /opt/jojal ] || fail "파일이 남음"
sudo test -e /var/lib/jojal/test-data || fail "데이터는 남겨야 함"
sudo --preserve-env=JOJAL_RELEASE_URL bash "$www/jojal-server" install || fail "다시 설치"
grep -q ":$sport" /etc/jojal/signaling.env || fail "다시 설치하면 앞 설정을 써야 함"
server uninstall --purge
[ ! -e /etc/jojal ] && sudo test ! -e /var/lib/jojal || fail "--purge 뒤에 남은 것이 있음"
ok "지우기"
