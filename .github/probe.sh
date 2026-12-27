export CARGO_TERM_COLOR=never
if [ "$SHARD" = 0 ]; then
  echo "##### clippy"; cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings 2>&1 | grep -v "Compiling\|Checking" | tail -60
  echo "##### window"; JOJAL_WINDOW_TEST=1 xvfb-run -a -s "-screen 0 1920x1080x24" cargo test -p jojal-app --test gpu_video -- --nocapture --test-threads=1 2>&1 | grep -v Compiling | tail -90
else
  python3 .github/mutate.py $((SHARD-1)) 4
fi
echo "##### END"
