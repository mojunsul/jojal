//! 대화 화면 시험 (이슈 #195의 "화면" 조건). 저장은 진짜로 하고, 서버에는 닿지 않는다.

use std::sync::Arc;

use chrono::TimeZone;
use i_slint_backend_testing::ElementHandle;
use jojal_core::chat::key::ChatKey;
use jojal_core::chat::store::ChatStore;
use jojal_core::lobby::{FriendStatus, LobbyEvent};
use jojal_core::profile::Profile;
use jojal_core::protocol::Tag;
use jojal_core::Identity;
use slint::platform::{Key, PointerEventButton, WindowEvent as SlintEvent};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::friends::{render, CallView};
use crate::notify::tests::{shown, was_shown};
use crate::testing::{
    find, find_all, key, log, on_ui, pump, quiet_lobby, runtime, shows, wait_until, window, TempDir,
};

/// 가온과 나래가 친구인 창. 대화는 임시 폴더에 진짜로 남는다.
struct Bench {
    w: AppWindow,
    lobby: LobbyHandle,
    events: UnboundedReceiver<LobbyEvent>,
    state: LobbyState,
    gaon: PublicKey,
    narae: PublicKey,
    _rt: tokio::runtime::Runtime,
    _dir: TempDir,
}

fn friend(name: &str, key: PublicKey, online: bool) -> FriendStatus {
    FriendStatus {
        name: name.into(),
        key,
        tag: Tag::of(&key),
        online,
        chat: online,
        color: None,
    }
}

impl Bench {
    fn new() -> Self {
        Self::with_past(0, 0)
    }

    /// 앱을 켜기 전에 가온과 `past`번 말했고, 가온의 말 `unread`개를 아직 안 읽었다.
    fn with_past(past: u64, unread: u64) -> Self {
        let (rt, dir) = (runtime(), TempDir::new());
        let profile = Profile::at(&dir.0);
        let me = Arc::new(Identity::generate().unwrap());
        let (gaon, narae) = (key(), key());
        let mut friends = profile.load_friends().unwrap();
        friends.add("가온", gaon).unwrap();
        friends.add("나래", narae).unwrap();
        profile.save_friends(&friends).unwrap();
        if past + unread > 0 {
            let secret = ChatKey::load_or_create(&profile, &me.public_key()).unwrap();
            let store = ChatStore::open(&dir.0, &secret).unwrap();
            let mut log = store.conversation(&gaon).unwrap();
            for n in 1..=past {
                log.receive("s", n, n * 1000, &format!("옛말 {n}")).unwrap();
            }
            log.mark_read().unwrap();
            for n in past + 1..=past + unread {
                let text = format!("안 읽은 말 {n}");
                log.receive("s", n, now_ms(), &text).unwrap();
            }
            log.flush().unwrap();
        }
        let (lobby, events) = quiet_lobby(&rt, &me, &profile);
        let w = window();
        wire(&w, lobby.clone());
        look(&w, true);
        w.show().unwrap();
        let mut bench = Self {
            w,
            lobby,
            events,
            state: crate::testing::state(&me.public_key()),
            gaon,
            narae,
            _rt: rt,
            _dir: dir,
        };
        bench.online(false);
        bench
    }

    /// 가온이 앱을 켜거나 끈다. 나래는 늘 꺼져 있다.
    fn online(&mut self, on: bool) {
        self.state.friends = vec![
            friend("가온", self.gaon, on),
            friend("나래", self.narae, false),
        ];
        self.show_state();
    }

    fn show_state(&self) {
        render(&self.w, &self.state, &CallView::default(), &[]);
        friends_changed(&self.w, &self.state);
        pump();
    }

    /// 저장하는 쪽에서 온 소식을 화면에 넘기면서 기다린다.
    fn wait(&mut self, what: &str, ok: impl Fn(&AppWindow) -> bool) {
        let (w, events) = (&self.w, &mut self.events);
        wait_until(what, || {
            while let Ok(ev) = events.try_recv() {
                if let LobbyEvent::Chat(ev) = ev {
                    on_event(w, ev);
                }
            }
            pump();
            ok(w)
        });
        settle(w);
    }

