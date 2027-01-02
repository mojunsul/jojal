use jojal_core::camera::{CameraProblem, CameraTarget};
use jojal_core::capture::CaptureTarget;
use jojal_core::lobby::{FriendStatus, Person};
use jojal_core::profile::Friends;
use jojal_core::protocol::Tag;
use jojal_core::{Handle, PublicKey};
use slint::ComponentHandle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::*;
use crate::testing::{
    key, needs_drawing, on_ui, pump, quiet_lobby, runtime, state, wait_state, wait_until, window,
    TempDir,
};

fn peers(w: &AppWindow) -> Vec<PeerItem> {
    w.get_peers().iter().collect()
}

fn names(w: &AppWindow) -> Vec<String> {
    peers(w).iter().map(|p| p.name.to_string()).collect()
}

/// 이벤트 하나를 화면에 반영하고 상태 줄을 돌려준다.
fn show(w: &AppWindow, ev: CallEvent) -> String {
    w.set_status_text("".into());
    show_event(&w.as_weak(), ev);
    pump();
    w.get_status_text().to_string()
}

fn name(n: &str) -> String {
    n.to_owned()
}

fn connected(n: &str) -> CallEvent {
    CallEvent::Connected {
        name: name(n),
        elapsed: Duration::from_millis(120),
    }
}

#[test]
fn joining_and_waiting() {
    on_ui(|| {
        let w = window();
        assert_eq!(show(&w, CallEvent::Joined { others_in_room: 0 }), "");
        assert_eq!(
            show(&w, CallEvent::Joined { others_in_room: 2 }),
            "이미 2명이 통화하고 있어요"
        );
        assert_eq!(show(&w, CallEvent::WaitingForFriend), "");
        assert!(show(&w, CallEvent::StrangerIgnored { key: key() }).contains("친구가 아닌 사람"));
        assert_eq!(show(&w, CallEvent::Warning("조심".into())), "조심");
        assert!(show(&w, CallEvent::ServerLost).contains("이어진 통화는 계속돼요"));
        assert!(show(&w, CallEvent::ServerBack).contains("다시 이어졌어요"));
    });
}

#[test]
fn friends_come_and_go() {
    on_ui(|| {
        let w = window();
        let text = show(&w, CallEvent::Connecting { name: name("가") });
        assert_eq!(text, "가 님과 연결하고 있어요");
        assert_eq!(peers(&w)[0].state_text, "연결 중");
        assert_eq!(w.get_call_title(), "가 님과 연결 중");
        assert!(!w.get_peer_connected() && !peers(&w)[0].connected);

        assert_eq!(show(&w, connected("가")), "가 님과 이어졌어요");
        assert_eq!(w.get_call_title(), "가 님과 통화 중");
        assert_eq!(peers(&w)[0].state_text, "");
        assert!(w.get_peer_connected() && peers(&w)[0].connected);
        assert_eq!(show(&w, connected("나")), "나 님과 이어졌어요");
        assert_eq!(w.get_call_title(), "2명과 통화 중");
        assert_eq!(names(&w), ["가", "나"]);

        show(&w, CallEvent::ChatReady { name: name("가") });
        assert!(w.get_chat_ready());
        assert_eq!(
            show(&w, CallEvent::PeerLeft { name: name("가") }),
            "가 님이 나갔어요"
        );
        assert_eq!(names(&w), ["나"]);
        assert_eq!(w.get_call_title(), "나 님과 통화 중");
        assert!(w.get_chat_ready(), "남은 친구와 채팅은 계속됨");
        show(&w, CallEvent::PeerLeft { name: name("나") });
        assert!(!w.get_chat_ready() && !w.get_peer_connected());
    });
}

#[test]
fn a_lost_friend_keeps_the_tile() {
    on_ui(|| {
        let w = window();
        show(&w, connected("가"));
        show(
            &w,
            CallEvent::RemoteShare {
                name: name("가"),
                sharing: true,
            },
        );
        set_peer_secure(&w, "가", true);
        assert!(peers(&w)[0].secure);
        let text = show(
            &w,
            CallEvent::ConnectionLost {
                name: name("가"),
                reason: "끊김".into(),
            },
        );
        assert_eq!(text, "가 님과 연결이 끊겼어요: 끊김");
        let p = &peers(&w)[0];
        assert_eq!(p.state_text, "다시 연결 중");
        assert!(!p.connected && !p.secure && p.sharing);
        assert_eq!(w.get_call_title(), "가 님과 연결 중");
        // 다시 이어지면 같은 칸을 쓴다. 자물쇠는 새로 확인될 때까지 꺼져 있다.
        show(&w, connected("가"));
        assert_eq!(peers(&w).len(), 1);
        assert!(!peers(&w)[0].secure);
    });
}

#[test]
fn a_lock_stays_while_connected() {
    on_ui(|| {
        let w = window();
        show(&w, connected("가"));
        show(&w, connected("나"));
        set_peer_secure(&w, "나", true);
        show(&w, connected("나"));
        let locks: Vec<_> = peers(&w).iter().map(|p| p.secure).collect();
        assert_eq!(locks, [false, true]);
        set_peer_secure(&w, "나", false);
        set_peer_secure(&w, "없는 사람", true);
        assert!(peers(&w).iter().all(|p| !p.secure));
    });
}

#[test]
fn host_and_people_sent_out() {
    on_ui(|| {
        let w = window();
        for n in ["가", "나", "다"] {
            show(&w, connected(n));
        }
        let text = show(
            &w,
            CallEvent::Host {
                name: name("나"),
                me: true,
            },
        );
        assert!(w.get_is_host() && text.contains("내가 방장"));
        assert_eq!(
            show(
                &w,
                CallEvent::Host {
                    name: name("가"),
                    me: false
                }
            ),
            "가 님이 방장이에요"
        );
        assert!(!w.get_is_host());
        let text = show(
            &w,
            CallEvent::PeerKicked {
                name: name("나"),
                by: name("가"),
            },
        );
        assert_eq!(text, "가 님이 나 님을 내보냈어요");
        assert_eq!(names(&w), ["가", "다"]);
        show(&w, CallEvent::PeerBlocked { name: name("다") });
        assert_eq!(names(&w), ["가"]);
    });
}

#[test]
fn chat_lines() {
    on_ui(|| {
        let w = window();
        show(
            &w,
            CallEvent::Chat {
                name: name("가"),
                text: "안녕".into(),
            },
        );
        push_chat(&w, "나", "응", true);
        let lines: Vec<_> = w
            .get_chat()
            .iter()
            .map(|l| (l.who.to_string(), l.text.to_string(), l.mine))
            .collect();
        assert_eq!(
            lines,
            [
                (name("가"), name("안녕"), false),
                (name("나"), name("응"), true)
            ]
        );
    });
}

