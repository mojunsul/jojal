//! 친구 화면을 볼 때와 공유할 화면을 고를 때의 모양 시험 (이슈 #177).

use i_slint_backend_testing::ElementHandle;
use jojal_core::capture::CaptureTarget;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition, Model};

use super::*;
use crate::call::{set_peer_sharing, upsert_peer};
use crate::testing::{color_at, find, find_all, log, on_ui, pump, shows, window};
use crate::{NoticeItem, Theme};

fn in_call() -> AppWindow {
    let w = window();
    w.window().set_size(slint::LogicalSize::new(974.0, 656.0));
    w.set_call_phase("in-call".into());
    upsert_peer(&w, "가온", "", true);
    upsert_peer(&w, "나래", "연결 중", false);
    w.show().unwrap();
    pump();
    w
}

fn watch(w: &AppWindow, on: bool) {
    set_peer_sharing(w, "가온", on);
    w.set_remote_sharer(if on { "가온" } else { "" }.into());
    w.set_remote_sharing(on);
    pump();
}

fn press(w: &AppWindow, key: Key) {
    let text: SharedString = key.into();
    let win = w.window();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

fn left(w: &AppWindow, label: &str) -> f32 {
    find(w, label).absolute_position().x
}

#[test]
fn watching_folds_the_list_and_goes_dark() {
    on_ui(|| {
        let w = in_call();
        let dark = || Theme::get(&w).get_dark();
        assert!(!dark() && w.get_chat_open());
        assert_eq!(find_all(&w, "친구 추가").len(), 1);
        assert!(
            find_all(&w, "친구 목록").is_empty(),
            "평소 통화에는 없는 단추"
        );
        find(&w, "통화하는 사람");

        watch(&w, true);
        assert!(dark(), "친구 화면을 볼 때는 늘 어둡다");
        assert!(find_all(&w, "친구 추가").is_empty(), "목록이 접힌다");
        assert!(find_all(&w, "통화하는 사람").is_empty());
        assert!(!w.get_chat_open());
        // 사람은 위쪽 막대에 작은 새로 있다.
        let head = find(&w, "가온, 화면 공유 중");
        assert!(head.absolute_position().y < 40.0 && head.size().width == 24.0);
        find(&w, "나래, 연결 중");

        find(&w, "친구 목록").invoke_accessible_default_action();
        pump();
        assert_eq!(find_all(&w, "친구 추가").len(), 1);
        assert_eq!(left(&w, "친구 목록"), 301.0);
        find(&w, "친구 목록").invoke_accessible_default_action();
        pump();
        assert!(find_all(&w, "친구 추가").is_empty());

        watch(&w, false);
        assert!(!dark() && w.get_chat_open());
        assert_eq!(find_all(&w, "친구 추가").len(), 1);
        find(&w, "통화하는 사람");
    });
}

#[test]
fn chat_opens_beside_the_screen() {
    on_ui(|| {
        let w = in_call();
        w.set_chat_ready(true);
        watch(&w, true);
        w.set_chat_unread(true);
        pump();
        find(&w, "채팅, 새 말 있음").invoke_accessible_default_action();
        pump();
        assert!(!w.get_chat_unread());
        let field = find(&w, "메시지");
        assert!(field.absolute_position().x > 974.0 - 280.0);
        // 접어 두고 보기 시작했으면 끝나도 접혀 있다.
        watch(&w, false);
        w.set_chat_open(false);
        watch(&w, true);
        watch(&w, false);
        assert!(!w.get_chat_open());
    });
}

#[test]
fn a_call_coming_in_is_noticed_with_the_list_folded() {
    on_ui(|| {
        let w = in_call();
        watch(&w, true);
        find(&w, "친구 목록");
        w.set_notices(ModelRc::new(VecModel::from(vec![NoticeItem::default()])));
        pump();
        find(&w, "친구 목록, 답할 것 있음");
    });
}

#[test]
fn numbers_sit_in_the_top_right_corner() {
    on_ui(|| {
        let w = in_call();
        w.set_share_stats("1660×1080 60fps".into());
        pump();
        assert!(!shows(&w, "1660×1080 60fps"), "아무도 공유하지 않을 때");
        watch(&w, true);
        let corner = || {
            let mut all = ElementHandle::find_by_accessible_label(&w, "1660×1080 60fps");
            let e = all.next().unwrap();
            let (at, size) = (e.absolute_position(), e.size());
            (at.x + size.width, at.y)
        };
        // 글자 옆 여백 8, 구석까지 12
        assert_eq!(corner().0, 974.0 - 20.0);
        assert!(corner().1 > 40.0 && corner().1 < 60.0);
        // 채팅을 펴면 영상 쪽 구석에 있다.
        w.set_chat_open(true);
        pump();
        assert_eq!(corner().0, 974.0 - 280.0 - 20.0);
        w.set_show_share_stats(false);
        pump();
        assert!(!shows(&w, "1660×1080 60fps"));
    });
}

const WHY_NOT: &str = "가온 님이 공유하고 있어요";

/// 이슈 #215의 9, 10, 11: 친구가 공유하는 동안 버튼은 눌리지 않고, 가리키면 누가 공유하는지 보인다.
#[test]
fn the_share_button_says_who_is_sharing() {
    on_ui(|| {
        let w = in_call();
        let (pressed, on_press) = log::<()>();
        w.on_toggle_share(move || on_press(()));
        let click = |x, y| {
            let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                w.window().dispatch_event(event);
            }
            pump();
        };
        // 친구 화면을 볼 때는 목록이 접혀 버튼이 옮겨 간다.
        let center = |label: &str| {
            let button = find(&w, label);
            let (at, size) = (button.absolute_position(), button.size());
            (at.x + size.width / 2.0, at.y + size.height / 2.0)
        };
        let press = |label: &str| {
            let (x, y) = center(label);
            click(x, y);
        };
        press("화면 공유");
        assert_eq!(pressed.borrow().len(), 1);
        assert!(!shows(&w, WHY_NOT));

        watch(&w, true);
        // 화면이 비어 있을 때 그 자리의 색
        let stage = color_at(&w, 400.0, 560.0);
        let label = format!("화면 공유, {WHY_NOT}");
        let blocked = find(&w, &label);
        assert_eq!(blocked.accessible_enabled(), Some(false));
        press(&label);
        blocked.invoke_accessible_default_action();
        assert_eq!(pressed.borrow().len(), 1, "눌리지 않는다");
        assert!(shows(&w, WHY_NOT));
        let words = ElementHandle::find_by_accessible_label(&w, WHY_NOT)
            .next()
            .unwrap();
        let (x, top) = (center(&label).0, blocked.absolute_position().y);
        let (left, width) = (words.absolute_position().x, words.size().width);
        assert!((left + width / 2.0 - x).abs() <= 1.0, "버튼 가운데 위");
        assert!(words.absolute_position().y + words.size().height < top);
        // 친구 화면에 가려지지 않고 그 위에 그려진다.
        assert_ne!(color_at(&w, left - 6.0, top - 26.0), stage);
        // 마우스가 떠나면 사라진다.
        let position = LogicalPosition::new(300.0, 300.0);
        w.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        pump();
        assert!(!shows(&w, WHY_NOT));
        assert_eq!(color_at(&w, left - 6.0, top - 26.0), stage);

        // 끝나면 바로 돌아온다. 내가 공유하는 동안에는 멈출 수 있다.
        watch(&w, false);
        press("화면 공유");
        assert_eq!(pressed.borrow().len(), 2);
        w.set_sharing(true);
        pump();
        find(&w, "공유 멈추기").invoke_accessible_default_action();
        assert_eq!(pressed.borrow().len(), 3);
    });
}