    fn open(&mut self, name: &str) {
        find(&self.w, &format!("{name} 대화")).invoke_accessible_default_action();
        pump();
        assert_eq!(self.w.get_talking(), name);
        self.wait("대화가 열림", |w| {
            !w.get_talk_more() || w.get_talk().row_count() > 0
        });
    }

    /// 칸에 쓰고 Enter를 누른다.
    fn say(&self, text: &str) {
        find(&self.w, "메시지").set_accessible_value(text);
        press(&self.w, Key::Return);
    }

    /// 가온에게서 말이 온다.
    fn hear(&self, seq: u64, text: &str) {
        let message = said(false, seq, now_ms(), text);
        let friend = self.gaon;
        on_event(&self.w, ChatEvent::Message { friend, message });
        settle(&self.w);
    }

    fn lines(&self) -> Vec<ChatLine> {
        self.w.get_talk().iter().collect()
    }

    fn texts(&self) -> Vec<String> {
        self.lines().iter().map(|l| l.text.to_string()).collect()
    }

    fn waiting(&self) -> Vec<bool> {
        self.lines().iter().map(|l| l.waiting).collect()
    }
}

/// 새 줄의 높이는 한 번 그려야 정해지고, 그다음에 자리를 맞춘다. 화면을 훑는 것이 그리기를 대신한다.
fn settle(w: &AppWindow) {
    for _ in 0..3 {
        pump();
        labelled(w, "");
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.w.hide();
    }
}

fn press(w: &AppWindow, key: Key) {
    let text = slint::SharedString::from(key);
    let win = w.window();
    win.dispatch_event(SlintEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(SlintEvent::KeyReleased { text });
    pump();
}

fn said(mine: bool, seq: u64, at_ms: u64, text: &str) -> Message {
    Message {
        mine,
        seq,
        at_ms,
        text: text.into(),
        pending: false,
    }
}

/// 이 글자들 가운데 하나에 마우스를 대고 누른다.
fn click(w: &AppWindow, e: &ElementHandle) {
    let (at, size) = (e.absolute_position(), e.size());
    let position = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let button = PointerEventButton::Left;
    for ev in [
        SlintEvent::PointerMoved { position },
        SlintEvent::PointerPressed { position, button },
        SlintEvent::PointerReleased { position, button },
    ] {
        w.window().dispatch_event(ev);
        pump();
    }
}

fn labelled(w: &AppWindow, text: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(w, text).collect()
}

// ── 열고 닫기 ──

#[test]
fn clicking_a_friend_in_the_list_opens_the_talk() {
    on_ui(|| {
        let mut b = Bench::with_past(2, 0);
        assert!(!shows(&b.w, "대화는 이 컴퓨터에만 저장돼요."));
        click(&b.w, &labelled(&b.w, "가온")[0]);
        assert_eq!(b.w.get_talking(), "가온");
        b.wait("옛말이 보임", |w| shows(w, "옛말 2"));
        assert_eq!(b.texts(), ["옛말 1", "옛말 2"]);
        assert!(shows(&b.w, "대화는 이 컴퓨터에만 저장돼요."));
        assert!(!shows(&b.w, "아직 나눈 말이 없어요"));

        find(&b.w, "친구들 보기").invoke_accessible_default_action();
        pump();
        assert_eq!(b.w.get_talking(), "");
        assert!(!shows(&b.w, "대화는 이 컴퓨터에만 저장돼요."));
        assert!(b.lines().is_empty(), "닫으면 화면에 들고 있지 않는다");
    });
}

#[test]
fn clicking_a_bird_opens_the_talk() {
    on_ui(|| {
        let mut b = Bench::new();
        b.online(true);
        let bird = labelled(&b.w, "가온")
            .into_iter()
            .find(|e| e.absolute_position().x > 292.0)
            .expect("전깃줄 위의 새");
        click(&b.w, &bird);
        assert_eq!(b.w.get_talking(), "가온");
        b.wait("빈 대화", |w| shows(w, "아직 나눈 말이 없어요"));
    });
}

#[test]
fn another_friend_shows_another_talk() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 0);
        b.open("가온");
        assert_eq!(b.texts(), ["옛말 1"]);
        b.open("나래");
        assert!(b.lines().is_empty());
        // 보고 있지 않은 친구의 말은 끼어들지 않는다
        b.hear(9, "가온의 말");
        assert!(b.lines().is_empty());
        b.open("가온");
        assert_eq!(b.texts(), ["옛말 1"]);
    });
}

