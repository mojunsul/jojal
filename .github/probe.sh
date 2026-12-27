export CARGO_TERM_COLOR=never
if [ "$REFX" = main ]; then git checkout -q origin/main; extra=""; else git checkout -q 823b5f1321cc324637785e4b06ccbad5abe675e3 2>/dev/null || git checkout -q origin/feat/gpu-video-frames; extra="--frames cpu"; fi
git log -1 --oneline
cargo build --release -p jojal-app 2>&1 | tail -2
app=target/release/jojal-app
export RUST_BACKTRACE=1
echo "#### plain"; $app --home "$RUNNER_TEMP/j" --bench --seconds 6 $extra > /tmp/o 2>&1; echo "exit $?"; tail -25 /tmp/o
echo "#### plain software"; $app --home "$RUNNER_TEMP/j" --bench --seconds 6 --renderer software > /tmp/o 2>&1; echo "exit $?"; tail -5 /tmp/o
echo "#### plain gpu"; $app --home "$RUNNER_TEMP/j" --bench --seconds 6 > /tmp/o 2>&1; echo "exit $?"; tail -25 /tmp/o
echo "#### lldb"; lldb -b -o run -k 'bt all' -k quit -- $app --home "$RUNNER_TEMP/j" --bench --seconds 6 $extra 2>&1 | tail -120 & p=$!; ( sleep 60; pkill lldb ) & wait $p
