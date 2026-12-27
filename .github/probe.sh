export CARGO_TERM_COLOR=never OS_ACTIVITY_MODE=disable
git checkout -q origin/$REFX; git log -1 --oneline
if [ "$RUNNER_OS" = Linux ]; then
  win() { JOJAL_WINDOW_TEST=1 xvfb-run -a -s "-screen 0 1920x1080x24" cargo test -p jojal-app --test gpu_video -- --nocapture --test-threads=1 2>&1 | grep "색 바꾸기\|panicked\|test result\|표시  \|^error" ; }
  echo "#### 그대로"; win
  sed -i 's/if is_emulated(&renderer) \&\& !force {/if false {/' crates/app/src/gpu_video/gl.rs; git diff --stat; echo "#### 흉내 OpenGL도 씀"; win; git checkout -q .
  sed -i 's/&& !force {/{/' crates/app/src/gpu_video/gl.rs; git diff --stat; echo "#### 강제로 켜도 안 켜짐"; win; git checkout -q .
  sed -i 's/"llvmpipe", //' crates/app/src/gpu_video/gl.rs; git diff --stat; echo "#### 이름을 모름"; cargo test -p jojal-app --bin jojal-app gl:: 2>&1 | grep "FAILED\|test result\|panicked"
  exit 0
fi
CARGO_PROFILE_RELEASE_STRIP=false cargo build --release -p jojal-app 2>&1 | tail -1
app=target/release/jojal-app
if [ "$REFX" = main ]; then modes="none none"; else modes="cpu gpu"; fi
for i in 1 2 3; do for m in $modes; do
  extra=""; [ $m != none ] && extra="--frames $m"
  perl -e 'alarm 45; exec @ARGV' $app --home "$RUNNER_TEMP/j" --bench --seconds 5 --fps 60 $extra > /tmp/o 2>&1; e=$?
  echo "#### $REFX $m exit $e: $(grep '^표시  \|^색 바' /tmp/o | tr '\n' ' ')"; grep -v dlsym /tmp/o | grep "WARN\|INFO\|panick\|rror" | head -5
done; done
sleep 15; for f in $(ls -t ~/Library/Logs/DiagnosticReports/*.ips /Library/Logs/DiagnosticReports/*.ips 2>/dev/null | grep -i jojal | head -2); do echo "== $f"; python3 - "$f" <<'P'
import json,sys
t=open(sys.argv[1]).read().split('\n',1)[1]; d=json.loads(t)
print(d.get('exception'),d.get('termination'),d.get('asi'))
im=d['usedImages']
for th in d['threads']:
    if th.get('triggered'):
        for f in th['frames'][:30]: print('  ',im[f['imageIndex']].get('name'),f.get('symbol'))
P
done