#[test]
fn a_friend_who_is_removed_or_renamed() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 0);
        b.open("가온");
        b.state.friends[0].name = "가온이".into();
        b.show_state();
        assert_eq!(b.w.get_talking(), "가온이");
        assert_eq!(b.lines()[0].who, "가온이");
        b.state.friends.remove(0);
        b.show_state();
        assert_eq!(b.w.get_talking(), "", "친구가 아니면 닫힌다");
    });
}

#[test]
fn a_call_closes_the_talk_and_it_can_be_opened_beside_the_call() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 0);
        b.open("가온");
        b.w.set_call_phase("in-call".into());
        pump();
        assert_eq!(b.w.get_talking(), "", "통화 채팅이 보인다");
        b.w.set_chat_open(false);
        b.open("가온");
        assert!(b.w.get_chat_open() && shows(&b.w, "옛말 1"));
        find(&b.w, "통화 채팅으로 돌아가기").invoke_accessible_default_action();
        pump();
        assert_eq!(b.w.get_talking(), "");
        assert!(!shows(&b.w, "옛말 1"));
        b.w.set_call_phase("idle".into());
    });
}

#[test]
fn a_friend_who_is_on_can_be_called_from_the_talk() {
    on_ui(|| {
        let mut b = Bench::new();
        let (calls, call) = log::<String>();
        b.w.on_call_friend(move |n| call(n.into()));
        b.open("가온");
        assert!(find_all(&b.w, "가온 님에게 전화").is_empty());
        b.online(true);
        find(&b.w, "가온 님에게 전화").invoke_accessible_default_action();
        assert_eq!(*calls.borrow(), ["가온"]);
        b.online(false);
        assert!(find_all(&b.w, "가온 님에게 전화").is_empty());
    });
}

#[test]
fn a_call_between_two_uses_their_talk_as_its_chat() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 0);
        b.w.set_call_phase("in-call".into());
        pump();
        in_call_with(&b.w, Some(b.gaon));
        b.wait("지난 대화가 보임", |w| shows(w, "옛말 1"));
        let back = "통화 채팅으로 돌아가기";
        assert!(find_all(&b.w, back).is_empty());

        // 다른 친구의 대화를 보다가 닫으면 통화하는 친구의 대화로 돌아온다
        b.open("나래");
        find(&b.w, back).invoke_accessible_default_action();
        b.wait("돌아옴", |w| {
            w.get_talking() == "가온" && shows(w, "옛말 1")
        });

        // 접어 둔 동안 온 말은 채팅 단추에 점으로 보인다
        b.w.set_chat_open(false);
        b.hear(2, "보고 있어?");
        assert!(b.w.get_chat_unread());
        b.w.set_chat_open(true);
        pump();
        assert!(!b.w.get_chat_unread() && shows(&b.w, "보고 있어?"));
        b.hear(3, "응");
        assert!(!b.w.get_chat_unread());

        // 셋째가 들어오면 통화 채팅이 보인다. 다른 친구를 보던 중이면 그대로 둔다
        in_call_with(&b.w, None);
        assert_eq!(b.w.get_talking(), "");
        in_call_with(&b.w, Some(b.gaon));
        b.open("나래");
        in_call_with(&b.w, None);
        assert_eq!(b.w.get_talking(), "나래");
        b.w.set_chat_open(false);
        b.hear(4, "안 보이는 말");
        assert!(!b.w.get_chat_unread(), "통화 채팅의 새 말이 아니다");

        // 전체 화면에서는 통화하는 친구의 말만 잠깐 뜬다 (이슈 #208)
        b.w.set_remote_sharing(true);
        b.w.invoke_open_full();
        b.hear(5, "다른 통화의 말");
        assert!(find_all(&b.w, "가온: 다른 통화의 말").is_empty());
        in_call_with(&b.w, Some(b.gaon));
        b.w.set_chat_open(false);
        b.hear(6, "이 줄 봐");
        assert!(b.w.get_chat_unread() && b.w.get_talking() == "나래");
        // 누르면 보던 나래가 아니라 이 말이 있는 대화가 열린다
        find(&b.w, "가온: 이 줄 봐").invoke_accessible_default_action();
        b.wait("통화하는 친구의 대화가 열림", |w| {
            w.get_chat_open() && w.get_talking() == "가온" && shows(w, "옛말 1")
        });
        b.w.set_remote_sharing(false);
        b.w.set_call_phase("idle".into());
    });
}

