//! 친구 목록 화면 시험: 무엇이 보이고, 누르면 무엇이 되는지 (이슈 #175).

use std::cell::RefCell;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{LogicalPosition, Model};

use super::tests::{friend, person};
use super::*;
use crate::testing::{clipboard, find, find_all, key, on_ui, pump, state, window};

/// 화면에 이 글이 보이는지.
fn shows(w: &AppWindow, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, text).any(|e| e.computed_opacity() > 0.0)
}

/// 친구 넷(둘은 켜짐)이 있는 창.
fn with_friends() -> (AppWindow, LobbyState) {
    let w = window();
    let mut s = state(&key());
    s.friends = vec![
        friend("가온", true),
        friend("나래", false),
        friend("다솜", true),
        friend("라온", false),
    ];
    render(&w, &s, &CallView::default(), &[]);
    w.show().unwrap();
    pump();
    (w, s)
}

fn middle(e: &ElementHandle) -> LogicalPosition {
    let (at, size) = (e.absolute_position(), e.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn log<T: 'static>() -> (Rc<RefCell<Vec<T>>>, impl Fn(T)) {
    let seen = Rc::new(RefCell::new(vec![]));
    let into = seen.clone();
    (seen, move |v| into.borrow_mut().push(v))
}

#[test]
fn friends_are_grouped_with_counts() {
    on_ui(|| {
        let (w, mut s) = with_friends();
        assert_eq!(w.get_online_count(), 2);
        assert!(shows(&w, "온라인") && shows(&w, "오프라인"));
        assert!(!shows(&w, "친구 요청") && !shows(&w, "전화"));
        // 줄 높이는 40, 창 폭 292에서 잘리지 않음
        let rows: Vec<f32> = ["가온", "다솜"]
            .iter()
            .map(|n| find_text(&w, n).absolute_position().y)
            .collect();
        assert_eq!(rows[1] - rows[0], 40.0);
        // 묶음 이름은 그 묶음의 첫 친구 바로 위에 있다
        let y = |t: &str| find_text(&w, t).absolute_position().y;
        let order = ["온라인", "가온", "다솜", "오프라인", "나래", "라온"].map(y);
        assert!(order.is_sorted(), "{order:?}");

        for f in &mut s.friends {
            f.online = true;
        }
        render(&w, &s, &CallView::default(), &[]);
        assert!(
            shows(&w, "온라인") && !shows(&w, "오프라인"),
            "빈 묶음은 없다"
        );
        for f in &mut s.friends {
            f.online = false;
        }
        render(&w, &s, &CallView::default(), &[]);
        assert!(!shows(&w, "온라인") && shows(&w, "오프라인"));
        // 서버가 꺼져 접속 상태를 몰라도, 통화 중인 친구는 온라인 묶음에 남는다
        let call = CallView {
            in_call: true,
            members: vec!["나래".into()],
            ringing: vec![],
        };
        render(&w, &s, &call, &[]);
        assert_eq!(w.get_online_count(), 1);
        assert_eq!(w.get_friends().row_data(0).unwrap().name, "나래");
        w.hide().unwrap();
    });
}

fn find_text(w: &AppWindow, text: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, text)
        .next()
        .unwrap_or_else(|| panic!("'{text}'이(가) 안 보임"))
}

#[test]
fn the_call_button_shows_on_the_row_i_point_at() {
    on_ui(|| {
        let (w, _) = with_friends();
        let (calls, call) = log::<String>();
        w.on_call_friend(move |n| call(n.into()));
        let button = find(&w, "가온 통화");
        assert_eq!(button.computed_opacity(), 0.0);
        let over = |at: LogicalPosition| {
            w.window()
                .dispatch_event(WindowEvent::PointerMoved { position: at });
            pump();
        };
        over(middle(&find_text(&w, "가온")));
        assert_eq!(button.computed_opacity(), 1.0, "가리킨 줄");
        assert_eq!(find(&w, "다솜 통화").computed_opacity(), 0.0, "다른 줄");
        over(middle(&button));
        assert_eq!(button.computed_opacity(), 1.0, "단추 위에서도 남는다");
        button.mock_single_click(PointerEventButton::Left);
        assert_eq!(*calls.borrow(), ["가온"]);

        // 꺼진 친구에게는 없다
        over(middle(&find_text(&w, "나래")));
        assert!(find_all(&w, "나래 통화").is_empty());

        // 통화를 준비하는 동안과 서버가 끊긴 동안에는 못 누른다
        w.set_server_connected(false);
        find(&w, "가온 통화").invoke_accessible_default_action();
        assert_eq!(calls.borrow().len(), 1);
        w.hide().unwrap();
    });
}