/// 이슈 #215의 6
#[test]
fn the_picker_closes_when_a_friend_starts_first() {
    on_ui(|| {
        let w = in_call();
        w.set_share_picker_open(true);
        pump();
        assert!(shows(&w, "무엇을 공유할까요?"));
        watch(&w, true);
        assert!(!w.get_share_picker_open() && !shows(&w, "무엇을 공유할까요?"));
    });
}

#[test]
fn sharing_my_screen_is_always_said() {
    on_ui(|| {
        let w = in_call();
        assert!(!shows(&w, "내 화면을 공유하고 있어요"));
        w.set_sharing(true);
        w.set_status_text("다솜 님이 나갔어요".into());
        pump();
        assert!(shows(&w, "내 화면을 공유하고 있어요") && shows(&w, "다솜 님이 나갔어요"));
        find(&w, "공유 멈추기");
        watch(&w, true);
        find(&w, "공유 멈추기");
        assert!(shows(&w, "내 화면을 공유하고 있어요"));
    });
}

#[test]
fn picking_what_to_share() {
    on_ui(|| {
        let w = in_call();
        set_targets(
            &w,
            vec![
                ("창: 메모".into(), CaptureTarget::Window(Some(7))),
                ("화면 전체".into(), CaptureTarget::Screen(Some(1))),
            ],
        );
        let rows: Vec<_> = w.get_share_sources().iter().collect();
        assert_eq!((rows[0].name.as_str(), rows[0].screen), ("메모", false));
        assert_eq!((rows[1].name.as_str(), rows[1].screen), ("화면 전체", true));

        let weak = w.as_weak();
        w.on_pick_share_source(move |i| pick_source(&weak.unwrap(), i));
        let (done, on_done) = log::<&str>();
        let on_done = std::rc::Rc::new(on_done);
        let (a, b, c) = (on_done.clone(), on_done.clone(), on_done);
        w.on_start_share(move || a("시작"));
        w.on_cancel_share_picker(move || b("취소"));
        w.on_refresh_share_sources(move || c("다시"));
        w.set_share_picker_open(true);
        pump();
        assert!(shows(&w, "무엇을 공유할까요?"));
        let chosen = |n: &str| find(&w, n).accessible_item_selected() == Some(true);
        assert!(chosen("메모") && !chosen("화면 전체"));
        assert!(!w.get_share_audio(), "창 하나면 소리는 끈 채로");
        // 화살표로 옮기면 소리 기본값도 따라간다.
        press(&w, Key::DownArrow);
        assert!(!chosen("메모") && chosen("화면 전체") && w.get_share_audio());
        press(&w, Key::DownArrow);
        assert_eq!(w.get_share_source_index(), 1, "끝에서 멈춘다");
        press(&w, Key::UpArrow);
        assert!(chosen("메모"));
        find(&w, "화면 전체").invoke_accessible_default_action();
        pump();
        assert!(chosen("화면 전체"));
        press(&w, Key::Return);
        find(&w, "공유 시작").invoke_accessible_default_action();
        press(&w, Key::Escape);
        find(&w, "취소").invoke_accessible_default_action();
        find(&w, "목록 다시 읽기").invoke_accessible_default_action();
        assert_eq!(*done.borrow(), ["시작", "시작", "취소", "취소", "다시"]);
    });
}
