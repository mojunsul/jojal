# 일부러 깨 보기: 하나씩 깨고 시험이 잡는지 본 뒤 되돌린다.
import subprocess, sys
A='crates/app/src/notify.rs'; M='crates/app/src/notify/mac.rs'; W='crates/app/src/notify/windows.rs'
C='crates/app/src/call.rs'
common=[(A,"""    if focused {
        Style::SoundOnly""","""    if !focused {
        Style::SoundOnly"""),(A,'.unwrap_or(false)','.unwrap_or(true)'),(A,'deliver(&title, &body, style)','deliver(&title, &title, style)'),
 (A,'"io.github.mojunsul.jojal"','"io.github.mojunsul.jojal2"')]
mac=[(M,'NSBundle::mainBundle().bundleIdentifier()?;',''),(M,'content.setTitle(&NSString::from_str(title))','content.setTitle(&NSString::from_str(body))'),
 (M,'content.setBody(&NSString::from_str(body));',''),(M,'content.setSound(Some(&UNNotificationSound::defaultSound()));','')]
win=[(W,'"DisplayName", "Jojal"','"DisplayName", "PowerShell"'),(W,'set_value(&key, "IconUri", &icon.to_string_lossy())','Ok(())'),
 (W,'if fs::read(icon).ok().as_deref() != Some(ICON)','if !icon.exists()'),(W,'fs::write(icon, ICON)?;',''),(W,'size_of_val(value.as_slice()) as u32','value.len() as u32')]
bad=0
for p,a,b in common+(mac if sys.platform=='darwin' else win):
    s=open(p,encoding='utf-8',newline='').read(); assert s.count(a)==1,(p,a,s.count(a))
    open(p,'w',encoding='utf-8',newline='').write(s.replace(a,b))
    r=subprocess.run(['cargo','test','-q','-p','jojal-app','notify'],capture_output=True,text=True,encoding='utf-8',errors='replace')
    open(p,'w',encoding='utf-8',newline='').write(s)
    o=r.stdout+r.stderr; compiled='error: could not compile' not in o
    caught=r.returncode!=0 and compiled
    fails=sorted({l.split("'")[1] for l in o.splitlines() if l.startswith('thread ') and "'" in l})
    print('BREAK','잡음' if caught else ('컴파일 안 됨' if not compiled else '못 잡음'),'|',a[:60],'->',b[:50],'|',fails or o[-300:] ,flush=True)
    bad+=not caught
sys.exit(bad>0)
