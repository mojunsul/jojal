#!/usr/bin/env bash
# turn_only.rs가 쓰는 가상 네트워크. 관리자 권한이 필요하고, CI나 개발 컴퓨터의 Linux에서만 쓴다.
#
#   jojal-a (공유기 뒤의 사람) ─┐
#   jojal-b (공유기 뒤의 사람) ─┼─ jojal-r (인터넷과 공유기들) ── jojal-s (집 공유기 뒤의 서버 PC)
#   jojal-h (서버 PC와 같은 집) ─┴─ 203.0.113.9: 바깥 STUN 서버
#
# 집의 공인 주소는 203.0.113.1이고 UDP 3478만 서버 PC로 이어진다. 8787은 Cloudflare Tunnel 대신이다.
# 이 집의 공유기는 집 안에서 집의 공인 주소로 되돌아오는 UDP를 이어 주지 않는다.
#   up      만들고, 서버 PC에 jojal-server가 만드는 설정 그대로 coturn을 켠다. a와 b는 서로 닿지 않는다.
#   open    a와 b가 서로 닿게 한다
#   down    모두 지운다
set -euo pipefail
jojal_server=$(cd "$(dirname "$0")/../../.." && pwd)/deploy/signaling/jojal-server
all=(jojal-a jojal-b jojal-h jojal-r jojal-s)

down() {
  local n p
  for n in "${all[@]}"; do
    for p in $(ip netns pids "$n" 2>/dev/null); do kill "$p" 2>/dev/null || true; done
    ip netns del "$n" 2>/dev/null || true
  done
}

link() { # 끝 글자, 인터넷 쪽 주소, 안쪽 주소
  ip link add "to-$1" netns jojal-r type veth peer name eth0 netns "jojal-$1"
  ip -n jojal-r addr add "$2/24" dev "to-$1"; ip -n jojal-r link set "to-$1" up
  ip -n "jojal-$1" addr add "$3/24" dev eth0; ip -n "jojal-$1" link set eth0 up
  ip -n "jojal-$1" route add default via "$2"
}

up() {
  local n
  for n in "${all[@]}"; do ip netns add "$n"; ip -n "$n" link set lo up; done
  link a 10.1.0.1 10.1.0.2
  link b 10.2.0.1 10.2.0.2
  link h 192.168.8.1 192.168.8.2
  link s 192.168.9.1 192.168.9.2
  ip -n jojal-r addr add 203.0.113.1/32 dev lo
  ip -n jojal-r addr add 203.0.113.9/32 dev lo
  ip netns exec jojal-r sysctl -qw net.ipv4.ip_forward=1
  ip netns exec jojal-r nft -f - <<'EOF'
table ip net {
  chain port_forwarding {
    type nat hook prerouting priority -100;
    iifname != "to-h" ip daddr 203.0.113.1 udp dport 3478 dnat to 192.168.9.2
    ip daddr 203.0.113.1 tcp dport 8787 dnat to 192.168.9.2
  }
  chain out {
    type nat hook postrouting priority 100;
    iifname "to-a" oifname "to-s" snat to 198.51.100.1
    iifname "to-b" oifname "to-s" snat to 198.51.100.2
  }
  chain out_to_stun {
    type nat hook input priority 100;
    iifname "to-a" snat to 198.51.100.1
    iifname "to-b" snat to 198.51.100.2
    iifname { "to-h", "to-s" } snat to 203.0.113.1
  }
  chain through {
    type filter hook forward priority 0; policy drop;
    ct state established,related accept
    oifname "to-s" udp dport 3478 accept
    oifname "to-s" tcp dport 8787 accept
  }
}
EOF
  # 바깥 STUN 서버
  ip netns exec jojal-r turnserver -n --stun-only --listening-ip=203.0.113.9 --no-tcp --no-tls --no-dtls --no-cli \
    --log-file=stdout --pidfile=/dev/null >/dev/null 2>&1 &
  # 서버 PC의 중계. 진짜 서버 PC에 깔리는 설정을 그대로 쓴다.
  ip netns exec jojal-s nft -f <(bash "$jojal_server" __turn-nft)
  bash "$jojal_server" __turn-conf secret > "$1"
  ip netns exec jojal-s turnserver -c "$1" >/dev/null 2>&1 &
}

case "$1" in
  up) down; up "$2" ;;
  open) ip netns exec jojal-r nft add rule ip net through accept ;;
  down) down ;;
esac