#[test]
fn sharing_my_screen_and_theirs() {
    on_ui(|| {
        let w = window();
        show(&w, connected("가"));
        show(&w, connected("나"));
        let share = |sharing| CallEvent::RemoteShare {
            name: name("나"),
            sharing,
        };
        assert_eq!(show(&w, share(true)), "나 님이 화면을 공유하고 있어요");
        assert_eq!(
            peers(&w).iter().map(|p| p.sharing).collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(show(&w, share(false)), "나 님이 화면 공유를 멈췄어요");
        assert!(!peers(&w)[1].sharing);

        show(
            &w,
            CallEvent::ShareStarted {
                width: 1920,
                height: 1080,
            },
        );
        assert!(w.get_sharing());
        assert!(w.get_sharing_text() == "내 화면을 공유하고 있어요");
        show(
            &w,
            CallEvent::ShareResized {
                width: 1280,
                height: 720,
            },
        );
        assert!(w.get_sharing());

        w.set_share_stats("숫자".into());
        w.set_remote_sharing(true);
        let stopped = |reason: Option<&str>| CallEvent::ShareStopped {
            reason: reason.map(Into::into),
        };
        assert_eq!(
            show(&w, stopped(Some("창이 닫힘"))),
            "화면 공유가 멈췄어요: 창이 닫힘"
        );
        assert!(!w.get_sharing());
        assert_eq!(w.get_sharing_text(), "내 화면을 공유하고 있어요");
        assert_eq!(w.get_share_stats(), "숫자", "친구 화면의 숫자는 남음");
        w.set_remote_sharing(false);
        assert_eq!(show(&w, stopped(None)), "화면 공유를 멈췄어요");
        assert_eq!(w.get_share_stats(), "");
    });
}

#[test]
fn a_weak_signal_is_told_on_both_sides() {
    // 확정 디자인(통화 화면 아래 막대 왼쪽): "신호가 약해서 화질을 낮췄어요". 크기는 화면 위 숫자에 있다.
    on_ui(|| {
        let w = window();
        show(&w, connected("가"));
        show(&w, connected("나"));
        let started = || CallEvent::ShareStarted {
            width: 1920,
            height: 1080,
        };
        show(&w, started());
        let mine = |who: &str, height| CallEvent::ShareLowered {
            name: name(who),
            height,
        };
        let sent = "신호가 약해서 화질을 낮췄어요";
        show(&w, mine("가", Some(720)));
        assert_eq!(w.get_weak_text(), sent);
        // 한 명이라도 낮췄으면 남는다
        show(&w, mine("나", Some(540)));
        show(&w, mine("가", None));
        assert_eq!(w.get_weak_text(), sent);
        show(&w, mine("나", None));
        assert_eq!(w.get_weak_text(), "", "모두 돌아오면 사라짐");
        show(&w, mine("가", Some(720)));
        show(&w, CallEvent::ShareStopped { reason: None });
        assert_eq!(w.get_weak_text(), "");
        show(&w, mine("가", Some(720)));
        show(&w, started());
        assert_eq!(w.get_weak_text(), "", "새 공유는 원래 크기부터");

        let theirs = |height| CallEvent::RemoteShareLowered {
            name: name("나"),
            height,
        };
        let share = |sharing| CallEvent::RemoteShare {
            name: name("나"),
            sharing,
        };
        let seen = "나 님 신호가 약해서 화질이 낮아졌어요";
        show(&w, share(true));
        show(&w, theirs(Some(720)));
        assert_eq!(w.get_weak_text(), seen);
        show(&w, theirs(None));
        assert_eq!(w.get_weak_text(), "");
        show(&w, theirs(Some(540)));
        assert_eq!(w.get_weak_text(), seen);
        // 내 쪽도 낮췄으면 내 안내가 먼저
        show(&w, mine("가", Some(720)));
        assert_eq!(w.get_weak_text(), sent);
        show(&w, mine("가", None));
        assert_eq!(w.get_weak_text(), seen);
        show(&w, share(false));
        assert_eq!(w.get_weak_text(), "");
        // 통화가 끝나면 모두 지운다
        show(&w, share(true));
        show(&w, theirs(Some(720)));
        show(&w, mine("가", Some(720)));
        show(
            &w,
            CallEvent::Stopped {
                reason: "끝".into(),
            },
        );
        assert_eq!(w.get_weak_text(), "");
    });
}

#[test]
fn share_button_works_again_after_the_picker_is_cancelled() {
    on_ui(|| {
        let w = window();
        w.set_call_phase("in-call".into());
        // 공유 버튼을 누르면 시작하는 동안 회색이 된다.
        w.set_share_starting(true);
        // macOS 고르기 화면을 취소하면 캡처가 멈춘다.
        let text = show(
            &w,
            CallEvent::ShareStopped {
                reason: Some("macOS 고르기 화면에서 고르지 않았어요".into()),
            },
        );
        assert_eq!(
            text,
            "화면 공유가 멈췄어요: macOS 고르기 화면에서 고르지 않았어요"
        );
        assert!(!w.get_sharing());
        assert!(
            !w.get_share_starting(),
            "공유 버튼을 다시 누를 수 있어야 함"
        );
    });
}

#[test]
fn everything_is_cleared_when_the_call_stops() {
    on_ui(|| {
        let w = window();
        show(&w, connected("가"));
        show(&w, CallEvent::ChatReady { name: name("가") });
        show(
            &w,
            CallEvent::Host {
                name: name("나"),
                me: true,
            },
        );
        show(
            &w,
            CallEvent::ShareStarted {
                width: 2,
                height: 2,
            },
        );
        w.set_share_starting(true);
        w.set_remote_sharing(true);
        w.set_remote_sharer("가".into());
        w.set_share_stats("숫자".into());
        w.set_share_has_sound(true);
        w.set_share_volume(30);
        w.set_call_phase("in-call".into());
        let text = show(
            &w,
            CallEvent::Stopped {
                reason: "꺼짐".into(),
            },
        );
        assert_eq!(text, "통화가 끝났어요: 꺼짐");
        assert_eq!(w.get_call_phase(), "idle");
        assert!(peers(&w).is_empty());
        assert!(!w.get_peer_connected() && !w.get_chat_ready() && !w.get_is_host());
        assert!(!w.get_sharing() && !w.get_share_starting() && !w.get_remote_sharing());
        assert!(!w.get_share_has_sound() && w.get_share_volume() == 100);
        assert_eq!(
            (w.get_remote_sharer(), w.get_share_stats()),
            Default::default()
        );
        assert_eq!(w.get_ringing().row_count(), 0);
    });
}

#[test]
fn chat_text_is_not_written_to_the_log() {
    let line = log_line(&CallEvent::Chat {
        name: name("가"),
        text: "비밀 이야기".into(),
    });
    assert_eq!(line, "채팅 받음: 가");
    let left = CallEvent::PeerLeft { name: name("가") };
    assert_eq!(log_line(&left), r#"PeerLeft { name: "가" }"#);
}

// ---- 전화 상황 ----

struct PhoneRig {
    phone: Phone,
    w: AppWindow,
    _lobby: UnboundedReceiver<LobbyEvent>,
    _rt: tokio::runtime::Runtime,
    _dir: TempDir,
}

fn status(name: &str, key: PublicKey, online: bool) -> FriendStatus {
    FriendStatus {
        name: name.into(),
        key,
        tag: Tag::of(&key),
        online,
        color: None,
        chat: true,
    }
}

fn phone() -> PhoneRig {
    let (dir, rt, w) = (TempDir::new(), runtime(), window());
    let me = Arc::new(Identity::generate().unwrap());
    let (lobby, events) = quiet_lobby(&rt, &me, &Profile::at(&dir.0));
    let mut s = state(&me.public_key());
    s.friends = vec![status("가", key(), true), status("나", key(), false)];
    PhoneRig {
        phone: Phone {
            window: w.as_weak(),
            lobby,
            state: Some(s),
            incoming: vec![],
            room: None,
            server_lost: false,
            view: CallView::default(),
            joining: vec![],
            group_chat: false,
            talk: None,
        },
        w,
        _lobby: events,
        _rt: rt,
        _dir: dir,
    }
}

impl PhoneRig {
    fn actions(&self) -> Vec<String> {
        pump();
        self.w
            .get_friends()
            .iter()
            .map(|f| f.action.to_string())
            .collect()
    }
}

#[test]
fn friend_buttons_follow_the_call() {
    on_ui(|| {
        let mut r = phone();
        r.phone.render();
        assert_eq!(r.actions(), ["call", "offline"]);
        r.phone.started("방".into());
        assert_eq!(r.phone.room, Some(name("방")));
        assert_eq!(r.actions(), ["invite", "offline"]);
        assert!(r.phone.alone(), "아직 아무도 부르지 않음");
        r.phone.ring("가");
        r.phone.ring("가");
        assert_eq!(r.phone.view.ringing, ["가"]);
        assert_eq!(r.actions(), ["ringing", "offline"]);
        assert!(!r.phone.alone());
        r.phone.connected("가");
        r.phone.connected("가");
        assert_eq!(r.phone.view.members, ["가"]);
        assert!(r.phone.view.ringing.is_empty() && !r.phone.alone());
        assert_eq!(r.actions(), ["in-call", "offline"]);
        r.phone.left("가");
        assert!(r.phone.alone());
        r.phone.ended();
        assert!(!r.phone.alone() && r.phone.room.is_none());
        assert_eq!(r.phone.view, CallView::default());
        assert_eq!(r.actions(), ["call", "offline"]);
    });
}

#[test]
fn someone_who_never_connects_is_given_up() {
    on_ui(|| {
        let mut r = phone();
        r.phone.started("방".into());
        r.phone.expect("가");
        r.phone.expect("가");
        r.phone.expect("나");
        assert_eq!(r.phone.joining.len(), 2, "같은 사람은 한 번만 기다림");
        assert_eq!(r.phone.view.ringing, ["가", "나"]);
        let left = r.phone.joining[0].1 - Instant::now();
        assert!(left > JOIN_PATIENCE / 2 && left <= JOIN_PATIENCE);
        assert!(!r.phone.give_up_waiting(), "아직 기다릴 시간이 남음");
        assert_eq!(r.actions(), ["ringing", "ringing"]);

        r.phone.joining[0].1 = Instant::now();
        assert!(r.phone.give_up_waiting());
        assert_eq!(
            (r.phone.view.ringing.as_slice(), r.phone.joining.len()),
            (&[name("나")][..], 1)
        );
        assert_eq!(r.actions(), ["invite", "ringing"]);
        // 연결된 사람은 기다리는 목록에서 빠져 나중에 지워지지 않는다
        r.phone.connected("나");
        assert!(r.phone.joining.is_empty() && !r.phone.give_up_waiting());
        assert_eq!(r.phone.view.members, ["나"]);
    });
}

#[test]
fn nobody_can_be_called_while_the_server_is_lost() {
    on_ui(|| {
        let mut r = phone();
        r.phone.started("방".into());
        r.phone.connected("나");
        r.phone.expect("가");
        let before = (r.phone.view.ringing.clone(), r.phone.joining.clone());
        r.phone.server_lost(true);
        assert!(r.phone.server_lost);
        assert_eq!(r.phone.room, Some(name("방")));
        let now = (r.phone.view.ringing.clone(), r.phone.joining.clone());
        assert_eq!(now, before, "부르던 친구는 그대로 기다린다");
        assert_eq!(r.phone.view.members, ["나"], "이어진 통화는 남음");
        // 다시 붙으면 또 부를 수 있다
        r.phone.server_lost(false);
        assert!(!r.phone.server_lost);
        r.phone.server_lost(true);
        // 새 통화는 새 방이라 다시 부를 수 있다
        r.phone.ended();
        r.phone.started("새방".into());
        assert!(!r.phone.server_lost);
    });
}

#[test]
fn only_friends_who_are_on_can_be_called() {
    on_ui(|| {
        let mut r = phone();
        assert!(r.phone.is_online("가"));
        assert!(!r.phone.is_online("나"));
        assert!(!r.phone.is_online("다"));
        r.phone.state = None;
        assert!(!r.phone.is_online("가"));
        r.phone.render();
        assert_eq!(
            r.w.get_friends().row_count(),
            0,
            "상태를 받기 전에는 그리지 않음"
        );
    });
}

/// 통화 채팅을 남길 대화의 주인. `None`이면 남기지 않는다.
fn kept_for(rig: &mut PhoneRig) -> Option<String> {
    pump();
    let key = rig.phone.talk?;
    let friends = &rig.phone.state.as_ref().unwrap().friends;
    friends
        .iter()
        .find(|f| f.key == key)
        .map(|f| f.name.clone())
}

#[test]
fn the_chat_of_two_is_kept_and_that_of_more_is_not() {
    on_ui(|| {
        let mut rig = phone();
        rig.phone.render();
        assert_eq!(kept_for(&mut rig), None, "통화하지 않음");
        rig.phone.started("방".into());
        assert_eq!(kept_for(&mut rig), None, "아직 아무도 없음");
        rig.phone.connected("가");
        assert_eq!(kept_for(&mut rig).unwrap(), "가");
        // 잠깐 끊겼다 다시 이어져도 대화가 사라지지 않는다
        rig.phone.left("가");
        assert_eq!(kept_for(&mut rig).unwrap(), "가");
        rig.phone.connected("가");
        assert_eq!(kept_for(&mut rig).unwrap(), "가");
        rig.phone.connected("나");
        assert_eq!(kept_for(&mut rig), None, "셋이면 남기지 않는다");
        rig.phone.left("나");
        assert_eq!(
            kept_for(&mut rig),
            None,
            "다시 둘이 돼도 셋이 쓰던 채팅에서 이어 간다"
        );
        rig.phone.ended();
        rig.phone.started("다음".into());
        rig.phone.connected("가");
        assert_eq!(kept_for(&mut rig).unwrap(), "가", "다음 통화는 새로 정한다");
        rig.phone.ended();
        assert_eq!(kept_for(&mut rig), None);
    });
}

#[test]
fn the_chat_is_not_kept_when_it_could_not_arrive() {
    on_ui(|| {
        let change = |f: fn(&mut LobbyState)| {
            let mut rig = phone();
            f(rig.phone.state.as_mut().unwrap());
            rig.phone.started("방".into());
            rig.phone.connected("가");
            kept_for(&mut rig)
        };
        assert_eq!(change(|_| ()).unwrap(), "가");
        assert_eq!(change(|s| s.friends[0].chat = false), None, "옛 앱");
        assert_eq!(change(|s| s.friends[0].online = false), None);
        assert_eq!(change(|s| s.connected = false), None, "서버가 꺼짐");
        assert_eq!(change(|s| s.friends.clear()), None, "소개받은 사람");

        // 상대가 통화 채팅으로 말하면 거기서 이어 간다
        let mut rig = phone();
        rig.phone.started("방".into());
        rig.phone.connected("가");
        rig.phone.chat_in_call();
        assert_eq!(kept_for(&mut rig), None);
        rig.phone.connected("가");
        assert_eq!(kept_for(&mut rig), None);
    });
}

// ---- 통화 조종 태스크 ----

/// 진짜 통화 조종 태스크, 진짜 엔진, 이 프로세스 안의 서버. 로비 소식만 시험이 넣는다.
struct Rig {
    w: AppWindow,
    commands: UnboundedSender<UiCommand>,
    lobby: UnboundedSender<LobbyEvent>,
    /// 진짜 로비가 알리는 상태 (이름을 지우거나 차단한 결과를 본다)
    real: UnboundedReceiver<LobbyEvent>,
    state: LobbyState,
    task: JoinHandle<()>,
    url: String,
    me: Arc<Identity>,
    friend: Arc<Identity>,
    profile: Profile,
    rt: tokio::runtime::Runtime,
    _dir: TempDir,
}

/// 통화에 들어온 친구.
struct Friend {
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
}

const AUDIO: AudioMode = AudioMode::Synthetic;

/// 이 프로세스 안에 띄운 시그널링 서버의 주소.
fn server(rt: &tokio::runtime::Runtime) -> String {
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(jojal_signaling::serve(listener, Default::default()));
        format!("ws://{addr}")
    })
}

