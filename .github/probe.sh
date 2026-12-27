#!/usr/bin/env bash
# 응답 처리 뒤 멈춤(ms)과 키가 늦는 시간(key)을 함께 바꿔 가며
[ "$1" = old ] && export JOJAL_PROBE_OLD=1
ok=0 bad=0
for key in 100 200; do
  for ms in 10 20 30 40 50 60 70 80 90 100 110 120 140 160 180; do
    out=$(JOJAL_PROBE_KEY_MS=$key JOJAL_PROBE_PAUSE_MS=$ms cargo test -p jojal-core --test screen_share -- --exact share_started_before_connecting_is_announced --nocapture 2>&1)
    dec=$(grep -acE 'error while decoding MB|top block unavailable|corrupt' <<<"$out")
    if grep -aq 'test result: ok' <<<"$out"; then ok=$((ok+1)); r=ok; else bad=$((bad+1)); r=FAIL; fi
    echo "$1/$ms+$key $r dec_err=$dec $(grep -ao 'PROBE.*' <<<"$out")"
  done
done
echo "SUMMARY $1/keylate: ok=$ok fail=$bad"
exit 0
