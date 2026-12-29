"""코드를 하나씩 일부러 깨고 시험이 알아채는지 본다. usage: mut.py [이름 앞부분...]"""
import subprocess,sys,os,time
C='crates/core/src/'; E=C+'call.rs'; T=C+'turn.rs'; S=C+'share.rs'; A='crates/app/src/share.rs'
U='crates/app/ui/'
CORE=['cargo','test','-p','jojal-core','--lib','--','--test-threads=4','turn','shar','control_messages','old_apps','handle','forward','plan','leaving','probe']
NET=['cargo','test','-p','jojal-core','--test','one_sharer']
APP=['cargo','test','-p','jojal-app','--bin','jojal-app','--','--test-threads=1','share::','full_view::','shares_at_a_time','sharing']
M=[
# 차례 규칙
('t1',T,"        others.chain(self.mine.map(|s| (s, self.me))).min()","        others.chain(self.mine.map(|s| (s, self.me))).max()",CORE),
('t2',T,"let others = self.others.iter().map(|(k, c)| (c.since, *k));","let others = self.others.iter().map(|(k, _)| (0, *k));",CORE),
('t3',T,"now.max(last.saturating_add(1))","now",CORE),
('t4',T,"if old_app && self.others.get(&who).is_some_and(|c| c.old_app) {","if false {",CORE),
('t5',T,"(since, who) < (mine, self.me)","since < mine",CORE),
('t6',T,"!c.old_app && c.told","c.told",CORE),
('t7',T,"                c.told = Some(winner);\n","",CORE),
('t8',T,"*k != winner && ","",CORE),
('t9',T,"        self.mine = None;\n","",CORE),
('t10',T,"        self.others.remove(who);\n","        let _ = who;\n",CORE),
('t11',T,".chain(self.mine).max()",".max()",CORE),
# 엔진
('e1',E,"        if let Some(name) = self.share.taken_by() {\n            bail!(\"{name} 님이 공유하고 있어요\");\n        }\n","",CORE),
('e2',E,"            if was_sharing {","            if false {",CORE),
('e3',E,"let picking = config.target == CaptureTarget::Picker;","let picking = true;",CORE),
('e4',E,"        self.picking = false;\n        if sharing {","        if sharing {",CORE),
('e5',E,"            self.turn.stop_mine();\n","",CORE),
('e6',E,"            self.turn.start_mine(now_ms());\n","            self.turn.start_mine(0);\n",CORE),
('e7',E,"            since: self.turn.mine(),\n","            since: None,\n",CORE),
('e8',E,"        self.share_over = false;\n","",CORE),
('e9',E,"        if !self.picking {\n            self.on_share_changed(true, None);\n        }\n","        self.on_share_changed(true, None);\n",CORE),
('e10',E,"        if std::mem::replace(&mut self.share_over, true) {","        self.share_over = true;\n        if false {",CORE),
('e11',E,"            self.give_way(friend);\n            return false;","            let _ = friend;",CORE),
('e12',E,"        if self.share_over {\n            self.share.stop();\n        }\n","",CORE),
('e13',E,"        !self.share_over\n    }","        true\n    }",CORE),
('e14',E,"        let stopped = self.share.stop();\n        if !stopped","        let stopped = self.share.is_sharing();\n        if !stopped",CORE),
('e15',E,"        if !stopped && !self.sharing {\n            return;\n        }\n","",CORE),
('e16',E,"        let who = if self.friends.contains(&to) {","        let who = if true {",CORE),
('e17',E,"        if !known && self.turn.loses_to(since, winner) {","        if self.turn.loses_to(since, winner) {",CORE),
('e18',E,"        if !known && self.turn.loses_to(since, winner) {","        if !known {",CORE),
('e17b',E,"winner == self.me || self","self",CORE),
('e19',E,"            self.share.set_taken_by(shown.map(|k| self.name(&k)));\n","",CORE),
('e20',E,"for (who, sharing) in [(before, false), (shown, true)] {","for (who, sharing) in [(shown, true), (before, false)] {",CORE),
('e21',E,"for (who, sharing) in [(before, false), (shown, true)] {","for (who, sharing) in [(shown, true)] {let _ = before;",CORE),
('e22',E,"            self.send_control(&loser, &ControlMessage::ShareBusy { key, since });\n","            let _ = (loser, key, since);\n",CORE),
('e23',E,"        self.give_way(winner);\n    }\n\n    /// 공유 소리","        let _ = winner;\n    }\n\n    /// 공유 소리",CORE),
('e24',E,"        if !matches!(ev, CaptureEvent::Failed(_)) && !self.may_share() {","        if !self.may_share() {",CORE),
('e25',E,"        if !matches!(ev, CaptureEvent::Failed(_)) && !self.may_share() {","        if false {",CORE),
('e26',E,"                if self.picking {","                if false {",CORE),
('e27',E,"                    self.send_control(&peer, &self.share_message());\n","",CORE),
('e28',E,"if self.shown_sharer == Some(peer) {","if self.turn.has(&peer) {",CORE),
('e29',E,"            self.replan();\n            self.settle_share();\n","            self.replan();\n",CORE),
('e30',E,"            self.turn.stop(peer);\n","",CORE),
('e31',E,"        self.settle_share();\n    }\n\n    fn share_message","    }\n\n    fn share_message",CORE),
('e32',E,"            self.on_sharer_gone(peer);\n        }\n        self.settle_share();","            self.on_sharer_gone(peer);\n        }",CORE),
('e33',E,"            self.remote_plans.remove(&peer);\n            self.on_sharer_gone(peer);\n        }\n        self.settle","            self.on_sharer_gone(peer);\n        }\n        self.settle",CORE),
('e34',E,"can_forward: !self.turn.has(&s.peer)","can_forward: true",CORE),
('e35',E,"            self.picking = false;\n            self.emit(CallEvent::ShareStopped { reason });","            let _ = reason;",CORE),
('e36',E,"            self.on_share_ended(Some(format!","            self.on_share_ended(Some(format!",None),
('s1',S,'        #[serde(default, skip_serializing_if = "Option::is_none")]\n        since','        #[serde(default)]\n        since',CORE),
# 진짜 연결
('n1',E,"            self.send_control(&loser, &ControlMessage::ShareBusy { key, since });\n","            let _ = (loser, key, since);\n",NET),
('n2',E,"            self.turn.start_mine(now_ms());\n","            self.turn.start_mine(u64::from(self.me.to_string().as_bytes()[0]) * now_ms());\n",None),
('n3',T,"self.others.iter().map(|(k, c)| (c.since, *k));","self.others.iter().map(|(k, c)| (c.since + 5000, *k));",NET),
# 앱
('a1',A,"        if w.get_remote_sharing() {","        if false {",APP),
('a2',U+'app.slint',"            root.share-picker-open = false;\n","",APP),
('a3',U+'app.slint',"root.remote-sharing && !root.sharing ? root.remote-sharer","root.remote-sharing ? root.remote-sharer",APP),
('a4',U+'controls.slint',"                why-not: root.share-why-not;\n","",APP),
('a5',U+'full.slint',"                    why-not: root.share-why-not;\n","",APP),
('a6',U+'controls.slint',"            clicked => { if root.can { root.clicked(); } }","            clicked => { root.clicked(); }",APP),
('a7',U+'controls.slint',"    accessible-action-default => { if root.can {","    accessible-action-default => { if root.enabled {",APP),
('a8',U+'controls.slint',"    accessible-enabled: root.can;","    accessible-enabled: root.enabled;",APP),
('a9',U+'controls.slint','if root.why-not != "" && area.has-hover:','if root.why-not != "":',APP),
('a10',U+'controls.slint',"        y: -self.height - 10px;","        y: 10px;",APP),
('a11',U+'controls.slint',"        x: (parent.width - self.width) / 2;\n        y: -self","        x: 0px;\n        y: -self",APP),
('a12',A,"        } else if s.as_deref() == Some(name) {","        } else {",APP),
('a13',U+'controls.slint',"        enabled: root.can;\n","        enabled: root.enabled;\n",APP),
]
want=sys.argv[1:]
os.environ.setdefault('JOJAL_TEST_PATIENCE','20')
missed=[]
def failed(out): return sorted({l.split()[1].split('::')[-1] for l in out.splitlines() if l.startswith('test ') and l.endswith('FAILED')})
used=[]
for name,_,_,_,cmd in M:
    if cmd and cmd not in used and any(name==w for w in want): used.append(cmd)
