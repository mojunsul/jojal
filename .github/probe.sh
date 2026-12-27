export CARGO_TERM_COLOR=never
win() { JOJAL_WINDOW_TEST=1 timeout 300 xvfb-run -a -s "-screen 0 1920x1080x24" cargo test -p jojal-app --test gpu_video -- --nocapture --test-threads=1 2>&1; }
git checkout -q fb8562e7697a9697856dd222c893cfb0a0e55556
echo "##### FINAL clippy"; cargo clippy --workspace --all-targets -- -D warnings 2>&1 | grep -v "Compiling\|Checking" | tail -80
echo "##### FINAL app"; cargo test -p jojal-app --bin jojal-app -- --test-threads=1 2>&1 | grep -v Compiling | tail -70
echo "##### FINAL core"; cargo test -p jojal-core --lib video -- --test-threads=1 2>&1 | grep -v Compiling | tail -50
echo "##### FINAL window"; win | tail -90
git checkout -q 61eaf3f289d8b50abf030e34711518d0d520bfda
echo "##### RED app"; cargo test -p jojal-app --bin jojal-app -- --test-threads=1 2>&1 | grep "FAILED\|failed\|^error\|test result\|panicked" | tail -40
echo "##### RED core"; cargo test -p jojal-core --lib video -- --test-threads=1 2>&1 | grep "FAILED\|^error\|test result\|panicked" | tail -40
echo "##### RED window"; win | grep "FAILED\|^error\|test result\|panicked\|색 바꾸기" | tail
