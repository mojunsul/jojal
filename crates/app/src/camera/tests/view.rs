//! 얼굴이 어디에 얼마나 크게 나오는지 시험 (이슈 #198). 정한 그림은 디자인의 "가"다.

use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, WindowEvent};
use slint::{LogicalPosition, LogicalSize, SharedString};

use super::*;
use crate::call::with_peers;
use crate::testing::{log, skip};
use crate::NoticeItem;

pub type Area = (f32, f32, f32, f32);

pub const NAMES: [&str; 7] = ["가온", "나래", "다솜", "라온", "마루", "바다", "사랑이네"];

/// 앞의 `faces`명은 얼굴, 뒤의 `birds`명은 새인 통화.
pub fn people(faces: usize, birds: usize) -> AppWindow {
    let w = window();
    w.window().set_size(LogicalSize::new(972.0, 656.0));
    w.set_call_phase("in-call".into());
    w.set_chat_ready(true);
    with_peers(&w, |m| {
        for (i, n) in NAMES.iter().take(faces + birds).enumerate() {
            let on = i < faces;
            m.push(PeerItem {
                name: (*n).into(),
                bird: i as i32 + 1,
                connected: true,
                secure: true,
                camera: on,
                face: if on { i as i32 + 1 } else { 0 },
                ..PeerItem::default()
            });
        }
    });
    w.show().unwrap();
    pump();
    w
}

pub fn mine(w: &AppWindow, on: bool) {
    set_mine(w, on);
    pump();
}

pub fn watch(w: &AppWindow) {
    set_peer_sharing(w, "가온", true);
    w.set_remote_sharer("가온".into());
    w.set_remote_sharing(true);
    pump();
}

/// 친구 화면을 보는 동안 내 공유 버튼은 막혀 있다.
const SHARE: &str = "화면 공유, 가온 님이 공유하고 있어요";

pub fn area(e: &ElementHandle) -> Area {
    let (at, size) = (e.absolute_position(), e.size());
    (at.x, at.y, size.width, size.height)
}

fn right(a: Area) -> f32 {
    a.0 + a.2
}

fn bottom(a: Area) -> f32 {
    a.1 + a.3
}

pub fn apart(a: Area, b: Area) -> bool {
    let e = 0.01;
    right(a) <= b.0 + e || right(b) <= a.0 + e || bottom(a) <= b.1 + e || bottom(b) <= a.1 + e
}

pub fn inside(a: Area, room: Area) -> bool {
    let e = 0.01;
    a.0 >= room.0 - e
        && a.1 >= room.1 - e
        && right(a) <= right(room) + e
        && bottom(a) <= bottom(room) + e
}

fn all_apart(all: &[Area]) -> bool {
    (0..all.len()).all(|i| (0..i).all(|j| apart(all[i], all[j])))
}

/// 보이는 얼굴들. 나는 "나"로 끝에 있다.
pub fn tiles(w: &AppWindow) -> Vec<Area> {
    let found = ElementHandle::find_by_element_type_name(w, "FaceTile");
    found
        .filter(|e| e.computed_opacity() > 0.0 && e.size().width > 0.0)
        .map(|e| area(&e))
        .collect()
}

pub fn tile(w: &AppWindow, name: &str) -> Area {
    let labels = [
        format!("{name}, 카메라 켬"),
        format!("{name}, 화면 공유 중, 카메라 켬"),
    ];
    let mut found: Vec<_> = labels.iter().flat_map(|l| find_all(w, l)).collect();
    assert_eq!(found.len(), 1, "{name}");
    area(&found.remove(0))
}

pub fn no_tiles(w: &AppWindow) -> bool {
    !NAMES.iter().chain(&["나"]).any(|n| {
        shows(w, &format!("{n}, 카메라 켬")) || shows(w, &format!("{n}, 화면 공유 중, 카메라 켬"))
    })
}

fn birds(w: &AppWindow) -> Vec<Area> {
    ElementHandle::find_by_element_id(w, "Perch::bird")
        .map(|e| area(&e))
        .collect()
}

fn wire(w: &AppWindow) -> Area {
    area(&find(w, "통화하는 사람"))
}

fn chat(w: &AppWindow) -> Area {
    let mut found: Vec<_> = ElementHandle::find_by_element_type_name(w, "ChatPanel").collect();
    assert_eq!(found.len(), 1);
    area(&found.remove(0))
}