impl Rig {
    fn new() -> Self {
        let rt = runtime();
        let url = server(&rt);
        Self::with_server(rt, url)
    }

    fn with_server(rt: tokio::runtime::Runtime, url: String) -> Self {
        let (dir, w) = (TempDir::new(), window());
        let profile = Profile::at(&dir.0);
        let me = Arc::new(Identity::generate().unwrap());
        let friend = Arc::new(Identity::generate().unwrap());
        let mut friends = Friends::default();
        friends.add("나래", friend.public_key()).unwrap();
        profile.save_friends(&friends).unwrap();
        let (lobby, real) = quiet_lobby(&rt, &me, &profile);
        let (tx, rx) = unbounded_channel();
        let (events_tx, events) = unbounded_channel();
        let faces = Faces::new(w.as_weak());
        camera::wire(&w, &tx, faces.clone(), &dir.0);
        let task = rt.spawn(run(
            rx,
            w.as_weak(),
            me.clone(),
            profile.clone(),
            lobby,
            events,
            url.clone(),
            faces.clone(),
        ));
        let mut s = state(&me.public_key());
        s.friends = vec![status("나래", friend.public_key(), true)];
        let rig = Self {
            w,
            commands: tx,
            lobby: events_tx,
            real,
            state: s,
            task,
            url,
            me,
            friend,
            profile,
            rt,
            _dir: dir,
        };
        rig.tell(LobbyEvent::State(Box::new(rig.state.clone())));
        rig.wait("친구 목록", |w| w.get_friends().row_count() == 1);
        rig
    }

    fn send(&self, cmd: UiCommand) {
        self.commands.send(cmd).unwrap();
    }

    fn tell(&self, ev: LobbyEvent) {
        self.lobby.send(ev).unwrap();
    }

    fn wait(&self, what: &str, ok: impl Fn(&AppWindow) -> bool) {
        wait_until(what, || ok(&self.w));
    }

