export CARGO_TERM_COLOR=never OS_ACTIVITY_MODE=disable
here=$(cd "$(dirname "$0")" && pwd)
reports() { sleep 12; for f in $(ls -t ~/Library/Logs/DiagnosticReports/*.ips 2>/dev/null | grep -i "$1" | head -"$2"); do echo "== $f"; python3 "$here/ips.py" "$f"; done; }
case "$PART" in
gl-only)
  sw_vers
  clang -O1 -g -framework Cocoa -framework OpenGL "$here/gl_only.m" -o gl_only || exit 1
  for mode in fbo window; do for i in 1 2 3 4 5 6; do
    perl -e 'alarm 60; exec @ARGV' ./gl_only $mode 15 > out.txt 2>&1; echo "#### $mode $i exit $?: $(tr '\n' ' ' < out.txt | cut -c1-300)"
  done; done
  reports gl_only 2 ;;
app|app-check)
  # app-check: 버퍼를 버리기 직전에 앞 8바이트(원래 주소)가 그대로인지 본다 (이 가지에만 있는 변경)
  [ "$PART" = app-check ] && git apply "$here/header-check.patch"
  CARGO_PROFILE_RELEASE_STRIP=false cargo build --release -p jojal-app 2>&1 | tail -2
  app=target/release/jojal-app
  go() { n=$1; shift; perl -e 'alarm 60; exec @ARGV' "$@" $EXTRA > out.txt 2>&1; echo "#### $n exit $?: $(grep '^표시  ' out.txt) $(grep -m1 HEADER out.txt)"; grep -m3 -i 'malloc\|gmalloc\|guard' out.txt; }
  bench="$app --home $RUNNER_TEMP/j --bench --seconds 4 --fps 60"
  for i in 1 2 3 4 5 6 7 8; do go "gpu synth" $bench; go "gpu loopback" $bench --source loopback; go "software loopback" $bench --renderer software --source loopback; done
  reports jojal-app 3
  if [ "$PART" = app ]; then
    rm -f ~/Library/Logs/DiagnosticReports/*.ips
    # 앞이나 뒤를 넘어 쓰거나 버린 뒤에 쓰면 그 자리에서 바로 꺼지게 하는 malloc
    for before in 0 1; do for i in 1 2 3; do
      go "gmalloc before=$before" env DYLD_INSERT_LIBRARIES=/usr/lib/libgmalloc.dylib MALLOC_PROTECT_BEFORE=$before $bench --seconds 8
    done; done
    reports jojal-app 3
  fi ;;
linux-asan)
  rustup toolchain install nightly --profile minimal -c rust-src > /dev/null 2>&1
  export RUSTFLAGS=-Zsanitizer=address ASAN_OPTIONS=detect_leaks=0:abort_on_error=1
  t=x86_64-unknown-linux-gnu
  cargo +nightly test --target $t -p jojal-core --lib video:: -- --test-threads=1 2>&1 | tail -40
  cargo +nightly build --target $t -p jojal-app 2>&1 | tail -2
  for i in 1 2 3; do for s in synthetic loopback; do
    xvfb-run -a -s "-screen 0 1920x1080x24" target/$t/debug/jojal-app --home "$RUNNER_TEMP/j" --bench --seconds 15 --size 1280x720 --source $s --frames gpu > out.txt 2>&1
    echo "#### asan $s $i exit $?: $(grep '^표시  ' out.txt)"; grep -m1 -A25 'ERROR: AddressSanitizer' out.txt
  done; done ;;
esac
exit 0
