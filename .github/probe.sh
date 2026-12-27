export CARGO_TERM_COLOR=never
cargo build --release -p jojal-app 2>&1 | tail -2
app=target/release/jojal-app
run() { if [ "$RUNNER_OS" = Linux ]; then xvfb-run -a -s "-screen 0 1920x1080x24" "$@"; else "$@"; fi; }
for i in 1 2 3; do for source in synthetic loopback; do for frames in cpu auto; do
echo "#### $i $source $frames"
RUST_LOG=warn,jojal_app::gpu_video=info run $app --home "$RUNNER_TEMP/j" --bench --seconds 8 --fps 60 --source $source --frames $frames 2>&1 | grep "색 바꾸기\|표시  \|지연  \|RGBA\|화면 그\|CPU  \|메모리  "
done; done; done