    fn wait_text(&self, text: &str) {
        wait_until(text, || self.w.get_status_text().contains(text));
    }

    /// 나래의 전화를 받아 이 방에 들어간다.
    fn start(&self, room: &str) {
        self.tell(LobbyEvent::IncomingCall(self.call("start", room)));
        self.wait("전화", |w| w.get_notices().row_count() == 1);
        self.send(UiCommand::AnswerCall {
            call: "start".into(),
            accept: true,
            audio: AUDIO,
            muted: true,
        });
        self.wait("통화 시작", |w| w.get_call_phase() == "in-call");
    }

    /// 친구가 다른 앱에서 이 방에 들어온다.
    fn friend_joins(&self, room: &str) -> Friend {
        let mut friends = Friends::default();
        friends.add("동동", self.me.public_key()).unwrap();
        let config = CallConfig {
            server_url: self.url.clone(),
            room: room.into(),
            ice_servers: vec![],
            audio: AUDIO,
            share: Default::default(),
            hide_ip: false,
        };
        let (handle, events) = self
            .rt
            .block_on(start_call(self.friend.clone(), friends, config))
            .unwrap();
        Friend { handle, events }
    }

    fn talking(&self, room: &str) -> Friend {
        self.start(room);
        let friend = self.friend_joins(room);
        self.wait("연결", |w| w.get_peer_connected() && w.get_chat_ready());
        // 진짜 창처럼 한 번 그린다. 그려야 얼굴 칸의 크기가 정해지고, 0이면 얼굴을 받지 않는다.
        needs_drawing(&self.w);
        pump();
        friend
    }

    fn call(&self, id: &str, room: &str) -> IncomingCall {
        IncomingCall {
            call: id.into(),
            name: "나래".into(),
            key: self.friend.public_key(),
            others: 0,
            room: room.into(),
        }
    }

    fn idle(&self) {
        self.wait("통화 끝", |w| w.get_call_phase() == "idle");
        self.wait("칸 비움", |w| w.get_peers().row_count() == 0);
    }

    /// 앱을 닫는다. 태스크가 스스로 끝나야 한다.
    fn quit(self) {
        self.send(UiCommand::Quit);
        let done = async { tokio::time::timeout(Duration::from_secs(30), self.task).await };
        self.rt
            .block_on(done)
            .expect("Quit 뒤에 끝나지 않음")
            .unwrap();
    }
}

impl Friend {
    fn wait(&mut self, what: &str, ok: impl Fn(&CallEvent) -> bool) {
        wait_until(what, || {
            while let Ok(ev) = self.events.try_recv() {
                if ok(&ev) {
                    return true;
                }
            }
            false
        });
    }
}

#[test]
fn a_whole_call_from_start_to_hang_up() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        assert_eq!(names(&r.w), ["나래"]);
        r.wait("제목", |w| w.get_call_title() == "나래 님과 통화 중");
        r.wait("친구 단추", |w| {
            w.get_friends().row_data(0).unwrap().action == "in-call"
        });
        r.wait("암호화 확인", |w| {
            w.get_peers().row_data(0).unwrap().secure
        });

        r.send(UiCommand::SendChat("안녕".into()));
        friend.wait(
            "채팅 도착",
            |ev| matches!(ev, CallEvent::Chat { text, .. } if text == "안녕"),
        );
        friend.handle.send_text("응").unwrap();
        r.wait("답장", |w| w.get_chat().row_count() == 2);
        let mine: Vec<_> = r.w.get_chat().iter().map(|l| l.mine).collect();
        assert_eq!(mine, [true, false]);
        assert_eq!(r.w.get_call_phase(), "in-call");

        r.send(UiCommand::HangUp);
        r.wait_text("통화를 끝냈어요");
        r.idle();
        friend.wait("나감", |ev| matches!(ev, CallEvent::PeerLeft { .. }));
        // 통화가 없을 때의 단추는 아무 일도 하지 않는다
        r.send(UiCommand::SendChat("혼잣말".into()));
        r.send(UiCommand::SetMuted(true));
        r.send(UiCommand::StopShare);
        r.w.set_share_starting(true);
        r.send(UiCommand::StartShare(CaptureConfig::default()));
        r.wait("공유 준비 풀림", |w| !w.get_share_starting());
        assert_eq!(r.w.get_chat().row_count(), 2);
        assert!(!r.w.get_sharing());
        r.quit();
    });
}

fn pattern() -> CaptureConfig {
    CaptureConfig {
        target: CaptureTarget::TestPattern {
            width: 640,
            height: 360,
        },
        fps: 15,
        ..CaptureConfig::default()
    }
}

#[test]
fn screens_are_shared_both_ways() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        r.w.set_share_starting(true);
        r.send(UiCommand::StartShare(pattern()));
        r.wait("내 공유", |w| w.get_sharing() && !w.get_share_starting());
        friend.wait("친구가 앎", |ev| {
            matches!(ev, CallEvent::RemoteShare { sharing: true, .. })
        });
        // 화면 위에는 해상도와 fps만 작게 (자세한 것은 로그에만)
        r.wait("보내기 숫자", |w| {
            let s = w.get_share_stats();
            s.starts_with("640×360 ") && s.ends_with("fps") && !s.contains('\n')
        });
        assert!(!r.w.get_share_stats().contains("Mbps"));
        r.send(UiCommand::StopShare);
        r.wait("공유 멈춤", |w| {
            !w.get_sharing() && w.get_share_stats().is_empty()
        });

        friend.handle.start_share(pattern()).unwrap();
        r.wait("친구 화면", |w| {
            w.get_remote_sharing() && w.get_remote_frame().size().width > 0
        });
        assert_eq!(r.w.get_remote_sharer(), "나래");
        r.wait("받기 숫자", |w| {
            let s = w.get_share_stats();
            s.starts_with("640×360 ") && s.ends_with("fps") && !s.contains('\n')
        });
        assert!(!r.w.get_share_stats().contains("Mbps"));
        friend.handle.stop_share();
        r.wait("친구 공유 멈춤", |w| {
            !w.get_remote_sharing() && w.get_remote_sharer().is_empty()
        });
        r.quit();
    });
}

/// 이슈 #215: 친구가 공유하는 동안에는 시작되지 않고, 겹치면 한 사람만 남는다.
#[test]
fn only_one_of_us_shares_at_a_time() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        friend.handle.start_share(pattern()).unwrap();
        r.wait("친구 화면", |w| w.get_remote_sharing());
        assert_eq!(r.w.get_share_why_not(), "나래 님이 공유하고 있어요");
        r.w.set_share_starting(true);
        r.send(UiCommand::StartShare(pattern()));
        r.wait_text("화면 공유를 시작하지 못했어요: 나래 님이 공유하고 있어요");
        r.wait("버튼", |w| !w.get_share_starting());
        assert!(!r.w.get_sharing() && r.w.get_remote_sharing());
        friend.handle.stop_share();
        r.wait("친구 공유 멈춤", |w| !w.get_remote_sharing());
        assert_eq!(r.w.get_share_why_not(), "");

        // 내가 공유하는 동안 친구가 시작해도 그대로다
        r.send(UiCommand::StartShare(pattern()));
        r.wait("내 공유", |w| w.get_sharing());
        friend.wait("친구가 앎", |ev| {
            matches!(ev, CallEvent::RemoteShare { sharing: true, .. })
        });
        assert!(friend.handle.start_share(pattern()).is_err());
        assert!(r.w.get_sharing() && !r.w.get_remote_sharing());
        r.send(UiCommand::StopShare);
        r.wait("멈춤", |w| !w.get_sharing());
        friend.wait("친구가 앎", |ev| {
            matches!(ev, CallEvent::RemoteShare { sharing: false, .. })
        });

        // 거의 동시에 눌러도 화면은 하나고, 내 버튼은 그에 맞는다
        for _ in 0..5 {
            r.send(UiCommand::StartShare(pattern()));
            let _ = friend.handle.start_share(pattern());
            r.wait("한 사람만", |w| {
                let theirs = friend.handle.is_sharing();
                w.get_sharing() != theirs && w.get_remote_sharing() == theirs
            });
            r.send(UiCommand::StopShare);
            friend.handle.stop_share();
            r.wait("둘 다 멈춤", |w| {
                !w.get_sharing() && !w.get_remote_sharing()
            });
            friend.events.try_recv().ok();
            std::thread::sleep(Duration::from_millis(300));
            pump();
        }
        r.quit();
    });
}

