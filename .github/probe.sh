export CARGO_TERM_COLOR=never OS_ACTIVITY_MODE=disable OS_ACTIVITY_DT_MODE=NO
git checkout -q origin/$REFX; git log -1 --oneline
CARGO_PROFILE_RELEASE_STRIP=false cargo build --release -p jojal-app 2>&1 | tail -1
app=target/release/jojal-app
if [ "$REFX" = main ]; then modes="none none"; else modes="cpu auto"; fi
for i in 1 2 3 4 5; do for m in $modes; do
  extra=""; [ $m != none ] && extra="--frames $m"
  lldb -b -o run -k 'bt 40' -k quit -- $app --home "$RUNNER_TEMP/j" --bench --seconds 5 --fps 60 $extra > /tmp/o 2>&1
  echo "#### $REFX $m: $(grep '^표시  ' /tmp/o)"; grep -v "dlsym" /tmp/o | grep "stop reason\|frame #\|exited" | cut -c1-170 | head -45
done; done