#[test]
fn the_call_button_can_be_reached_with_the_keyboard() {
    on_ui(|| {
        let (w, _) = with_friends();
        let (calls, call) = log::<String>();
        w.on_call_friend(move |n| call(n.into()));
        for _ in 0..20 {
            press(&w, Key::Tab.into());
            pump();
            if find(&w, "다솜 통화").computed_opacity() > 0.0 {
                press(&w, " ".into());
                break;
            }
        }
        assert_eq!(*calls.borrow(), ["다솜"]);
        w.hide().unwrap();
    });
}

fn press(w: &AppWindow, text: slint::SharedString) {
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn rows_follow_the_call() {
    on_ui(|| {
        let (w, s) = with_friends();
        w.set_call_phase("in-call".into());
        let call = CallView {
            in_call: true,
            members: vec!["가온".into()],
            ringing: vec!["나래".into()],
        };
        render(&w, &s, &call, &[]);
        assert!(shows(&w, "통화 중") && shows(&w, "전화 거는 중"));
        let (calls, log_call) = log::<String>();
        w.on_call_friend(move |n| log_call(n.into()));
        find(&w, "다솜 초대").mock_single_click(PointerEventButton::Left);
        assert_eq!(*calls.borrow(), ["다솜"]);
        assert!(
            find_all(&w, "라온 초대").is_empty(),
            "꺼진 친구는 못 부른다"
        );
        w.hide().unwrap();
    });
}

/// 줄에서 오른쪽을 눌러 뜬 메뉴의 몇 번째(1부터) 것을 키보드로 고른다.
fn choose(w: &AppWindow, name: &str, nth: usize) {
    find_text(w, name).mock_single_click(PointerEventButton::Right);
    pump();
    for _ in 0..nth {
        press(w, Key::DownArrow.into());
    }
    press(w, Key::Return.into());
    pump();
}
const COPY_TAG: usize = 1;
const DELETE: usize = 2;
const BLOCK: usize = 3;

#[test]
fn deleting_and_blocking_ask_once_more() {
    on_ui(|| {
        let (w, s) = with_friends();
        let (gone, remove) = log::<String>();
        w.on_remove_friend(move |n| remove(n.into()));
        let (blocked, block) = log::<String>();
        w.on_block_peer(move |n| block(n.into()));

        choose(&w, "나래", DELETE);
        assert!(shows(&w, "친구를 삭제할까요?") && gone.borrow().is_empty());
        // 그사이 목록이 새로 와도 묻던 것은 남는다
        render(&w, &s, &CallView::default(), &[]);
        assert!(shows(&w, "친구를 삭제할까요?"));
        find(&w, "취소").mock_single_click(PointerEventButton::Left);
        assert!(!shows(&w, "친구를 삭제할까요?") && gone.borrow().is_empty());

        choose(&w, "나래", DELETE);
        find(&w, "삭제").mock_single_click(PointerEventButton::Left);
        assert_eq!(*gone.borrow(), ["나래"]);
        choose(&w, "가온", BLOCK);
        assert!(blocked.borrow().is_empty());
        find(&w, "차단").mock_single_click(PointerEventButton::Left);
        assert_eq!(*blocked.borrow(), ["가온"]);
        assert_eq!(gone.borrow().len(), 1);

        choose(&w, "가온", COPY_TAG);
        assert_eq!(clipboard(), format!("가온#{}", s.friends[0].tag));
        w.hide().unwrap();
    });
}

#[test]
fn calls_and_requests_are_answered_in_the_list() {
    on_ui(|| {
        let (w, mut s) = with_friends();
        s.requests = vec![person("요청", None)];
        s.introductions = vec![person("소개", Some("가온"))];
        let incoming = [IncomingCall {
            call: "c1".into(),
            name: "다솜".into(),
            key: s.friends[2].key,
            others: 0,
            room: "r".into(),
        }];
        render(&w, &s, &CallView::default(), &incoming);
        assert!(shows(&w, "전화") && shows(&w, "이 통화에 있는 사람") && shows(&w, "친구 요청"));
        // 전화한 친구는 목록과 같은 색 새다
        let row = |n: &str| w.get_friends().iter().find(|f| f.name == n).unwrap().bird;
        assert_eq!(w.get_notices().row_data(0).unwrap().bird, row("다솜"));

        let (seen, add) = log::<(String, String, bool)>();
        let add = Rc::new(add);
        let a = add.clone();
        w.on_answer_call(move |id, yes| a(("전화".into(), id.into(), yes)));
        let a = add.clone();
        w.on_answer_request(move |id, yes| a(("요청".into(), id.into(), yes)));
        let a = add.clone();
        w.on_answer_introduction(move |id, yes| a(("소개".into(), id.into(), yes)));
        let (request, introduction) = (
            s.requests[0].key.to_string(),
            s.introductions[0].key.to_string(),
        );
        for (label, kind, id, yes) in [
            ("다솜 받기", "전화", "c1", true),
            ("다솜 거절", "전화", "c1", false),
            ("요청 수락", "요청", &request, true),
            ("요청 거절", "요청", &request, false),
            ("소개 친구 추가", "소개", &introduction, true),
            ("소개 무시", "소개", &introduction, false),
        ] {
            find(&w, label).mock_single_click(PointerEventButton::Left);
            let last = seen.borrow().last().cloned();
            assert_eq!(last, Some((kind.into(), id.into(), yes)), "{label}");
        }
        let (blocked, block) = log::<String>();
        w.on_block_request(move |id| block(id.into()));
        choose(&w, "요청", 1);
        assert_eq!(*blocked.borrow(), [request]);
        w.hide().unwrap();
    });
}

#[test]
fn a_new_request_does_not_change_the_colors_of_friends() {
    on_ui(|| {
        let (w, mut s) = with_friends();
        let birds = |w: &AppWindow| -> Vec<_> { w.get_friends().iter().map(|f| f.bird).collect() };
        let before = birds(&w);
        s.requests = (0..5).map(|i| person(&format!("요청{i}"), None)).collect();
        render(&w, &s, &CallView::default(), &[]);
        assert_eq!(birds(&w), before);
        w.hide().unwrap();
    });
}

#[test]
fn the_first_screen_asks_for_a_nickname_then_a_friend() {
    on_ui(|| {
        let w = window();
        let me = key();
        let mut s = state(&me);
        s.nickname_chosen = false;
        render(&w, &s, &CallView::default(), &[]);
        w.show().unwrap();
        pump();
        assert!(shows(&w, "닉네임을 정해 주세요") && !shows(&w, "아직 친구가 없어요"));
        assert_eq!(find(&w, "내 태그 복사").accessible_enabled(), Some(false));
        let (names, name) = log::<String>();
        w.on_set_nickname(move |n| name(n.into()));
        find(&w, "정하기").mock_single_click(PointerEventButton::Left);
        assert_eq!(*names.borrow(), ["나"]);

        s.nickname_chosen = true;
        render(&w, &s, &CallView::default(), &[]);
        pump();
        assert!(!shows(&w, "닉네임을 정해 주세요") && shows(&w, "아직 친구가 없어요"));
        find(&w, "복사").mock_single_click(PointerEventButton::Left);
        assert_eq!(clipboard(), s.me.to_string());
        find(&w, "친구 추가").mock_single_click(PointerEventButton::Left);
        assert!(w.get_show_add());
        w.hide().unwrap();
    });
}

#[test]
fn adding_a_friend_in_the_small_window() {
    on_ui(|| {
        let (w, mut s) = with_friends();
        let (asked, ask) = log::<String>();
        let weak = w.as_weak();
        w.on_add_friend(move |t| {
            let bad = !t.contains('#');
            let error = if bad { "태그가 없어요" } else { "" };
            weak.unwrap().set_friend_error(error.into());
            ask(t.into());
        });
        find(&w, "친구 추가 열기").mock_single_click(PointerEventButton::Left);
        pump();
        // 열면 바로 칠 수 있다
        for c in "감자".chars() {
            press(&w, c.to_string().into());
        }
        press(&w, Key::Return.into());
        assert_eq!(*asked.borrow(), ["감자"]);
        assert!(shows(&w, "태그가 없어요"), "틀린 까닭이 거기 보인다");
        assert_eq!(
            find(&w, "친구 태그").accessible_value().unwrap(),
            "감자",
            "고칠 수 있게 남는다"
        );
        press(&w, "#".into());
        find(&w, "추가").mock_single_click(PointerEventButton::Left);
        assert_eq!(asked.borrow().last().unwrap(), "감자#");
        assert_eq!(find(&w, "친구 태그").accessible_value().unwrap(), "");

        let handle = person("태오", None).handle;
        s.sent = vec![jojal_core::lobby::SentStatus {
            handle: handle.clone(),
            delivered: true,
        }];
        render(&w, &s, &CallView::default(), &[]);
        assert!(shows(&w, "태오 님에게 요청을 보냈어요"));
        let (cancelled, cancel) = log::<String>();
        w.on_cancel_request(move |h| cancel(h.into()));
        find(&w, &format!("{handle} 요청 취소")).mock_single_click(PointerEventButton::Left);
        assert_eq!(*cancelled.borrow(), [handle.to_string()]);

        press(&w, Key::Escape.into());
        assert!(!w.get_show_add(), "Esc로 닫힘");
        w.hide().unwrap();
    });
}

#[test]
fn news_shows_for_a_while_and_a_lost_server_stays() {
    on_ui(|| {
        let (w, mut s) = with_friends();
        w.set_status_text("가온 님이 받지 않았어요".into());
        pump();
        assert!(shows(&w, "가온 님이 받지 않았어요"));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(7));
        assert!(!shows(&w, "가온 님이 받지 않았어요"));
        s.connected = false;
        render(&w, &s, &CallView::default(), &[]);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(60));
        assert!(shows(&w, server_status(false)));
        w.hide().unwrap();
    });
}