/// 색으로 사람을 구별하는 시험 얼굴.
fn face(person: u8) -> CameraTarget {
    CameraTarget::Pattern {
        width: 640,
        height: 360,
        person,
    }
}

fn person_in(w: &AppWindow, place: i32) -> Option<u8> {
    use jojal_core::video::{FacePattern, I420Buffer};
    let shot = w.get_face_pictures().row_data(place as usize)?.to_rgba8()?;
    // 다시 I420으로 바꿔 색을 읽는다.
    let (wide, high) = (shot.width() as usize, shot.height() as usize);
    let mut out = I420Buffer::new(shot.width(), shot.height());
    let (sy, su, sv) = out.strides();
    let (y, u, v) = out.data_mut();
    for row in 0..high {
        for x in 0..wide {
            let p = shot.as_slice()[row * wide + x];
            let (r, g, b) = (p.r as f32, p.g as f32, p.b as f32);
            y[row * sy as usize + x] = (0.257 * r + 0.504 * g + 0.098 * b + 16.0) as u8;
            if row % 2 == 0 && x % 2 == 0 {
                let at = |stride: u32| row / 2 * stride as usize + x / 2;
                u[at(su)] = (-0.148 * r - 0.291 * g + 0.439 * b + 128.0).round() as u8;
                v[at(sv)] = (0.439 * r - 0.368 * g - 0.071 * b + 128.0).round() as u8;
            }
        }
    }
    FacePattern::person_of(&out)
}

#[test]
fn faces_are_seen_both_ways() {
    on_ui(|| {
        let r = Rig::new();
        r.w.show().unwrap();
        let mut friend = r.talking("방");
        assert!(
            !r.w.get_camera_on() && !r.w.get_any_camera(),
            "늘 끈 채로 시작한다"
        );

        // 친구가 켜면 새가 있던 사람이 얼굴로 바뀐다
        let camera = Camera::open(face(2), |_| {}, |_| {}).unwrap();
        friend.handle.start_camera(camera).unwrap();
        r.wait("친구 얼굴", |w| w.get_faces().row_count() == 1);
        let place = r.w.get_faces().row_data(0).unwrap().face;
        r.wait("친구 얼굴 그림", |w| person_in(w, place) == Some(2));
        assert_eq!(r.w.get_sitting().row_count(), 0);
        let number = |w: &AppWindow, place: i32| {
            let text = w.get_face_numbers().row_data(place as usize);
            text.unwrap_or_default().to_string()
        };
        let looks_right = |text: &str| {
            // "480×264 30fps". 칸에 보이는 만큼만 받으므로 찍은 640×360보다 작을 수 있다.
            let numbers: Option<Vec<u32>> = text.strip_suffix("fps").and_then(|t| {
                let parts = t.split(['×', ' ']);
                parts.map(|n| n.parse().ok()).collect()
            });
            numbers.is_some_and(|n| {
                n.len() == 3
                    && (100..=640).contains(&n[0])
                    && n[1] <= 360
                    && (1..=40).contains(&n[2])
            })
        };
        r.wait("친구 숫자", |w| looks_right(&number(w, place)));

        // 내가 켜면 친구가 본다
        let camera = Camera::open(face(5), |_| {}, |_| {}).unwrap();
        r.send(UiCommand::StartCamera(camera));
        r.wait("내 카메라", |w| w.get_camera_on());
        friend.wait("켰다는 소식", |ev| {
            matches!(ev, CallEvent::RemoteCamera { on: true, .. })
        });
        assert_eq!(number(&r.w, 0), "", "아직 아무도 보지 않는다");
        friend.handle.set_camera_view(r.me.public_key(), 360);
        r.wait("내 숫자", |w| looks_right(&number(w, 0)));
        r.send(UiCommand::StopCamera);
        r.wait("내 카메라 끔", |w| !w.get_camera_on());
        assert_eq!(number(&r.w, 0), "");
        friend.wait("껐다는 소식", |ev| {
            matches!(ev, CallEvent::RemoteCamera { on: false, .. })
        });

        // 친구가 끄면 다시 새로 앉는다
        friend.handle.stop_camera();
        r.wait("다시 새", |w| {
            w.get_faces().row_count() == 0 && w.get_sitting().row_count() == 1
        });
        assert!(!r.w.get_any_camera());
        assert_eq!(number(&r.w, place), "");
        r.send(UiCommand::HangUp);
        r.idle();
        r.quit();
    });
}

/// 화면은 한 사람만, 카메라는 함께: 내 공유가 막혀 있어도 카메라는 켜고 끌 수 있고 얼굴은 그대로 보인다.
#[test]
fn cameras_stay_on_while_a_friend_shares() {
    on_ui(|| {
        let r = Rig::new();
        r.w.show().unwrap();
        let mut friend = r.talking("방");
        let camera = Camera::open(face(2), |_| {}, |_| {}).unwrap();
        friend.handle.start_camera(camera).unwrap();
        r.wait("친구 얼굴", |w| w.get_faces().row_count() == 1);
        friend.handle.start_share(pattern()).unwrap();
        r.wait("친구 화면", |w| w.get_remote_sharing());
        assert_ne!(r.w.get_share_why_not(), "", "내 공유는 막힌다");
        pump();
        let button = crate::testing::find(&r.w, "카메라");
        assert_eq!(button.accessible_enabled(), Some(true));

        // 막힌 채로 켠다
        let camera = Camera::open(face(5), |_| {}, |_| {}).unwrap();
        r.send(UiCommand::StartCamera(camera));
        r.wait("내 카메라", |w| w.get_camera_on());
        friend.wait("켰다는 소식", |ev| {
            matches!(ev, CallEvent::RemoteCamera { on: true, .. })
        });
        // 막힌 공유를 눌러도 카메라는 그대로다
        r.send(UiCommand::StartShare(pattern()));
        r.wait_text("화면 공유를 시작하지 못했어요: 나래 님이 공유하고 있어요");
        assert!(r.w.get_camera_on() && r.w.get_remote_sharing());
        let place = r.w.get_faces().row_data(0).unwrap().face;
        needs_drawing(&r.w);
        r.wait("친구 얼굴 그림", |w| person_in(w, place) == Some(2));

        // 공유하는 사람이 바뀌어도 둘 다 켜져 있다
        friend.handle.stop_share();
        r.wait("친구 공유 멈춤", |w| !w.get_remote_sharing());
        assert!(r.w.get_camera_on() && r.w.get_faces().row_count() == 1);
        r.send(UiCommand::StartShare(pattern()));
        r.wait("내 공유", |w| w.get_sharing());
        assert!(r.w.get_camera_on() && r.w.get_faces().row_count() == 1);
        r.send(UiCommand::StopCamera);
        r.wait("내 카메라만 끔", |w| !w.get_camera_on());
        assert!(r.w.get_sharing());
        r.w.hide().unwrap();
        r.quit();
    });
}

#[test]
fn hidden_faces_are_not_received() {
    on_ui(|| {
        let r = Rig::new();
        r.w.show().unwrap();
        let friend = r.talking("방");
        let camera = Camera::open(face(3), |_| {}, |_| {}).unwrap();
        friend.handle.start_camera(camera).unwrap();
        r.wait("친구 얼굴", |w| w.get_faces().row_count() == 1);
        let sent = || {
            needs_drawing(&r.w);
            let all = r.rt.block_on(friend.handle.stats()).unwrap();
            all[0].stats.camera_send.as_ref().map_or(0.0, |s| s.fps)
        };
        r.wait("보내는 중", |_| sent() > 5.0);
        r.w.set_remote_sharing(true);
        r.w.set_faces_hidden(true);
        r.wait("숨기면 보내지 않음", |_| sent() == 0.0);
        r.w.set_faces_hidden(false);
        r.wait("다시 보임", |_| sent() > 5.0);
        r.w.set_remote_sharing(false);
        r.quit();
    });
}

