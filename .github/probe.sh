#!/usr/bin/env bash
f=crates/core/src/call.rs
t() { cargo test -p jojal-core --lib -- --test-threads=1 keys_change encryption_is_attached pictures_wait 2>&1 | grep -aE '^test call.*(ok|FAILED)|panicked|test result|^error'; }
git fetch -q --depth=1 origin fix/encrypt-before-connecting; git checkout -q FETCH_HEAD -- crates/core
echo "MUT 0: 그대로"; t
cp $f /tmp/call.rs
m() { echo "MUT $1"; cp /tmp/call.rs $f; python3 - "$2" "$3" <<'P'
import sys
p='crates/core/src/call.rs'; s=open(p).read(); a,b=sys.argv[1:]
assert s.count(a)==1,(s.count(a),a); open(p,'w').write(s.replace(a,b))
P
t; }
m "1: 제안만 하고 끝나도 키를 바꿈" "s.connected || s.remote_session.is_some()" "s.connected || !s.sender_cryptors.is_empty()"
m "2: 응답까지 받았어도 키를 안 바꿈" "s.connected || s.remote_session.is_some()" "s.connected"
m "3: 제안 전에 붙이지 않음" "        self.attach_cryptors(&peer);
        self.signaling" "        self.signaling"
m "4: 응답하는 쪽이 붙이지 않음" "                self.attach_cryptors(&from);
" ""
exit 0
