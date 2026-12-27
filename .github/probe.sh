#!/usr/bin/env bash
[ "$1" = old ] && export JOJAL_PROBE_OLD=1
echo "== unit tests ($1)"
cargo test -p jojal-core --lib -- --test-threads=1 encryption_is_attached pictures_wait keys_change offer_and_answer viewer_gets forwarder_passes 2>&1 | grep -aE '^test |panicked|assert|left|right|대기|화면|error' 
run() { # label count
  local ok=0 bad=0
  for i in $(seq "$2"); do
    out=$(cargo test -p jojal-core --test screen_share -- --exact share_started_before_connecting_is_announced --nocapture 2>&1)
    dec=$(grep -acE 'error while decoding MB|top block unavailable|corrupt' <<<"$out")
    if grep -aq 'test result: ok' <<<"$out"; then ok=$((ok+1)); r=ok; else bad=$((bad+1)); r=FAIL; fi
    echo "$1 #$i $r dec_err=$dec $(grep -ao 'PROBE.*' <<<"$out") $(grep -aA1 panicked <<<"$out" | tr '\n' ' ' | cut -c1-200)"
  done
  echo "SUMMARY $1: ok=$ok fail=$bad"
}
run "$1/plain" 12
JOJAL_PROBE_PAUSE_MS=300 run "$1/pause300" 10
n=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)
pids=()
for _ in $(seq $((n*3))); do ( while :; do :; done ) & pids+=($!); done
run "$1/busy" 15
kill "${pids[@]}" 2>/dev/null
exit 0