#[test]
fn the_camera_goes_off_with_the_call() {
    on_ui(|| {
        let r = Rig::new();
        let friend = r.talking("방");
        let camera = Camera::open(face(1), |_| {}, |_| {}).unwrap();
        friend.handle.start_camera(camera).unwrap();
        r.send(UiCommand::StartCamera(
            Camera::open(face(4), |_| {}, |_| {}).unwrap(),
        ));
        r.wait("둘 다 켬", |w| {
            w.get_camera_on() && w.get_faces().row_count() == 1
        });
        r.send(UiCommand::HangUp);
        r.idle();
        assert!(!r.w.get_camera_on() && !r.w.get_any_camera());
        assert_eq!(r.w.get_faces().row_count(), 0);
        // 통화가 없을 때 켜면 그냥 꺼진다
        let (dropped, is_dropped) = std::sync::mpsc::channel::<()>();
        let camera = Camera::open(
            face(4),
            move |_| {
                let _ = &dropped;
            },
            |_| {},
        );
        r.send(UiCommand::StartCamera(camera.unwrap()));
        let off = std::sync::mpsc::TryRecvError::Disconnected;
        r.wait("카메라가 꺼짐", |_| is_dropped.try_recv() == Err(off));
        assert!(!r.w.get_camera_on());
        drop(friend);

        // 다음 통화도 끈 채로 시작한다
        let _friend = r.talking("다른방");
        assert!(!r.w.get_camera_on() && r.w.get_faces().row_count() == 0);
        r.quit();
    });
}

#[test]
fn a_camera_that_stops_says_why() {
    on_ui(|| {
        let w = window();
        w.set_call_phase("in-call".into());
        camera::set_mine(&w, true);
        let unplugged = CallEvent::CameraStopped {
            problem: Some(CameraProblem::Unplugged),
        };
        assert_eq!(show(&w, unplugged), "카메라 연결이 끊겼어요");
        assert!(!w.get_camera_on());
        camera::set_mine(&w, true);
        assert_eq!(show(&w, CallEvent::CameraStopped { problem: None }), "");
        assert!(!w.get_camera_on(), "내가 끈 것은 말하지 않는다");
        // 연결이 끊긴 친구의 얼굴은 남기지 않는다
        show(&w, connected("가"));
        let on = |on| CallEvent::RemoteCamera {
            name: name("가"),
            on,
        };
        show(&w, on(true));
        assert!(w.get_any_camera());
        let reason = "끊김".into();
        show(
            &w,
            CallEvent::ConnectionLost {
                name: name("가"),
                reason,
            },
        );
        assert!(!w.get_any_camera());
    });
}

/// 공유 소리 크기 1, 3, 4 (이슈 #209)
#[test]
fn the_volume_of_a_friends_share_is_set_for_the_call() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        let share = |audio| CaptureConfig { audio, ..pattern() };
        let seen = |w: &AppWindow| (w.get_remote_sharing(), w.get_share_has_sound());
        // 시험음의 크기는 0.3이다.
        let hears = |low: f64, high: f64| {
            wait_until("들리는 크기", || {
                HEARD.lock().unwrap().is_some_and(|l| low <= l && l <= high)
            });
        };
        *HEARD.lock().unwrap() = None;
        friend.handle.start_share(share(true)).unwrap();
        r.wait("소리와 함께", |w| seen(w) == (true, true));
        hears(0.25, 0.35);
        r.w.set_share_volume(50);
        r.send(UiCommand::SetShareVolume(50));
        hears(0.12, 0.18);
        // 멈추지 않고 소리만 끈다.
        friend.handle.start_share(share(false)).unwrap();
        r.wait("소리만 꺼짐", |w| seen(w) == (true, false));
        friend.handle.stop_share();
        r.wait("멈춤", |w| seen(w) == (false, false));
        friend.handle.start_share(share(true)).unwrap();
        r.wait("다시 소리와 함께", |w| seen(w) == (true, true));
        hears(0.12, 0.18);
        assert_eq!(r.w.get_share_volume(), 50, "통화 동안 남는다");

        r.send(UiCommand::HangUp);
        r.idle();
        assert_eq!(seen(&r.w), (false, false));
        assert_eq!(r.w.get_share_volume(), 100, "새 통화는 처음부터");
        friend.wait("나감", |ev| matches!(ev, CallEvent::PeerLeft { .. }));
        // 통화가 없을 때는 아무 일도 하지 않는다.
        r.send(UiCommand::SetShareVolume(10));
        r.quit();
    });
}

#[test]
fn a_share_that_cannot_start_says_why() {
    on_ui(|| {
        let r = Rig::new();
        r.start("방");
        r.w.set_share_starting(true);
        let fps = 0;
        r.send(UiCommand::StartShare(CaptureConfig { fps, ..pattern() }));
        r.wait_text("화면 공유를 시작하지 못했어요");
        assert!(!r.w.get_sharing() && !r.w.get_share_starting());
        r.quit();
    });
}

#[test]
fn starting_without_friends_or_a_server_says_why() {
    on_ui(|| {
        // 아무도 듣지 않는 주소라 통화를 시작할 수 없다
        let r = Rig::with_server(runtime(), "ws://127.0.0.1:1".into());
        r.send(call_friend());
        r.wait_text("통화를 시작하지 못했어요");
        r.profile.save_friends(&Friends::default()).unwrap();
        r.send(call_friend());
        r.wait_text("친구가 없어요");
        std::fs::write(r.profile.dir().join("friends.json"), "{깨짐").unwrap();
        r.send(call_friend());
        r.wait_text("친구 목록을 읽지 못했어요");
        assert_eq!(r.w.get_call_phase(), "idle");
        r.quit();
    });
}

fn call_friend() -> UiCommand {
    UiCommand::CallFriend {
        name: "나래".into(),
        audio: AUDIO,
        muted: false,
    }
}

fn ring(result: RingResult) -> LobbyEvent {
    LobbyEvent::Ring {
        name: "나래".into(),
        result,
    }
}

#[test]
fn calling_a_friend_until_they_do_not_answer() {
    on_ui(|| {
        let r = Rig::new();
        for (result, text) in [
            (RingResult::Declined, "받지 않았어요"),
            (RingResult::Busy, "다른 통화 중이에요"),
            (RingResult::NoAnswer, "응답하지 않아요"),
            (RingResult::Offline, "꺼져 있어요"),
            (RingResult::Unreachable, "이 통화로 부를 수 없어요"),
        ] {
            r.send(call_friend());
            r.wait("거는 중", |w| {
                w.get_call_phase() == "in-call"
                    && w.get_call_title() == "나래 님에게 전화 거는 중"
                    && w.get_ringing().iter().any(|p| p.name == "나래")
            });
            r.wait("단추", |w| {
                w.get_friends().row_data(0).unwrap().action == "ringing"
            });
            r.tell(ring(result));
            r.idle();
            r.wait_text(text);
        }
        r.quit();
    });
}

#[test]
fn a_friend_whose_app_is_off_is_not_called() {
    on_ui(|| {
        let mut r = Rig::new();
        r.state.friends[0].online = false;
        r.tell(LobbyEvent::State(Box::new(r.state.clone())));
        r.wait("꺼짐", |w| {
            w.get_friends().row_data(0).unwrap().action == "offline"
        });
        r.send(call_friend());
        r.wait_text("나래 님의 앱이 지금 꺼져 있어요");
        assert_eq!(r.w.get_call_phase(), "idle");
        r.quit();
    });
}

#[test]
fn an_answered_call_ends_when_the_friend_leaves() {
    on_ui(|| {
        let r = Rig::new();
        r.tell(LobbyEvent::IncomingCall(r.call("c1", "나래방")));
        r.wait("알림 줄", |w| w.get_notices().row_count() == 1);
        assert!(toast::is_open(), "작은 창이 뜬다");
        assert!(notify::tests::was_shown(
            "나래 님의 전화",
            "Jojal에서 받을 수 있어요"
        ));
        let answer = |id: &str, accept| UiCommand::AnswerCall {
            call: id.into(),
            accept,
            audio: AUDIO,
            muted: false,
        };
        // 이미 사라진 전화를 눌러도 통화가 시작되지 않는다
        r.send(answer("없는 전화", true));
        r.send(answer("c1", true));
        r.wait("받음", |w| {
            w.get_call_phase() == "in-call" && w.get_notices().row_count() == 0
        });
        assert!(!toast::is_open(), "받으면 작은 창도 사라진다");
        r.wait("기다림", |w| {
            w.get_friends().row_data(0).unwrap().action == "ringing"
        });
        let friend = r.friend_joins("나래방");
        r.wait("연결", |w| w.get_peer_connected());

        // 통화 중에 다른 전화를 거절해도 통화는 이어진다
        r.tell(LobbyEvent::IncomingCall(r.call("c2", "딴 방")));
        r.wait("둘째 전화", |w| w.get_notices().row_count() == 1);
        r.send(answer("c2", false));
        r.wait("거절", |w| w.get_notices().row_count() == 0);
        assert!(r.w.get_peer_connected());

        r.rt.block_on(friend.handle.hang_up());
        r.idle();
        r.wait_text("나래 님이 나가서 통화가 끝났어요");
        r.quit();
    });
}

