#!/usr/bin/env bash
# 응답 처리 뒤 멈춤을 조금씩 바꿔 가며 (밀리초)
[ "$1" = old ] && export JOJAL_PROBE_OLD=1
ok=0 bad=0
for round in 1 2 3; do
  for ms in $(seq $((5 + $2 * 5)) 10 $((125 + $2 * 5))); do
    out=$(JOJAL_PROBE_PAUSE_MS=$ms cargo test -p jojal-core --test screen_share -- --exact share_started_before_connecting_is_announced --nocapture 2>&1)
    dec=$(grep -acE 'error while decoding MB|top block unavailable|corrupt' <<<"$out")
    if grep -aq 'test result: ok' <<<"$out"; then ok=$((ok+1)); r=ok; else bad=$((bad+1)); r=FAIL; fi
    echo "$1/$ms $r dec_err=$dec $(grep -ao 'PROBE.*' <<<"$out")"
  done
done
echo "SUMMARY $1/sweep: ok=$ok fail=$bad"
exit 0
