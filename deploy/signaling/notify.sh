#!/usr/bin/env bash
# Actions가 릴리스를 올린 뒤에 쓴다: 서버 PC에 새 판이 나왔다고 알린다.
#   notify.sh <서버 주소 https://…> <릴리스 주소> <판>
# 앱처럼 공개 주소(Cloudflare Tunnel)에 접속해 신호만 보낸다. 무엇을 받을지는 서버 PC가 정해 둔 대로 하므로 비밀 값이 없다.
# 닿지 않으면 까닭을 적고 실패한다. 서버 PC가 자동 업데이트를 켜지 않은 것이면 경고만 한다.
set -euo pipefail
server=$1 release=$2 version=$3
pause=${PAUSE:-15}

# 서버 PC가 신호를 받자마자 확인하므로, 새 안내가 정말 받아지는지부터 본다
for try in $(seq 10); do
  notice=$(curl -fsSL --noproxy 127.0.0.1 --max-time 20 "$release/latest-signed.txt" 2>/dev/null || true)
  if [[ ${notice%%$'\n'*} == *" $version "* ]]; then break; fi
  if [ "$try" = 10 ]; then
    echo "::error title=서버 PC에 알리기::릴리스에서 새 판($version)이 아직 받아지지 않아 알리지 않았습니다. 이 단계만 다시 돌려 주세요."
    exit 1
  fi
  sleep "$pause"
done

for try in $(seq 6); do
  [ "$try" = 1 ] || sleep "$pause"
  # 신호를 받은 서버는 답하고 바로 닫는다. 보통 접속으로 본 서버는 닫지 않으므로 몇 초만 기다린다.
  reply=$(curl -s -o /dev/null -D - --noproxy 127.0.0.1 --max-time 10 --http1.1 \
    -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
    -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: am9qYWwtbmV3dmVyc2lvbg==' "$server/new-version" | tr -d '\r' || true)
  code=$(sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' <<<"$reply")
  echo "$try번째: 응답 ${code:-없음}"
  [ "$code" = 101 ] || continue
  if grep -qix 'jojal-new-version: ok' <<<"$reply"; then
    echo "서버 PC에 새 판($version)이 나왔다고 알렸습니다. 통화가 없을 때 스스로 바꿉니다."
  else
    echo "::warning title=서버 PC에 알리기::서버 PC가 자동 업데이트를 켜지 않았습니다. 서버 PC에서 'sudo jojal-server update && sudo jojal-server auto on'을 한 번 실행하면 다음부터 스스로 바꿉니다."
  fi
  exit 0
done
case "${code:-000}" in
  403) why="Cloudflare가 막았습니다. 이 주소의 Access나 Bot Fight Mode를 확인하세요." ;;
  429) why="이 주소에서 온 접속이 너무 많다고 합니다." ;;
  5*) why="터널이 서버에 닿지 못합니다. 서버 PC에서 'jojal-server status'를 확인하세요." ;;
  *) why="접속하지 못했습니다." ;;
esac
echo "::error title=서버 PC에 알리기::새 판($version)을 알리지 못했습니다 (응답 ${code:-없음}). $why 고친 뒤 이 단계만 다시 돌리거나, 서버 PC에서 'sudo jojal-server update'를 실행하세요."
exit 1