#[test]
fn a_talk_that_opens_by_itself_does_not_take_the_keyboard() {
    on_ui(|| {
        let mut b = Bench::new();
        let typed = |b: &Bench| {
            let text = slint::SharedString::from("a");
            b.w.window().dispatch_event(SlintEvent::KeyPressed { text });
            pump();
            let field = find(&b.w, "메시지");
            field.accessible_value().unwrap().to_string()
        };
        b.open("나래");
        assert_eq!(typed(&b), "a", "눌러서 열면 바로 쓸 수 있다");
        b.w.set_call_phase("in-call".into());
        settle(&b.w);
        in_call_with(&b.w, Some(b.gaon));
        b.wait("가온과의 대화", |w| w.get_talking() == "가온");
        assert_eq!(typed(&b), "");
        b.w.set_call_phase("idle".into());
    });
}

#[test]
fn being_told_again_who_is_on_the_call_changes_nothing() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 0);
        b.w.set_call_phase("in-call".into());
        pump();
        in_call_with(&b.w, Some(b.gaon));
        b.open("나래");
        // 친구 상태가 바뀔 때마다 다시 불린다
        in_call_with(&b.w, Some(b.gaon));
        assert_eq!(b.w.get_talking(), "나래");
        b.w.set_call_phase("idle".into());
    });
}

// ── 보내기 ──

#[test]
fn what_i_send_to_a_friend_who_is_off_waits_and_is_kept() {
    on_ui(|| {
        let mut b = Bench::new();
        b.open("가온");
        b.say("이따 보자");
        b.wait("내 말이 보임", |w| w.get_talk().row_count() == 1);
        let line = &b.lines()[0];
        assert!(line.mine && line.waiting && line.first && !line.time.is_empty());
        assert!(shows(&b.w, "대기 중"));
        assert_eq!(find(&b.w, "메시지").accessible_value().unwrap(), "");
        b.open("나래");
        b.open("가온");
        assert_eq!(b.texts(), ["이따 보자"]);
        assert_eq!(b.waiting(), [true]);

        b.say("늦지 마");
        b.wait("둘째 말", |w| w.get_talk().row_count() == 2);
        let (friend, upto) = (b.gaon, 1);
        on_event(&b.w, ChatEvent::Delivered { friend, upto });
        assert_eq!(b.waiting(), [false, true], "간 말만 바뀐다");
        on_event(&b.w, ChatEvent::Delivered { friend, upto: 2 });
        pump();
        assert!(!shows(&b.w, "대기 중"));
        assert!(shows(&b.w, "이따 보자"));
    });
}

#[test]
fn waiting_shows_late_when_the_friend_is_on() {
    on_ui(|| {
        let mut b = Bench::new();
        b.online(true);
        b.open("가온");
        b.say("들려?");
        b.wait("내 말이 보임", |w| w.get_talk().row_count() == 1);
        assert_eq!(b.waiting(), [false], "금방 가므로 깜빡이지 않는다");
        b.wait("몇 초가 지나도 못 갔다", |w| shows(w, "대기 중"));
        b.online(false);
        assert_eq!(b.waiting(), [true]);
    });
}

