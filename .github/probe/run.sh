export CARGO_TERM_COLOR=never OS_ACTIVITY_MODE=disable
here=$(cd "$(dirname "$0")" && pwd)
reports() { sleep 12; for f in $(ls -t ~/Library/Logs/DiagnosticReports/*.ips 2>/dev/null | grep -i "$1" | head -"$2"); do echo "== $f"; python3 "$here/ips.py" "$f"; done; }
case "$PART" in
gl-only)
  sw_vers
  clang -O1 -g -framework Cocoa -framework OpenGL "$here/gl_only.m" -o gl_only || exit 1
  for mode in resize resize-update; do for i in 1 2 3 4; do
    perl -e 'alarm 60; exec @ARGV' ./gl_only $mode 15 > out.txt 2>&1; echo "#### $mode $i exit $?: $(tr '\n' ' ' < out.txt | cut -c1-300)"
  done; done
  reports gl_only 2 ;;
app)
  git apply "$here/variants.patch"
  CARGO_PROFILE_RELEASE_STRIP=false cargo build --release -p jojal-app 2>&1 | tail -2
  app=target/release/jojal-app
  bench="$app --home $RUNNER_TEMP/j --bench --fps 60"
  go() { n=$1; shift; perl -e 'alarm 60; exec @ARGV' "$@" > out.txt 2>&1; echo "#### $n exit $?: $(grep '^표시  ' out.txt) $(grep SIZE out.txt | tr '\n' ';')"; grep -m4 -i 'malloc_\|illegal\|error for object' out.txt; }
  case "$RUN" in
  variants) for i in 1 2 3 4 5 6 7 8; do for v in none update nosize; do go "$v" env JOJAL_PROBE=$v $bench --seconds 4; done; done; reports jojal-app 1 ;;
  gmalloc) for before in 0 1; do for i in 1 2 3; do
      go "gmalloc before=$before" env DYLD_INSERT_LIBRARIES=/usr/lib/libgmalloc.dylib MALLOC_PROTECT_BEFORE=$before MallocStackLogging=1 $bench --seconds 12
    done; done; reports jojal-app 4 ;;
  esac ;;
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
