export CARGO_TERM_COLOR=never
cargo build --release -p jojal-app 2>&1 | tail -2
app=target/release/jojal-app
if [ "$RUNNER_OS" = macOS ]; then
  for fps in 30 60; do for frames in cpu auto; do
    echo "#### $fps $frames"
    RUST_LOG=warn,jojal_app=info $app --home "$RUNNER_TEMP/j" --bench --seconds 8 --fps $fps --frames $frames 2>&1 | tail -25; echo "exit ${PIPESTATUS[0]}"
  done; done
  ls ~/Library/Logs/DiagnosticReports/ 2>/dev/null; f=$(ls ~/Library/Logs/DiagnosticReports/*jojal* 2>/dev/null | tail -1); [ -n "$f" ] && head -c 6000 "$f"
  exit 0
fi
cat > /tmp/threads.py <<'P'
# 앱의 스레드마다 쓴 CPU를 나눠 잰다: llvmpipe(가짜 GPU)와 앱이 하는 일을 가르려고.
import subprocess,sys,time,os,glob,collections
app,home,source,frames=sys.argv[1:5]
p=subprocess.Popen([app,'--home',home,'--bench','--seconds','14','--fps','60','--source',source,'--frames',frames,'--size','1920x1080'],stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
def snap():
    d=collections.Counter()
    for t in glob.glob(f'/proc/{p.pid}/task/*/stat'):
        try: s=open(t).read()
        except OSError: continue
        name=s[s.index('(')+1:s.rindex(')')]; f=s[s.rindex(')')+2:].split()
        d[name]+=int(f[11])+int(f[12])
    return d
time.sleep(5); a=snap(); t0=time.time(); time.sleep(8); b=snap(); dt=time.time()-t0
hz=os.sysconf('SC_CLK_TCK'); u={k:(b[k]-a[k])/hz/dt*100 for k in b}
out=p.communicate()[0]
fps=[l for l in out.splitlines() if l.startswith('표시')]
gpu=sum(v for k,v in u.items() if 'llvmpipe' in k)
rest=sorted(((v,k) for k,v in u.items() if 'llvmpipe' not in k and v>=.5),reverse=True)
print(source,frames,'앱 스레드 합 %.0f%%'%sum(v for v,_ in rest),'llvmpipe %.0f%%'%gpu,' '.join('%s=%.1f'%(k,v) for v,k in rest),fps[0] if fps else out[-200:])
P
for i in 1 2 3; do for source in synthetic loopback; do for frames in cpu auto; do
xvfb-run -a -s "-screen 0 1920x1080x24" python3 /tmp/threads.py $app "$RUNNER_TEMP/j" $source $frames; done; done; done
