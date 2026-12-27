#!/usr/bin/env bash
[ "$1" = old ] && export JOJAL_PROBE_OLD=1
exe=$(find target -type f -name 'screen_share-*.exe' | head -1); echo "$exe"
export exe order=$1
export RUST_LOG=warn,libwebrtc=info
one() { # i ms
  o=out-$1.txt
  JOJAL_PROBE_PAUSE_MS=$2 "$exe" --exact share_started_before_connecting_is_announced --nocapture > $o 2>&1
  r=$(grep -aq 'test result: ok' $o && echo ok || echo FAIL)
  dec=$(grep -acE 'error while decoding MB|top block unavailable|corrupt' $o)
  got=$(grep -ao 'PROBE got=[0-9]*' $o | grep -o '[0-9]*$')
  echo "$order/$2 #$1 $r dec_err=$dec got=$got"
  if [ "$r" = FAIL ] || [ "${got:-0}" -lt 15 ]; then
    { echo "---- LOG $1"; grep -aiE 'key ?frame|decod|h264|FIR|PLI|panicked|프레임|PROBE|frame_cryptor|transformer' $o | cut -c1-260 | head -80; echo "---- END $1"; }
  fi
}
export -f one
# 3개씩 함께. 멈춤 0~30ms (첫 화면 한 장쯤이 풀기 전에 들어가는 폭)
for i in $(seq 180); do echo "$i $(( (i % 7) * 5 ))"; done | xargs -P3 -L1 bash -c 'one $0 $1'
exit 0
