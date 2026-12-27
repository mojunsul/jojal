import sys
S='packaging/mac/sign.sh'; K='packaging/mac/new-signing-key.sh'
M=[
('경고 없이 임시 서명',S,'echo "::warning title=Mac 임시 서명::','echo "'),
('망가진 키면 임시 서명으로',S,'[ -n "$id" ] || fail "$bad (인증서가 없음)"','[ -n "$id" ] || { codesign -f -s - "$app"; exit 0; }'),
('임시 키체인을 지우지 않음',S,'security delete-keychain "$keychain" 2>/dev/null || true',':'),
('서명 임시 파일을 지우지 않음',S,'  rm -rf "$work"','  :'),
('키가 있어도 임시 서명',S,'--keychain "$keychain" --sign "$id"','--sign -'),
('요약에 알리지 않음',S,'>> "$GITHUB_STEP_SUMMARY"','>/dev/null'),
('릴리스에 알리지 않음',S,'>> "$GITHUB_OUTPUT"','>/dev/null'),
('서명 로그에 키',S,'unset key\n','echo "$key"\n'),
('줄바꿈을 빼지 않음',S,"tr -d '[:space:]'",'cat'),
('임시 서명을 고정이라고 알림',S,'report "임시 서명','report "고정 서명'),
('빌드마다 다른 번들 ID',S,'--force --timestamp=none','--force --identifier "x$(/usr/bin/openssl dgst -sha1 "$app/Contents/MacOS/Jojal" | cut -c1-90 | tr -dc a-f0-9)" --timestamp=none'),
('키를 화면에 찍음',K,'copied=yes\n','copied=yes; cat "$work/key.pem"\n'),
('클립보드를 비우지 않음',K,'pbcopy < /dev/null','true'),
('키 파일을 남김',K,'  rm -rf "$work"\n','  :\n'),
('등록 화면을 열지 않음',K,'open "https','echo "https'),
('코드 서명용이 아닌 인증서',K,'critical, codeSigning','critical, serverAuth'),
]
if len(sys.argv)==1: print(len(M)); sys.exit()
n,f,a,b=M[int(sys.argv[1])]
s=open(f).read(); assert a in s,(n,a)
open(f,'w').write(s.replace(a,b)); print(n)