#[test]
fn an_old_app_is_told_apart() {
    on_ui(|| {
        let mut b = Bench::new();
        b.online(true);
        b.open("가온");
        b.state.friends[0].chat = false;
        b.show_state();
        assert_eq!(
            b.w.get_talk_hint(),
            "",
            "기다리는 말이 없으면 알릴 것도 없다"
        );
        b.say("새 판 받았어?");
        b.wait("내 말이 보임", |w| w.get_talk().row_count() == 1);
        assert_eq!(b.waiting(), [true]);
        let why = "가온 님이 앱을 새 판으로 바꾸면 보내져요";
        assert_eq!(b.w.get_talk_hint(), why);
        assert!(shows(&b.w, why));
        b.online(false);
        assert_eq!(b.w.get_talk_hint(), "", "꺼져 있으면 대기 중으로 충분하다");
    });
}

#[test]
fn text_that_cannot_be_sent_stays_in_the_field() {
    on_ui(|| {
        let mut b = Bench::new();
        b.open("가온");
        let long = "가".repeat(20_000);
        b.say(&long);
        assert_eq!(
            find(&b.w, "메시지").accessible_value().unwrap(),
            long.as_str()
        );
        assert_eq!(b.w.get_talk_hint(), "말이 너무 길어요. 나눠서 보내 주세요");
        b.say("짧게");
        b.wait("짧은 말만 보임", |w| w.get_talk().row_count() == 1);
        assert_eq!(b.w.get_talk_hint(), "");
        b.say("   ");
        assert_eq!(b.w.get_talk_hint(), "", "빈 말은 조용히 넘어간다");
        assert_eq!(b.texts(), ["짧게"]);
    });
}

#[test]
fn nothing_typed_is_lost_when_the_history_cannot_be_opened() {
    on_ui(|| {
        let b = Bench::new();
        // 첫 토막이 오지 않는다
        find(&b.w, "가온 대화").invoke_accessible_default_action();
        pump();
        b.say("사라지면 안 되는 말");
        let kept = find(&b.w, "메시지").accessible_value().unwrap();
        assert_eq!(kept, "사라지면 안 되는 말");
        assert!(!shows(&b.w, "아직 나눈 말이 없어요"));
    });
}

#[test]
fn half_written_words_stay_with_the_friend_they_are_for() {
    on_ui(|| {
        let mut b = Bench::new();
        let field = |b: &Bench| {
            let field = find(&b.w, "메시지");
            field.accessible_value().unwrap().to_string()
        };
        b.open("가온");
        find(&b.w, "메시지").set_accessible_value("가온에게 쓰던 글");
        // 화면이 다시 그려지기 전에 바로 옮겨 가도 섞이지 않는다
        find(&b.w, "나래 대화").invoke_accessible_default_action();
        assert_eq!(field(&b), "");
        b.wait("열림", |w| !w.get_talk_more());
        assert!(
            is_writing(&b.w),
            "다른 친구에게 쓰던 글도 앱을 닫으면 사라진다"
        );
        b.open("가온");
        assert_eq!(field(&b), "가온에게 쓰던 글");
        find(&b.w, "친구들 보기").invoke_accessible_default_action();
        pump();
        assert!(is_writing(&b.w));
        b.open("가온");
        assert_eq!(field(&b), "가온에게 쓰던 글");
        press(&b.w, Key::Return);
        b.wait("보냄", |w| w.get_talk().row_count() == 1);
        assert_eq!(field(&b), "");
        b.open("나래");
        b.open("가온");
        assert_eq!(field(&b), "", "보낸 글은 돌아오지 않는다");
        assert!(!is_writing(&b.w));
    });
}

// ── 안 읽은 말과 알림 ──

#[test]
fn unread_words_are_counted_until_they_are_seen() {
    on_ui(|| {
        let mut b = Bench::with_past(1, 3);
        b.online(true);
        let badge = "안 읽은 말 3개";
        b.wait("켜면 바로 센다", |w| shows(w, badge));
        assert_eq!(labelled(&b.w, badge).len(), 2, "목록과 새 옆");
        // 창을 보고 있지 않으면 열려 있어도 읽은 것이 아니다
        look(&b.w, false);
        b.open("가온");
        assert_eq!(b.texts().last().unwrap(), "안 읽은 말 4");
        assert_eq!(b.w.get_friends().row_data(0).unwrap().unread, 3);
        look(&b.w, true);
        b.wait("보면 0이 된다", |w| {
            w.get_friends().row_data(0).unwrap().unread == 0
        });
        assert!(!shows(&b.w, badge));
    });
}