for cmd in used:
    r=subprocess.run(cmd,capture_output=True,text=True); out=r.stdout+r.stderr
    print('깨기 전',cmd[4:7],r.returncode,failed(out),[l for l in out.splitlines() if l.startswith('test result')],flush=True)
    if r.returncode: print(out[-6000:]); sys.exit(1)
for name,path,a,b,cmd in M:
    if cmd is None or (want and not any(name==w or (w.isalpha() and name.startswith(w)) for w in want)): continue
    src=open(path).read()
    if src.count(a)!=1: print(name,'자리를 못 찾음',src.count(a),flush=True); missed.append(name); continue
    open(path,'w').write(src.replace(a,b))
    t=time.time()
    try:
        r=subprocess.run(cmd,capture_output=True,text=True,timeout=900); out=r.stdout+r.stderr; code=r.returncode
    except subprocess.TimeoutExpired: out='timeout'; code=99
    finally: open(path,'w').write(src)
    if code==0: res='놓침'; missed.append(name)
    elif 'could not compile' in out or 'error[' in out: res='빌드 안 됨'; missed.append(name); print('\n'.join(l for l in out.splitlines() if l.startswith('error'))[:400])
    else: res='잡음 '+(','.join(failed(out)) or '(시험이 끝나지 않음)')[:160]
    print(f'{name} {res} ({time.time()-t:.0f}s)',flush=True)
print('다시 볼 것:',missed)