#[test]
fn answering_another_call_leaves_the_first() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("첫방");
        r.tell(LobbyEvent::IncomingCall(r.call("c1", "둘째방")));
        r.wait("전화", |w| w.get_notices().row_count() == 1);
        r.send(UiCommand::AnswerCall {
            call: "c1".into(),
            accept: true,
            audio: AUDIO,
            muted: true,
        });
        friend.wait("첫방에서 나감", |ev| {
            matches!(ev, CallEvent::PeerLeft { .. })
        });
        r.wait("둘째방", |w| {
            w.get_call_phase() == "in-call" && w.get_peers().row_count() == 0
        });
        r.rt.block_on(friend.handle.hang_up());
        let _friend = r.friend_joins("둘째방");
        r.wait("다시 연결", |w| w.get_peer_connected());
        r.quit();
    });
}

#[test]
fn calling_each_other_at_once_meets_in_one_room() {
    on_ui(|| {
        let r = Rig::new();
        // 내가 그 사이 끊었으면 들어가지 않는다
        r.tell(LobbyEvent::JoinInstead(r.call("c0", "나래방")));
        r.send(call_friend());
        r.wait("거는 중", |w| w.get_call_phase() == "in-call");
        r.tell(LobbyEvent::IncomingCall(r.call("c1", "나래방")));
        r.wait("전화", |w| w.get_notices().row_count() == 1);
        r.tell(LobbyEvent::JoinInstead(r.call("c1", "나래방")));
        let _friend = r.friend_joins("나래방");
        r.wait("연결", |w| {
            w.get_peer_connected() && w.get_notices().row_count() == 0
        });
        r.quit();
    });
}

#[test]
fn missed_calls_and_news_are_told() {
    on_ui(|| {
        let r = Rig::new();
        r.tell(LobbyEvent::IncomingCall(r.call("c1", "방")));
        r.wait("전화", |w| w.get_notices().row_count() == 1);
        let missed = |id: &str| LobbyEvent::CallMissed {
            call: id.into(),
            name: "나래".into(),
        };
        r.tell(missed("이미 거절한 전화"));
        r.tell(LobbyEvent::Notice("안내".into()));
        r.wait_text("안내");
        assert_eq!(r.w.get_notices().row_count(), 1);
        r.tell(missed("c1"));
        r.wait_text("나래 님의 전화를 받지 못했어요");
        r.wait("알림 줄 비움", |w| w.get_notices().row_count() == 0);
        assert!(notify::tests::was_shown("받지 못한 전화", "나래 님"));

        r.tell(LobbyEvent::MissedWhileBusy {
            name: "나래".into(),
        });
        r.wait_text("통화 중에 나래 님이 전화했어요");
        assert!(notify::tests::was_shown("통화 중에 온 전화", "나래 님"));
        r.tell(LobbyEvent::FriendAdded {
            name: "다솜".into(),
            key: key(),
        });
        r.wait_text("다솜 님과 친구가 됐어요");
        assert!(notify::tests::was_shown("친구가 됐어요", "다솜 님"));

        let k = key();
        let person = Person {
            key: k,
            handle: Handle::of(&k, "가온").unwrap(),
            introduced_by: None,
            color: None,
        };
        r.tell(LobbyEvent::Request(person.clone()));
        r.tell(LobbyEvent::Introduced(person.clone()));
        let h = &person.handle;
        assert!(notify::tests::was_shown(
            "친구 요청",
            &format!("{h} 님이 친구가 되고 싶어 해요")
        ));
        assert!(notify::tests::was_shown(
            "같은 통화에 있는 사람",
            &format!("{h} 님과 친구가 되면 서로 들려요")
        ));
        r.quit();
    });
}

#[test]
fn a_friend_made_during_a_call_can_join() {
    on_ui(|| {
        let r = Rig::new();
        let (other, friend_key) = (key(), r.friend.public_key());
        let mut friends = Friends::default();
        friends.add("다솜", other).unwrap();
        r.profile.save_friends(&friends).unwrap();
        r.start("방");
        let _friend = r.friend_joins("방");
        r.wait_text("아직 친구가 아닌 사람");
        r.tell(LobbyEvent::FriendAdded {
            name: "나래".into(),
            key: friend_key,
        });
        r.wait("연결", |w| w.get_peer_connected());
        r.quit();
    });
}

#[test]
fn blocking_and_removing_also_end_the_connection() {
    on_ui(|| {
        for block in [true, false] {
            let mut r = Rig::new();
            let _friend = r.talking("방");
            r.send(if block {
                UiCommand::Block("나래".into())
            } else {
                UiCommand::RemoveFriend("나래".into())
            });
            r.wait("칸에서 빠짐", |w| w.get_peers().row_count() == 0);
            wait_state(&mut r.real, "친구 목록에서 빠짐", |s| {
                s.friends.is_empty() && s.blocked.len() == usize::from(block)
            });
            r.quit();
        }
    });
}

#[test]
fn blocking_or_removing_who_i_am_calling_stops_the_call() {
    on_ui(|| {
        for cmd in [
            UiCommand::Block("나래".into()),
            UiCommand::RemoveFriend("나래".into()),
        ] {
            let r = Rig::new();
            r.send(call_friend());
            r.wait("거는 중", |w| {
                w.get_call_phase() == "in-call"
                    && w.get_friends().row_data(0).unwrap().action == "ringing"
            });
            r.send(cmd);
            r.idle();
            r.wait_text("나래 님을 부르던 통화를 끝냈어요");
            r.quit();
        }
    });
}

#[test]
fn blocking_or_removing_one_of_many_keeps_calling_the_others() {
    on_ui(|| {
        for cmd in [
            UiCommand::Block("나래".into()),
            UiCommand::RemoveFriend("나래".into()),
        ] {
            let mut r = Rig::new();
            r.state.friends.push(status("다솜", key(), true));
            r.tell(LobbyEvent::State(Box::new(r.state.clone())));
            r.wait("친구 둘", |w| w.get_friends().row_count() == 2);
            let actions = |w: &AppWindow| -> Vec<_> {
                w.get_friends()
                    .iter()
                    .map(|f| f.action.to_string())
                    .collect()
            };
            r.send(call_friend());
            r.send(UiCommand::CallFriend {
                name: "다솜".into(),
                audio: AUDIO,
                muted: false,
            });
            r.wait("둘 다 부름", |w| actions(w) == ["ringing", "ringing"]);
            r.send(cmd);
            r.wait("한 명만 부름", |w| actions(w) == ["invite", "ringing"]);
            assert_eq!(r.w.get_call_phase(), "in-call");
            r.quit();
        }
    });
}

#[test]
fn the_host_sends_someone_out() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        r.wait("방장", |w| w.get_is_host());
        r.send(UiCommand::Kick("모르는 이름".into()));
        r.wait_text("'모르는 이름' 친구를 찾지 못했어요");
        r.send(UiCommand::Kick("나래".into()));
        r.wait("내보냄", |w| w.get_peers().row_count() == 0);
        friend.wait("쫓겨남", |ev| matches!(ev, CallEvent::Stopped { .. }));
        r.quit();
    });
}

#[test]
fn the_app_starts_with_the_computer_user_name() {
    on_ui(|| {
        let (dir, rt, w) = (TempDir::new(), runtime(), window());
        let me = Arc::new(Identity::generate().unwrap());
        let profile = Profile::at(&dir.0);
        let url = "ws://127.0.0.1:1";
        let (tx, _lobby, task) = spawn_controller(
            rt.handle(),
            w.as_weak(),
            me.clone(),
            profile,
            url,
            Faces::new(w.as_weak()),
        )
        .unwrap();
        wait_until("내 이름", || !w.get_my_handle().is_empty());
        assert!(!w.get_nickname_chosen());
        if let Ok(expected) = Handle::of(&me.public_key(), &friends::default_nickname()) {
            assert_eq!(w.get_my_handle(), expected.to_string().as_str());
        }
        tx.send(UiCommand::Quit).unwrap();
        rt.block_on(task).unwrap();
    });
}