#[test]
fn a_folded_talk_during_a_call_is_not_read() {
    on_ui(|| {
        let mut b = Bench::with_past(0, 2);
        b.w.set_call_phase("in-call".into());
        b.wait("센다", |w| shows(w, "안 읽은 말 2개"));
        look(&b.w, false);
        b.open("가온");
        b.w.set_chat_open(false);
        pump();
        look(&b.w, true);
        b.lobby.read_chat(b.narae);
        b.lobby.open_chat(b.gaon, 60);
        b.wait("아직 안 읽음", |w| w.get_talk_to_end() >= 2);
        assert!(shows(&b.w, "안 읽은 말 2개"));
        b.w.set_chat_open(true);
        b.wait("펴면 읽는다", |w| !shows(w, "안 읽은 말 2개"));
        b.w.set_call_phase("idle".into());
    });
}

#[test]
fn a_new_word_is_notified_without_its_content() {
    on_ui(|| {
        let mut b = Bench::new();
        b.state.friends[0].name = "알림가온".into();
        b.show_state();
        b.hear(1, "비밀 이야기");
        assert!(was_shown("알림가온", "새 말이 왔어요"));
        b.hear(2, "또 비밀");
        b.hear(3, "잇따라");
        pump();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(shown("알림가온").len(), 1, "잇따라 온 말은 한 번만");
        assert!(shown("").iter().all(|(t, b)| {
            !t.contains("비밀") && !b.contains("비밀") && !b.contains("잇따라")
        }));

        // 보고 있는 대화는 알리지 않는다
        b.state.friends[0].name = "보는가온".into();
        b.show_state();
        TALKS.with_borrow_mut(|t| t.told.clear());
        find(&b.w, "보는가온 대화").invoke_accessible_default_action();
        b.wait("열림", |w| !w.get_talk_more());
        b.hear(4, "보고 있지?");
        std::thread::sleep(Duration::from_millis(100));
        assert!(shown("보는가온").is_empty());
        look(&b.w, false);
        b.hear(5, "어디 갔어?");
        assert!(was_shown("보는가온", "새 말이 왔어요"));
    });
}

// ── 긴 대화 ──

#[test]
fn a_long_talk_opens_at_the_end_and_grows_upwards() {
    on_ui(|| {
        let mut b = Bench::with_past(150, 0);
        b.open("가온");
        assert_eq!(b.lines().len(), PAGE);
        assert!(shows(&b.w, "옛말 150") && b.w.get_talk_more());
        let y = |b: &Bench, t: &str| labelled(&b.w, t)[0].absolute_position().y;
        assert!(y(&b, "옛말 150") < 656.0, "가장 최근 말이 화면 안에 있다");
        assert!(!shows(&b.w, "옛말 91"), "위로 올려야 보인다");
        assert!(find_all(&b.w, "최근 말로").is_empty());

        scroll(&b.w, 100_000.0);
        let before = y(&b, "옛말 100");
        b.wait("더 오래된 말", |w| {
            w.get_talk().row_count() == 2 * PAGE
        });
        assert_eq!(y(&b, "옛말 100"), before, "보던 말은 제자리에 있다");
        scroll(&b.w, 100_000.0);
        b.wait("끝까지", |w| w.get_talk().row_count() == 150);
        assert!(!b.w.get_talk_more());
        let want: Vec<_> = (1..=150).map(|n| format!("옛말 {n}")).collect();
        assert_eq!(b.texts(), want);

        find(&b.w, "최근 말로").invoke_accessible_default_action();
        b.wait("맨 아래로", |w| w.get_talk_at_end());
        assert!(y(&b, "옛말 150") < 656.0);
    });
}

/// 대화 위에서 휠을 굴린다. 양수면 위로 간다.
fn scroll(w: &AppWindow, by: f32) {
    let position = slint::LogicalPosition::new(600.0, 300.0);
    w.window()
        .dispatch_event(SlintEvent::PointerMoved { position });
    w.window().dispatch_event(SlintEvent::PointerScrolled {
        position,
        delta_x: 0.0,
        delta_y: by,
    });
    settle(w);
}