#[test]
fn sound_settings_are_locked_during_a_call() {
    on_ui(|| {
        let (w, _) = with_friends();
        let names = ["기본 마이크", "USB 마이크"].map(slint::SharedString::from);
        w.set_microphones(model(names.to_vec()));
        find(&w, "마이크와 스피커").mock_single_click(PointerEventButton::Left);
        assert!(w.get_show_sound());
        assert_eq!(find(&w, "마이크").accessible_enabled(), Some(true));
        w.set_call_phase("in-call".into());
        for name in ["마이크", "스피커", "마이크 대신 시험 소리 쓰기"] {
            assert_eq!(find(&w, name).accessible_enabled(), Some(false), "{name}");
        }
        assert!(shows(&w, "통화가 끝나면 바꿀 수 있어요."));
        w.hide().unwrap();
    });
}

#[test]
fn window_buttons_are_drawn_only_where_the_system_does_not() {
    use crate::Chrome;
    on_ui(|| {
        let (w, _) = with_friends();
        let count = || find_all(&w, "창 닫기").len();
        w.global::<Chrome>().set_native_buttons(true);
        assert_eq!(count(), 0, "Mac");
        w.global::<Chrome>().set_native_buttons(false);
        assert_eq!(count(), 1);
        w.set_call_phase("in-call".into());
        pump();
        assert_eq!(count(), 1, "통화 중에도 하나만");
        w.hide().unwrap();
    });
}
