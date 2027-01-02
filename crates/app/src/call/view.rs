//! 통화 화면 시험: 누가 어디에 앉고, 누르면 무엇이 되는지 (이슈 #176).

use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

use super::*;
use crate::testing::{find, find_all, log, on_ui, pump, shows, wait_until, window};

fn person(name: &str, bird: i32) -> PeerItem {
    PeerItem {
        name: name.into(),
        bird,
        connected: true,
        secure: true,
        ..PeerItem::default()
    }
}

const NAMES: [&str; 7] = [
    "가온",
    "나래",
    "다솜",
    "라온",
    "마루",
    "바다",
    "사랑이네큰집",
];

/// 이만큼 통화하는 창.
fn call_with(people: usize) -> AppWindow {
    let w = window();
    w.window().set_size(slint::LogicalSize::new(972.0, 656.0));
    w.set_call_phase("in-call".into());
    with_peers(&w, |m| {
        for (i, n) in NAMES.iter().take(people).enumerate() {
            m.push(person(n, i as i32 + 1));
        }
    });
    refresh_connected(&w);
    w.set_chat_ready(true);
    w.show().unwrap();
    pump();
    w
}

/// (왼쪽, 위, 폭, 높이)
fn area(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let (at, size) = (e.absolute_position(), e.size());
    (at.x, at.y, size.width, size.height)
}

fn wire(w: &AppWindow) -> (f32, f32, f32, f32) {
    area(&find(w, "통화하는 사람"))
}

fn birds(w: &AppWindow) -> Vec<(f32, f32, f32, f32)> {
    let found = ElementHandle::find_by_element_id(w, "Perch::bird");
    found.map(|e| area(&e)).collect()
}