#[test]
fn a_new_word_does_not_pull_me_down_while_i_read_old_ones() {
    on_ui(|| {
        let mut b = Bench::with_past(60, 0);
        b.open("가온");
        b.hear(61, "아래에 있으면 따라간다");
        let y = |b: &Bench, t: &str| labelled(&b.w, t)[0].absolute_position().y;
        assert!(y(&b, "아래에 있으면 따라간다") < 656.0);
        assert!(!b.w.get_talk_news(), "이미 보인다");
        scroll(&b.w, 300.0);
        let before = y(&b, "옛말 40");
        b.hear(62, "새 말");
        assert_eq!(y(&b, "옛말 40"), before);
        find(&b.w, "새 말 보기").invoke_accessible_default_action();
        b.wait("맨 아래로", |w| w.get_talk_at_end());
        // 내가 쓰면 아래로 간다
        scroll(&b.w, 300.0);
        assert!(!b.w.get_talk_at_end());
        b.say("내 말");
        b.wait("내 말이 보임", |w| {
            w.get_talk_at_end() && shows(w, "내 말")
        });
    });
}

#[test]
fn only_part_of_a_very_long_talk_stays_on_the_screen() {
    on_ui(|| {
        let mut b = Bench::with_past(MOST as u64 + 100, 0);
        b.open("가온");
        for n in 2..=MOST / PAGE {
            scroll(&b.w, 100_000.0);
            b.wait("더 오래된 말", |w| {
                w.get_talk().row_count() == n * PAGE
            });
        }
        assert!(!b.w.get_talk_cut());
        scroll(&b.w, 100_000.0);
        b.wait("아래쪽을 뺀다", |w| w.get_talk_cut());
        assert_eq!(b.lines().len(), MOST);
        assert_eq!(b.texts()[0], "옛말 41");
        assert_eq!(b.texts()[MOST - 1], format!("옛말 {}", MOST + 40));
        // 빠진 말 뒤에 새 말을 잇지 않는다
        b.hear(9999, "새 말");
        assert_eq!(b.lines().len(), MOST);
        assert!(shows(&b.w, "새 말 보기"));
        b.say("내 말");
        b.wait("최근 말로 돌아간다", |w| {
            !w.get_talk_cut() && shows(w, "내 말")
        });
        assert_eq!(b.lines().len(), PAGE);
        assert_eq!(b.texts()[PAGE - 2], format!("옛말 {}", MOST + 100));
        assert!(b.w.get_talk_at_end());
    });
}

#[test]
fn a_talk_kept_open_for_days_does_not_grow_without_end() {
    on_ui(|| {
        let mut b = Bench::new();
        b.open("가온");
        for n in 1..=MOST as u64 {
            let message = said(false, n, now_ms(), "말");
            let friend = b.gaon;
            on_event(&b.w, ChatEvent::Message { friend, message });
        }
        assert_eq!(b.lines().len(), MOST);
        // 하나 더 오면 파일에서 최근 것만 다시 읽는다 (여기서는 파일이 비어 있다)
        b.hear(MOST as u64 + 1, "넘치는 말");
        b.wait("다시 읽음", |w| w.get_talk().row_count() == 0);
    });
}

// ── 지우기 ──

#[test]
fn clearing_asks_first() {
    on_ui(|| {
        let mut b = Bench::with_past(3, 0);
        b.open("가온");
        ask_to_clear(&b.w);
        let question = "대화를 모두 지울까요? 친구 쪽에는 남아요.";
        assert!(shows(&b.w, question));
        find(&b.w, "취소").invoke_accessible_default_action();
        pump();
        assert!(!shows(&b.w, question));
        assert_eq!(b.lines().len(), 3);
        ask_to_clear(&b.w);
        find(&b.w, "지우기").invoke_accessible_default_action();
        b.wait("지워짐", |w| shows(w, "아직 나눈 말이 없어요"));
        b.open("나래");
        b.open("가온");
        assert!(b.lines().is_empty(), "파일에서도 지워졌다");
        // 묻는 채로 다른 친구를 보면 묻던 것은 사라진다
        ask_to_clear(&b.w);
        b.open("나래");
        assert!(!shows(&b.w, question));
    });
}