fn press(w: &AppWindow, key: impl Into<SharedString>) {
    let text = key.into();
    let win = w.window();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

pub fn button(w: &AppWindow, label: &str) {
    find(w, label).invoke_accessible_default_action();
    pump();
}

#[test]
fn a_call_without_cameras_looks_as_before() {
    on_ui(|| {
        let w = people(0, 3);
        let line = wire(&w);
        assert_eq!(line.3, 236.0);
        assert_eq!((line.0, right(line)), (293.0, 972.0));
        assert_eq!(chat(&w).0, line.0, "채팅은 아래에 있다");
        assert_eq!(birds(&w).len(), 3);
        assert!(tiles(&w).is_empty() && no_tiles(&w));
    });
}

#[test]
fn faces_share_the_room_evenly() {
    on_ui(|| {
        for n in 1..=7 {
            for size in [(972.0, 656.0), (760.0, 560.0), (1920.0, 1040.0)] {
                let w = people(n, 0);
                w.window().set_size(LogicalSize::new(size.0, size.1));
                pump();
                let talk = chat(&w);
                assert_eq!(talk.2, 280.0, "채팅은 옆으로 간다");
                let all = tiles(&w);
                assert_eq!(all.len(), n);
                let room = (293.0, talk.1, talk.0 - 293.0, talk.3);
                for t in &all {
                    assert!(inside(*t, room), "{n}명 {size:?}: {t:?}이(가) {room:?} 밖");
                    let ratio = t.2 / t.3;
                    assert!(
                        (1.32..=1.79).contains(&ratio),
                        "{n}명 {size:?}: 비율 {ratio}"
                    );
                    assert!((t.2 - all[0].2).abs() < 0.1 && (t.3 - all[0].3).abs() < 0.1);
                }
                assert!(all_apart(&all), "{n}명 {size:?}");
                assert!(birds(&w).is_empty());
                // 크게: 어느 줄 수로 놓아도 이보다 커지지 않는다
                let (rw, rh) = (room.2 - 28.0, talk.3 - 28.0);
                let best = (1..=n).map(|k| {
                    let rows = n.div_ceil(k) as f32;
                    let k = k as f32;
                    let high = (rh - 8.0 * (rows - 1.0)) / rows;
                    let wide = ((rw - 8.0 * (k - 1.0)) / k).min(high * 16.0 / 9.0);
                    wide * high.min(wide * 0.75)
                });
                let best = best.fold(0.0, f32::max);
                assert!(
                    all[0].2 * all[0].3 >= best * 0.98,
                    "{n}명 {size:?}: {:?} {best}",
                    all[0]
                );
                assert!((w.get_face_drawn() - all[0].3).abs() < 0.5);
                w.hide().unwrap();
            }
        }
    });
}

#[test]
fn birds_stay_on_a_low_wire_below_the_faces() {
    on_ui(|| {
        for (f, b) in [(1, 1), (2, 3), (3, 4), (6, 1)] {
            let w = people(f, b);
            let (line, all, birds) = (wire(&w), tiles(&w), birds(&w));
            assert_eq!((all.len(), birds.len()), (f, b));
            assert_eq!(line.3, 148.0);
            for bird in &birds {
                assert!(inside(*bird, line), "{f}+{b}: 새가 줄 밖");
                assert!(bird.2 <= 82.0);
                for t in &all {
                    assert!(apart(*bird, *t), "{f}+{b}: 새와 얼굴이 겹침");
                }
            }
            // 내 얼굴은 줄 오른쪽 끝에 작게 있고, 새들이 비켜 앉는다
            mine(&w, true);
            let me = tile(&w, "나");
            assert_eq!(me.2, 176.0);
            assert!(inside(me, line));
            for other in crate::camera::tests::view::birds(&w)
                .iter()
                .chain(&tiles(&w)[..f])
            {
                assert!(
                    apart(me, *other),
                    "{f}+{b}: 내 얼굴 {me:?}과 {other:?} 겹침"
                );
            }
            w.hide().unwrap();
        }
    });
}

#[test]
fn my_picture_sits_in_the_corner_of_a_friend() {
    on_ui(|| {
        let w = people(1, 0);
        let alone = tile(&w, "가온");
        mine(&w, true);
        assert_eq!(tile(&w, "가온"), alone, "친구 얼굴은 줄지 않는다");
        let me = tile(&w, "나");
        assert_eq!((me.2, me.3), (168.0, 94.5));
        assert!(right(me) <= chat(&w).0 && bottom(me) <= bottom(chat(&w)));
        // 친구가 모두 새여도 채팅은 옆에 있고, 내 얼굴은 새와 겹치지 않는다
        let w = people(0, 5);
        mine(&w, true);
        assert_eq!(chat(&w).2, 280.0);
        let me = tile(&w, "나");
        assert!(birds(&w).iter().all(|b| apart(*b, me)));
        // 끄면 처음 모습으로 돌아간다
        mine(&w, false);
        assert_eq!(wire(&w).3, 236.0);
    });
}

#[test]
fn faces_stand_beside_a_watched_screen() {
    on_ui(|| {
        let w = people(2, 2);
        mine(&w, true);
        watch(&w);
        assert!(!w.get_chat_open());
        let all = tiles(&w);
        assert_eq!(all.len(), 3, "나도 나란히 있다");
        assert!(all_apart(&all));
        let left = all.iter().map(|t| t.0).fold(f32::MAX, f32::min);
        let column = 972.0 - left;
        assert!((164.0..=260.0).contains(&column), "{column}");
        assert!(all.iter().all(|t| (t.2 / t.3 - 16.0 / 9.0).abs() < 0.02));
        // 위쪽 막대에는 얼굴이 안 보이는 사람만 남는다
        assert!(shows(&w, "다솜") && find_all(&w, "가온, 화면 공유 중").is_empty());

        button(&w, "얼굴 숨기기");
        assert!(no_tiles(&w));
        assert_eq!(w.get_face_drawn(), 0.0, "보지 않으면 받지 않는다");
        assert_eq!(find_all(&w, "가온, 화면 공유 중").len(), 1);
        button(&w, "얼굴 보기");
        assert_eq!(tiles(&w).len(), 3);
        assert!(w.get_face_drawn() > 80.0);

        // 채팅을 펴면 얼굴은 그 위에 두 칸씩
        button(&w, "채팅");
        let (talk, all) = (chat(&w), tiles(&w));
        assert_eq!(talk.2, 280.0);
        assert!(all_apart(&all) && all.iter().all(|t| bottom(*t) <= talk.1 && t.0 >= talk.0));
        assert_eq!(all[0].1, all[1].1);
        assert!(all[2].1 > all[0].1);
        assert!(talk.3 > 300.0);
    });
}

#[test]
fn faces_float_over_the_full_view() {
    on_ui(|| {
        for (size, n) in [
            ((1920.0, 1080.0), 7),
            ((1280.0, 720.0), 7),
            ((1470.0, 956.0), 2),
        ] {
            let w = people(n, 7 - n);
            crate::full_view::wire(&w);
            mine(&w, true);
            w.set_share_stats("1920×1080 60fps".into());
            watch(&w);
            button(&w, "전체 화면");
            w.window().set_size(LogicalSize::new(size.0, size.1));
            pump();
            let position = LogicalPosition::new(300.0, 300.0);
            w.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            // 막대가 다 올라올 때까지
            skip(std::time::Duration::from_millis(400));
            let all = tiles(&w);
            assert_eq!(all.len(), n + 1);
            assert!(all_apart(&all));
            let room = (size.0 - 24.0 - 208.0, 24.0, 208.0, size.1 - 24.0);
            assert!(all.iter().all(|t| inside(*t, room)), "{size:?} {all:?}");
            let bar = area(&find(&w, "음소거"));
            let numbers = ElementHandle::find_by_element_type_name(&w, "Numbers").map(|e| area(&e));
            let over: Vec<_> = numbers
                .chain([bar, area(&find(&w, "창으로 보기"))])
                .collect();
            assert!(over.len() == 3);
            for t in &all {
                assert!(
                    over.iter().all(|o| apart(*o, *t)),
                    "{size:?} {t:?} {over:?}"
                );
            }
            // 전화가 와도 겹치지 않는다
            let ring = |calls: Vec<NoticeItem>| {
                w.set_notices(ModelRc::new(VecModel::from(calls)));
                crate::toast::sync_for(&w, true);
                pump();
            };
            ring(vec![NoticeItem {
                kind: "call".into(),
                id: "1".into(),
                name: "바람".into(),
                bird: 2,
                detail: "전화 왔어요".into(),
            }]);
            let card = area(&find(&w, "바람 전화 받기"));
            assert!(tiles(&w).iter().all(|t| apart(card, *t)));
            ring(vec![]);
            // 채팅을 펴면 그 위에서 끝난다
            button(&w, "채팅");
            let talk = chat(&w);
            assert!(tiles(&w).iter().all(|t| apart(talk, *t)), "{size:?}");
            button(&w, "채팅");
            button(&w, "얼굴 숨기기");
            assert!(no_tiles(&w));
            assert_eq!(w.get_face_drawn(), 0.0);
            w.hide().unwrap();
        }
    });
}

#[test]
fn the_bar_fits_with_every_button() {
    on_ui(|| {
        for wide in [760.0, 972.0, 1100.0] {
            for open in [false, true] {
                let w = people(1, 1);
                w.window().set_size(LogicalSize::new(wide, 560.0));
                watch(&w);
                w.set_share_has_sound(true);
                if open {
                    button(&w, "친구 목록");
                }
                pump();
                let labels = [
                    "음소거",
                    "카메라",
                    SHARE,
                    "끊기",
                    "공유 소리",
                    "얼굴 숨기기",
                    "전체 화면",
                ];
                let all: Vec<_> = labels.iter().map(|l| area(&find(&w, l))).collect();
                assert!(all_apart(&all), "{wide} {open}: {all:?}");
                let from = if open { 293.0 } else { 0.0 };
                assert!(all.iter().all(|b| b.0 >= from && right(*b) <= wide));
                w.hide().unwrap();
            }
        }
        // 카메라를 켠 사람이 없으면 단추도 없다
        let w = people(0, 2);
        watch(&w);
        assert!(find_all(&w, "얼굴 숨기기").is_empty());
        let w = people(2, 0);
        assert!(
            find_all(&w, "얼굴 숨기기").is_empty(),
            "화면을 볼 때만 있다"
        );
    });
}

#[test]
fn a_face_has_the_same_menu_as_a_bird() {
    on_ui(|| {
        let w = people(2, 1);
        let (seen, note) = log::<String>();
        let kicked = std::rc::Rc::new(note);
        let blocked = kicked.clone();
        w.on_kick_peer(move |p| kicked(format!("내보냄 {p}")));
        w.on_block_peer(move |p| blocked(format!("차단 {p}")));
        // 가리키면 메뉴 단추가 보인다
        let more = || find(&w, "나래 메뉴");
        assert_eq!(more().computed_opacity(), 0.0);
        let t = tile(&w, "나래");
        let position = LogicalPosition::new(t.0 + 40.0, t.1 + 60.0);
        w.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        pump();
        assert!(more().computed_opacity() > 0.9);
        assert!(inside(area(&more()), t));
        // 고른 뒤에는 한 번 더 묻는다
        let last_item = || {
            button(&w, "나래 메뉴");
            for k in [Key::DownArrow, Key::DownArrow, Key::Return] {
                press(&w, k);
            }
        };
        last_item();
        assert!(shows(&w, "나래 님을 차단할까요?"));
        button(&w, "취소");
        assert!(seen.borrow().is_empty() && !shows(&w, "나래 님을 차단할까요?"));
        last_item();
        button(&w, "차단");
        w.set_is_host(true);
        pump();
        last_item();
        assert!(shows(&w, "나래 님을 통화에서 내보낼까요?"));
        button(&w, "내보내기");
        assert_eq!(*seen.borrow(), ["차단 나래", "내보냄 나래"]);
        mine(&w, true);
        assert!(find_all(&w, "나 메뉴").is_empty());
    });
}

#[test]
fn the_sheet_follows_the_keyboard() {
    on_ui(|| {
        let w = people(0, 1);
        let (seen, note) = log::<&str>();
        let note = std::rc::Rc::new(note);
        let n = note.clone();
        w.on_start_camera(move || n("켜기"));
        let n = note.clone();
        w.on_cancel_camera(move || n("취소"));
        w.on_allow_camera(move || note("설정"));
        w.set_camera_sheet_open(true);
        pump();
        press(&w, Key::Return);
        assert!(seen.borrow().is_empty(), "아직 내 모습이 없다");
        w.set_camera_ready(true);
        press(&w, Key::Return);
        press(&w, Key::Escape);
        assert_eq!(*seen.borrow(), ["켜기", "취소"]);
        w.set_camera_ready(false);
        w.set_camera_problem("카메라를 쓸 수 없어요".into());
        w.set_camera_can_allow(true);
        pump();
        button(&w, "설정 열기");
        assert_eq!(seen.borrow().last(), Some(&"설정"));
        // 낮은 창에서도 단추까지 보인다
        w.window().set_size(LogicalSize::new(760.0, 420.0));
        pump();
        let all = ["취소", "카메라 켜기", "설정 열기"].map(|l| area(&find(&w, l)));
        assert!(all_apart(&all) && all.iter().all(|a| inside(*a, (0.0, 0.0, 760.0, 420.0))));
    });
}