fn press(w: &AppWindow, key: impl Into<slint::SharedString>) {
    let text = key.into();
    let win = w.window();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

#[test]
fn one_to_seven_birds_sit_on_the_wire() {
    on_ui(|| {
        for n in 1..=7 {
            let w = call_with(n);
            let (left, top, width, height) = wire(&w);
            assert_eq!(height, 236.0);
            let birds = birds(&w);
            assert_eq!(birds.len(), n);
            for (i, (x, y, bw, bh)) in birds.iter().enumerate() {
                assert!(
                    *x >= left && x + bw <= left + width && *y >= top,
                    "{n}명 중 {i}번째 새가 칸 밖"
                );
                // 발끝은 줄 위에 있다. 줄은 가운데가 22 내려간 곡선이다.
                let t = ((i as f32 + 0.5) / n as f32) * 2.0 - 1.0;
                let line = top + 150.0 + 22.0 * (1.0 - t * t);
                assert!((y + bh - line).abs() <= 1.5, "{n}명 중 {i}번째 새의 발");
            }
            for pair in birds.windows(2) {
                assert!(pair[0].0 + pair[0].2 < pair[1].0, "{n}명일 때 새가 겹침");
            }
            w.hide().unwrap();
        }
    });
}

#[test]
fn a_name_makes_room_for_its_menu() {
    on_ui(|| {
        let w = call_with(7);
        let name = || {
            let mut all = ElementHandle::find_by_element_id(&w, "Perch::name");
            area(&all.nth(6).unwrap())
        };
        let before = name();
        let (left, _, width, _) = wire(&w);
        let seat = left + width / 7.0 * 6.5;
        assert!(
            (before.0 + before.2 / 2.0 - seat).abs() < 1.0,
            "이름은 새 아래 가운데"
        );
        // 사람을 가리키면 단추가 나오고, 이름과 겹치지 않는다.
        let at = LogicalPosition::new(seat, before.1);
        w.window()
            .dispatch_event(WindowEvent::PointerMoved { position: at });
        pump();
        let menu = find(&w, "사랑이네큰집 메뉴");
        let (x, _, menu_width, _) = area(&menu);
        let now = name();
        assert!(menu.computed_opacity() > 0.9);
        assert!(now.0 + now.2 <= x && x + menu_width <= left + width);
    });
}

#[test]
fn someone_not_connected_yet_is_dim_and_says_why() {
    on_ui(|| {
        let w = call_with(3);
        with_peers(&w, |m| {
            let mut p = m.row_data(1).unwrap();
            p.connected = false;
            p.state_text = "다시 연결 중".into();
            m.set_row_data(1, p);
            let mut p = m.row_data(2).unwrap();
            p.sharing = true;
            m.set_row_data(2, p);
        });
        show_ringing(&w, &["다솜".into(), "하늘".into()]);
        pump();
        assert_eq!(w.get_ringing().row_count(), 1, "이미 앉은 다솜은 뺀다");
        let dim: Vec<f32> = ElementHandle::find_by_element_id(&w, "Perch::bird")
            .map(|e| e.computed_opacity())
            .collect();
        assert_eq!(dim, [1.0, 0.34, 1.0, 0.34]);
        find(&w, "나래, 다시 연결 중");
        find(&w, "다솜, 화면 공유 중");
        find(&w, "하늘, 전화 거는 중");
        assert!(find_all(&w, "하늘 메뉴").is_empty(), "아직 없는 사람");
    });
}

#[test]
fn removing_someone_is_asked_once_more() {
    on_ui(|| {
        let w = call_with(2);
        let (kicked, on_kick) = log::<String>();
        let (blocked, on_block) = log::<String>();
        w.on_kick_peer(move |n| on_kick(n.into()));
        w.on_block_peer(move |n| on_block(n.into()));

        // 방장이 아니면 차단만 있다.
        find(&w, "나래 메뉴").invoke_accessible_default_action();
        pump();
        for k in [Key::DownArrow, Key::DownArrow, Key::Return] {
            press(&w, k);
        }
        assert!(shows(&w, "나래 님을 차단할까요?"));
        assert!(blocked.borrow().is_empty(), "묻기 전에 차단하면 안 됨");
        find(&w, "취소").invoke_accessible_default_action();
        pump();
        assert!(!shows(&w, "나래 님을 차단할까요?") && blocked.borrow().is_empty());

        w.set_is_host(true);
        find(&w, "가온 메뉴").invoke_accessible_default_action();
        pump();
        for k in [Key::DownArrow, Key::DownArrow, Key::Return] {
            press(&w, k);
        }
        assert!(shows(&w, "가온 님을 통화에서 내보낼까요?"));
        assert!(kicked.borrow().is_empty());
        find(&w, "내보내기").invoke_accessible_default_action();
        pump();
        assert_eq!(*kicked.borrow(), ["가온"]);
        assert!(!shows(&w, "가온 님을 통화에서 내보낼까요?"));
        assert!(blocked.borrow().is_empty());
    });
}

#[test]
fn chat_groups_lines_of_the_same_person() {
    on_ui(|| {
        let w = call_with(1);
        w.set_my_nickname("동균".into());
        for (who, text) in [
            ("가온", "안녕"),
            ("가온", "들려?"),
            ("동균", "응"),
            ("가온", "좋아"),
            ("나래", "나도"),
        ] {
            push_chat(&w, who, text, who == "동균");
        }
        pump();
        let first: Vec<bool> = w.get_chat().iter().map(|l| l.first).collect();
        assert_eq!(first, [true, false, true, true, true]);
        assert!(shows(&w, "들려?") && shows(&w, "좋아"));
        let y = |t: &str| {
            let mut all = ElementHandle::find_by_accessible_label(&w, t);
            all.next().unwrap().absolute_position().y
        };
        assert!(y("들려?") - y("안녕") < 24.0, "이어 쓴 말은 붙는다");
        assert!(
            y("응") - y("들려?") > 30.0,
            "다른 사람은 이름이 끼어 떨어진다"
        );
    });
}

#[test]
fn folding_the_chat_gives_the_wire_room() {
    on_ui(|| {
        let w = call_with(4);
        let before = wire(&w).3;
        find(&w, "채팅").invoke_accessible_default_action();
        pump();
        assert!(!w.get_chat_open());
        assert!(wire(&w).3 > before + 200.0);
        assert!(find_all(&w, "메시지").is_empty());

        push_chat(&w, "나", "내 말", true);
        assert!(!w.get_chat_unread(), "내 말은 새 말이 아니다");
        push_chat(&w, "가온", "거기 있어?", false);
        pump();
        find(&w, "채팅, 새 말 있음").invoke_accessible_default_action();
        pump();
        assert!(w.get_chat_open() && !w.get_chat_unread());
        assert!(shows(&w, "거기 있어?"));
        push_chat(&w, "가온", "응?", false);
        assert!(!w.get_chat_unread(), "보고 있으면 점이 뜨지 않는다");
    });
}

#[test]
fn a_long_chat_shows_the_newest_line() {
    on_ui(|| {
        let w = call_with(1);
        for i in 0..120 {
            push_chat(&w, "가온", &format!("{i}번째"), false);
            pump();
        }
        let seen = |t: &str| ElementHandle::find_by_accessible_label(&w, t).next();
        // 그려야 자리가 정해진다.
        let wait = |t: &str| {
            wait_until(t, || {
                w.window().take_snapshot().unwrap();
                seen(t).is_some()
            })
        };
        wait("119번째");
        // 다 내려온 뒤에 온 긴 말도 끝까지 보인다.
        let long = "아주 긴 말이라서 여러 줄이 된다. ".repeat(30);
        push_chat(&w, "가온", &long, false);
        push_chat(&w, "가온", "마지막", false);
        wait("마지막");
        let last = seen("마지막").unwrap();
        assert!(last.absolute_position().y < find(&w, "메시지").absolute_position().y);
    });
}

#[test]
fn the_bar_mutes_shares_and_hangs_up() {
    on_ui(|| {
        let w = call_with(1);
        let (muted, on_mute) = log::<bool>();
        let (pressed, on_press) = log::<&str>();
        let on_press = std::rc::Rc::new(on_press);
        let share = on_press.clone();
        w.on_set_muted(on_mute);
        w.on_toggle_share(move || share("공유"));
        w.on_hang_up(move || on_press("끊기"));
        find(&w, "음소거").invoke_accessible_default_action();
        pump();
        assert_eq!(*muted.borrow(), [true]);
        find(&w, "음소거 해제").invoke_accessible_default_action();
        assert_eq!(*muted.borrow(), [true, false]);
        find(&w, "화면 공유").invoke_accessible_default_action();
        find(&w, "끊기").invoke_accessible_default_action();
        assert_eq!(*pressed.borrow(), ["공유", "끊기"]);
        w.set_sharing(true);
        find(&w, "공유 멈추기");
        w.set_sharing(false);
        w.set_share_starting(true);
        find(&w, "화면 공유").invoke_accessible_default_action();
        assert_eq!(
            pressed.borrow().len(),
            2,
            "공유를 시작하는 동안은 누를 수 없다"
        );
    });
}

#[test]
fn the_lock_shows_only_when_everyone_is_secure() {
    on_ui(|| {
        let w = call_with(2);
        assert!(shows(&w, "암호화된 통화"));
        set_peer_secure(&w, "나래", false);
        refresh_secure(&w);
        assert!(!shows(&w, "암호화된 통화"));
        // 아직 이어지지 않은 사람은 세지 않는다.
        upsert_peer(&w, "나래", "연결 중", false);
        assert!(shows(&w, "암호화된 통화"));
        remove_peer(&w, "가온");
        assert!(!shows(&w, "암호화된 통화"), "이어진 사람이 없다");
        upsert_peer(&w, "나래", "", true);
        set_peer_secure(&w, "나래", true);
        refresh_secure(&w);
        // 상태가 바뀌면 그 말이 잠깐 대신 나온다.
        w.set_status_text("다솜 님이 나갔어요".into());
        pump();
        assert!(shows(&w, "다솜 님이 나갔어요") && !shows(&w, "암호화된 통화"));
    });
}

#[test]
fn the_title_says_who_is_here() {
    let v = |l: &[&str]| -> Vec<String> { l.iter().map(|s| (*s).into()).collect() };
    let of = |on, here: &[&str], ring: &[&str]| title(on, &v(here), &v(ring));
    assert_eq!(of(true, &["지우"], &[]), "지우 님과 통화 중");
    assert_eq!(of(true, &["지우"], &["민재"]), "지우 님과 통화 중");
    assert_eq!(of(true, &["지우", "민재"], &[]), "2명과 통화 중");
    assert_eq!(of(false, &["지우"], &[]), "지우 님과 연결 중");
    assert_eq!(of(false, &[], &["지우"]), "지우 님에게 전화 거는 중");
    assert_eq!(of(false, &["민재"], &["지우"]), "2명과 연결 중");
    assert_eq!(of(false, &[], &[]), "통화를 시작하고 있어요");
}

/// 바탕과 같은 색을 고른 새도 몸의 테두리가 보인다 (이슈 #233).
#[test]
fn a_bird_like_its_background_still_has_an_edge() {
    use crate::testing::color_at;
    use crate::{Birds, Theme, ThemeMode};
    use slint::Global;
    on_ui(|| {
        for (mode, id) in [ThemeMode::Light, ThemeMode::Dark].iter().flat_map(|mode| {
            ["Perch::bird", "Idle::waiting", "Bird::sitting"].map(|id| (*mode, id))
        }) {
            let busy = id == "Perch::bird";
            let w = window();
            let theme = Theme::get(&w);
            theme.set_mode(mode);
            let ground = if busy {
                theme.get_sky()
            } else {
                theme.get_win()
            };
            let line = if busy {
                theme.get_wire()
            } else {
                slint::Color::default()
            };
            let same = crate::birds::picked(jojal_core::Color([
                ground.red(),
                ground.green(),
                ground.blue(),
            ]));
            if busy {
                w.set_call_phase("in-call".into());
                with_peers(&w, |m| m.push(person("가온", same)));
                refresh_connected(&w);
            } else if id == "Bird::sitting" {
                let mut s = crate::testing::state(&crate::testing::key());
                s.friends = vec![crate::friends::tests::friend("가온", true)];
                s.friends[0].color = crate::birds::color_of(same);
                crate::friends::render(&w, &s, &Default::default(), &[]);
            } else {
                // 아무도 없으면 내 새가 기다린다
                Birds::get(&w).set_me(same);
            }
            w.show().unwrap();
            pump();
            let bird = ElementHandle::find_by_element_id(&w, id).next().unwrap();
            let (x, y, width, height) = area(&bird);
            // 정수리 위에서 아래로 내려오며 바탕과 다른 색을 찾는다
            let edge = (0..(height * 0.25) as i32)
                .map(|d| color_at(&w, x + width * 0.55, y + d as f32))
                .map(|(r, g, b)| slint::Color::from_rgb_u8(r, g, b))
                .max_by_key(|c| (i32::from(c.red()) - i32::from(ground.red())).abs())
                .unwrap();
            let far = (i32::from(edge.red()) - i32::from(ground.red())).abs();
            assert!(far > 30, "{mode:?} {id}: {edge:?}");
            if busy {
                let near = (i32::from(edge.red()) - i32::from(line.red())).abs();
                assert!(near < 30, "{mode:?}: 전깃줄과 같은 색 {edge:?}");
            }
            w.hide().unwrap();
        }
    });
}

/// 통화 중에 친구가 색을 바꾸면 줄에 앉은 새와 지난 채팅의 새도 바뀐다 (이슈 #233).
#[test]
fn a_friend_changes_color_during_a_call() {
    use crate::friends::{self, CallView};
    use crate::testing::{key, state};
    on_ui(|| {
        let w = window();
        let mut s = state(&key());
        s.friends = vec![
            crate::friends::tests::friend("가온", true),
            crate::friends::tests::friend("나래", true),
        ];
        friends::render(&w, &s, &CallView::default(), &[]);
        w.set_call_phase("in-call".into());
        upsert_peer(&w, "가온", "", true);
        show_ringing(&w, &["나래".to_owned()]);
        push_chat(&w, "가온", "안녕", false);
        // 나와 친구의 닉네임이 같아도 내 말의 새는 내 새다
        push_chat(&w, "가온", "응", true);
        let red = jojal_core::Color([200, 80, 60]);
        for f in &mut s.friends {
            f.color = Some(red);
        }
        friends::render(&w, &s, &CallView::default(), &[]);
        let want = crate::birds::picked(red);
        assert_eq!(w.get_peers().row_data(0).unwrap().bird, want);
        assert_eq!(w.get_ringing().row_data(0).unwrap().bird, want);
        let chat: Vec<i32> = w.get_chat().iter().map(|l| l.bird).collect();
        assert_eq!(chat, [want, 0]);
        assert!(w.get_peers().row_data(0).unwrap().connected);
    });
}