/// 로비까지 진짜인 앱 하나.
struct App {
    w: AppWindow,
    commands: UnboundedSender<UiCommand>,
    _lobby: LobbyHandle,
    task: JoinHandle<()>,
}

impl App {
    fn open(
        rt: &tokio::runtime::Runtime,
        dir: &TempDir,
        me: &Arc<Identity>,
        friend: (&str, PublicKey),
        url: &str,
    ) -> Self {
        let profile = Profile::at(&dir.0);
        let mut social = profile.load_social();
        social.nickname = name("닉네임");
        profile.save_social(&social).unwrap();
        let mut friends = Friends::default();
        friends.add(friend.0, friend.1).unwrap();
        profile.save_friends(&friends).unwrap();
        let w = window();
        let (commands, _lobby, task) = spawn_controller(
            rt.handle(),
            w.as_weak(),
            me.clone(),
            profile,
            url,
            Faces::new(w.as_weak()),
        )
        .unwrap();
        Self {
            w,
            commands,
            _lobby,
            task,
        }
    }

    fn friend_shows(&self, action: &str) {
        wait_until(action, || {
            let friend = self.w.get_friends().row_data(0);
            friend.is_some_and(|f| f.action == action)
        });
    }

    /// 걸려 온 전화가 뜨면 답한다.
    fn answer(&self, accept: bool) {
        wait_until("전화", || self.w.get_notices().row_count() == 1);
        let call = self.w.get_notices().row_data(0).unwrap();
        assert_eq!(call.kind, "call");
        let answer = UiCommand::AnswerCall {
            call: call.id.to_string(),
            accept,
            audio: AUDIO,
            muted: false,
        };
        self.commands.send(answer).unwrap();
    }

    fn ends_with(&self, text: &str) {
        wait_until(text, || {
            self.w.get_call_phase() == "idle" && self.w.get_status_text().contains(text)
        });
    }
}

#[test]
fn two_apps_call_decline_answer_and_hang_up() {
    on_ui(|| {
        let (rt, dirs) = (runtime(), [TempDir::new(), TempDir::new()]);
        let url = server(&rt);
        let [me, you] = [(); 2].map(|_| Arc::new(Identity::generate().unwrap()));
        let a = App::open(&rt, &dirs[0], &me, ("나래", you.public_key()), &url);
        let b = App::open(&rt, &dirs[1], &you, ("동동", me.public_key()), &url);
        a.friend_shows("call");
        b.friend_shows("call");

        a.commands.send(call_friend()).unwrap();
        a.friend_shows("ringing");
        b.answer(false);
        a.ends_with("나래 님이 받지 않았어요");
        assert_eq!(b.w.get_call_phase(), "idle");

        a.commands.send(call_friend()).unwrap();
        b.answer(true);
        a.friend_shows("in-call");
        b.friend_shows("in-call");
        b.commands.send(UiCommand::HangUp).unwrap();
        b.ends_with("통화를 끝냈어요");
        a.ends_with("나래 님이 나가서 통화가 끝났어요");

        // 끊고 나면 다시 전화를 받을 수 있다
        let back = UiCommand::CallFriend {
            name: "동동".into(),
            audio: AUDIO,
            muted: false,
        };
        b.commands.send(back).unwrap();
        a.answer(false);
        b.ends_with("동동 님이 받지 않았어요");

        // 앱을 끄면 친구에게 꺼진 것으로 보인다
        b.commands.send(UiCommand::Quit).unwrap();
        rt.block_on(b.task).unwrap();
        a.friend_shows("offline");
        a.commands.send(UiCommand::Quit).unwrap();
        rt.block_on(a.task).unwrap();
    });
}

#[test]
fn closing_the_app_hangs_up() {
    on_ui(|| {
        let r = Rig::new();
        let mut friend = r.talking("방");
        r.quit();
        friend.wait("나감", |ev| matches!(ev, CallEvent::PeerLeft { .. }));
    });
}

#[test]
fn share_numbers_on_screen_are_only_size_and_fps() {
    use jojal_core::quality::{CallStats, VideoRecvStats, VideoSendStats};
    let send = |w, h, fps| CallStats {
        video_send: Some(VideoSendStats {
            width: w,
            height: h,
            fps,
            bitrate_bps: 2e6,
            bitrate_known: true,
            target_bitrate_bps: 3e6,
            encoder: "VideoToolbox".into(),
            hardware: true,
            limited_by: "대역폭".into(),
            codec: "video/H264".into(),
            encode_ms: Some(5.0),
            qp: Some(30.0),
        }),
        available_outgoing_bps: Some(4e6),
        rtt_ms: Some(20.0),
        ..CallStats::default()
    };
    let recv = CallStats {
        video_recv: Some(VideoRecvStats {
            width: 1660,
            height: 1080,
            fps: 59.6,
            bitrate_bps: 1e6,
            decoder: "D".into(),
            ..VideoRecvStats::default()
        }),
        ..CallStats::default()
    };
    // 하나만 보이면 이름 없이 크기와 fps만
    let one = [("나래".to_owned(), send(1660, 1080, 60.4))];
    assert_eq!(overlay_text(&one, None), "1660×1080 60fps");
    assert_eq!(overlay_text(&[], Some(("나래", &recv))), "1660×1080 60fps");
    // 여러 명에게 같은 크기로 보내면 한 줄
    let same = [
        ("나래".to_owned(), send(1660, 1080, 60.0)),
        ("다온".to_owned(), send(1660, 1080, 59.7)),
    ];
    assert_eq!(overlay_text(&same, None), "1660×1080 60fps");
    // 크기가 다르면 받는 사람 이름을 붙인다
    let two = [
        ("나래".to_owned(), send(1660, 1080, 60.0)),
        ("다온".to_owned(), send(1280, 720, 30.0)),
    ];
    assert_eq!(
        overlay_text(&two, None),
        "나래에게 1660×1080 60fps\n다온에게 1280×720 30fps"
    );
    // 보내면서 받으면 누구 화면인지 붙인다
    assert_eq!(
        overlay_text(&one, Some(("나래", &recv))),
        "내 화면 1660×1080 60fps\n나래 화면 1660×1080 60fps"
    );
    // 아직 한 장도 없으면 비운다
    assert_eq!(
        overlay_text(&[("나래".to_owned(), CallStats::default())], None),
        ""
    );
    for text in [overlay_text(&two, Some(("나래", &recv)))] {
        for detail in ["Mbps", "VideoToolbox", "H264", "여유", "왕복", "대역폭"] {
            assert!(!text.contains(detail), "{text}");
        }
    }
}

#[test]
fn what_two_people_say_in_a_call_stays_in_their_talk() {
    on_ui(|| {
        let rig = Rig::new();
        let mut friend = rig.talking("둘");
        rig.wait("대화가 채팅 자리에 뜸", |w| {
            w.get_talking() == "나래"
        });
        assert!(rig.w.get_chat_open());
        assert!(crate::testing::shows(
            &rig.w,
            "대화는 이 컴퓨터에만 저장돼요."
        ));
        assert!(
            crate::testing::find_all(&rig.w, "통화 채팅으로 돌아가기").is_empty(),
            "이 대화가 곧 통화 채팅이다"
        );
        // 상대가 통화 채팅으로 말하면 통화 채팅으로 바뀐다. 상대 쪽 채팅이 열리기 전에 쓴 말은 가지 않는다.
        friend.wait("상대도 채팅할 수 있음", |ev| {
            matches!(ev, CallEvent::ChatReady { .. })
        });
        friend.handle.send_text("셋째가 왔어").unwrap();
        rig.wait("통화 채팅", |w| {
            w.get_talking() == "" && w.get_chat().row_count() == 1
        });
        rig.send(UiCommand::SendChat("그래".into()));
        friend.wait(
            "답",
            |ev| matches!(ev, CallEvent::Chat { text, .. } if text == "그래"),
        );
        rig.send(UiCommand::HangUp);
        rig.idle();
        assert_eq!(rig.w.get_talking(), "");
        rig.quit();
    });
}
