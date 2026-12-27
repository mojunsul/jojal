export CARGO_TERM_COLOR=never OS_ACTIVITY_MODE=disable
sw_vers; system_profiler SPDisplaysDataType 2>/dev/null | head -12
if [ "$REFX" = loop ]; then
  git checkout -q origin/feat/gpu-video-frames
  mkdir -p crates/core/examples; cat > crates/core/examples/loop.rs <<'R'
use jojal_core::video::*;
fn main(){
  let hs: Vec<_> = (0..2).map(|_| std::thread::spawn(|| { let mut p=TestPattern::new(1920,1080); let mut rgba=vec![0u8;rgba_len(1920,1080)];
    for _ in 0..1500 { let b=p.next_frame(); write_rgba(&b,&mut rgba); let y=YuvFrame::new(Box::new(b)); std::hint::black_box(y.i420()); } })).collect();
  for h in hs { h.join().unwrap(); } println!("done");
}
R
  cargo build --release -p jojal-core --example loop 2>&1 | tail -1
  x=$(find target/release -name 'loop' -type f -perm +111 | head -1); [ -z "$x" ] && x=target/release/examples/loop
  for i in 1 2 3 4 5 6; do $x 2>&1 | tail -2; echo "#### loop $i exit ${PIPESTATUS[0]}"; done
  exit 0
fi
git checkout -q origin/$REFX; git log -1 --oneline
CARGO_PROFILE_RELEASE_STRIP=false cargo build --release -p jojal-app 2>&1 | tail -1
app=target/release/jojal-app
go() { n=$1; shift; perl -e 'alarm 30; exec @ARGV' $app --home "$RUNNER_TEMP/j" --bench --seconds 4 --fps 60 "$@" > /tmp/o 2>&1; echo "#### $REFX $n exit $?: $(grep '^표시  ' /tmp/o)"; }
for i in 1 2 3 4 5 6; do go "software synth" --renderer software; go "gpu loopback" --source loopback; [ $REFX = main ] && go "gpu synth"; done
sleep 12; for f in $(ls -t ~/Library/Logs/DiagnosticReports/*.ips 2>/dev/null | grep -i jojal | head -5); do echo "== $f"; python3 - "$f" <<'P'
import json,sys
t=open(sys.argv[1]).read().split('\n',1)[1]; d=json.loads(t)
im=d['usedImages']
for th in d['threads']:
    if th.get('triggered'):
        for f in th['frames'][:14]: print('  ',im[f['imageIndex']].get('name'),str(f.get('symbol'))[:110])
P
done