/// 메뉴에서 "대화 지우기…"를 고른다.
fn ask_to_clear(w: &AppWindow) {
    find(w, "대화 메뉴").invoke_accessible_default_action();
    pump();
    press(w, Key::DownArrow);
    press(w, Key::Return);
}

// ── 한 줄의 모양 ──

fn at(d: u32, h: u32, m: u32) -> u64 {
    let t = Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
    t.timestamp_millis() as u64
}

#[test]
fn days_and_times_are_written_the_korean_way() {
    let day = |ms| day_label(local(ms), 2026);
    assert_eq!(day(at(28, 0, 0)), "12월 28일 월요일");
    assert_eq!(day(at(27, 23, 59)), "12월 27일 일요일");
    assert_eq!(
        day_label(local(at(28, 0, 0)), 2027),
        "2026년 12월 28일 월요일"
    );
    let time = |h, m| time_label(local(at(28, h, m)));
    assert_eq!(time(0, 5), "오전 12:05");
    assert_eq!(time(9, 30), "오전 9:30");
    assert_eq!(time(12, 0), "오후 12:00");
    assert_eq!(time(22, 29), "오후 10:29");
    // 엉뚱한 시각이 와도 멈추지 않는다
    let _ = day_label(local(u64::MAX), 2026);
}

#[test]
fn words_are_grouped_by_person_time_and_day() {
    let words = [
        said(false, 1, at(27, 23, 50), "가"),
        said(false, 2, at(27, 23, 54), "나"),
        said(false, 3, at(27, 23, 59), "다"),
        said(false, 4, at(28, 0, 1), "라"),
        said(true, 1, at(28, 0, 2), "마"),
        said(true, 2, at(28, 0, 3), "바"),
        said(false, 5, at(28, 0, 3), "사"),
    ];
    let group = |i: usize| {
        let before = i.checked_sub(1).map(|i| &words[i]);
        let l = line(before, &words[i], &Who::default(), false);
        (l.first, !l.day.is_empty())
    };
    let got: Vec<_> = (0..words.len()).map(group).collect();
    assert_eq!(
        got,
        [
            (true, true),
            (false, false),
            (true, false), // 5분 넘게 쉼
            (true, true),  // 날이 바뀜
            (true, false),
            (false, false),
            (true, false),
        ]
    );
    let who = Who {
        friend: "가온".into(),
        bird: 3,
        me: "동균".into(),
    };
    let theirs = line(None, &words[0], &who, false);
    assert_eq!(
        (theirs.who.as_str(), theirs.bird, theirs.mine),
        ("가온", 3, false)
    );
    let mine = line(None, &words[4], &who, true);
    assert_eq!((mine.who.as_str(), mine.bird), ("동균", 0));
    assert!(mine.mine && mine.waiting);
}

#[test]
fn older_words_join_the_ones_already_shown() {
    on_ui(|| {
        let mut b = Bench::with_past(PAGE as u64 + 5, 0);
        b.open("가온");
        assert!(b.lines()[0].first);
        scroll(&b.w, 100_000.0);
        b.wait("더 오래된 말", |w| {
            w.get_talk().row_count() == PAGE + 5
        });
        // 1초마다 한 말이라 모두 한 묶음이고 날짜는 맨 위에 한 번만 나온다
        let first = b.lines().iter().filter(|l| l.first).count();
        let days = b.lines().iter().filter(|l| !l.day.is_empty()).count();
        assert_eq!((first, days), (1, 1));
    });
}

/// 친구가 색을 바꾸면 열어 둔 대화의 새도 바뀐다 (이슈 #233).
#[test]
fn a_friend_changes_color_while_i_read() {
    on_ui(|| {
        let mut b = Bench::with_past(3, 0);
        b.open("가온");
        assert!(b.lines().iter().all(|l| (1..=10).contains(&l.bird)));
        let red = jojal_core::Color([200, 80, 60]);
        b.state.friends[0].color = Some(red);
        b.show_state();
        let birds: Vec<i32> = b.lines().iter().map(|l| l.bird).collect();
        assert_eq!(birds, [crate::birds::picked(red); 3]);
    });
}
