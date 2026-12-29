//! 전체 화면 보기 시험. 번호는 이슈 #208의 완료 조건이다.

use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    Color, ComponentHandle, Global, Image, LogicalPosition, LogicalSize, ModelRc, PhysicalSize,
    Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::*;
use crate::call::{push_chat, set_peer_sharing, upsert_peer};
use crate::testing::{find, find_all, log, on_ui, pump, shows, skip, window};
use crate::{NoticeItem, Theme};

mod motion;
mod volume;

/// 3초 뒤에 내려가기 시작해서 다 내려갈 때까지
const IDLE: Duration = Duration::from_millis(3300);
const NUMBERS: &str = "1920×1080 60fps";
const BAR: [&str; 5] = ["음소거", "화면 공유", "끊기", "채팅", "창으로 보기"];

/// 가온의 화면을 보는 창.
fn watching() -> AppWindow {
    let w = window();
    crate::frame::wire(&w);
    wire(&w);
    w.set_call_phase("in-call".into());
    w.set_chat_ready(true);
    upsert_peer(&w, "가온", "", true);
    w.set_share_stats(NUMBERS.into());
    w.show().unwrap();
    pump();
    set_peer_sharing(&w, "가온", true);
    w.set_remote_frame(picture(1920, 1080));
    w.set_remote_sharing(true);
    pump();
    w
}

/// 전체 화면으로 보는 창. 시험에서는 운영체제 대신 창 크기를 직접 바꾼다.
fn in_full() -> AppWindow {
    let w = watching();
    press_button(&w, "전체 화면");
    w.window().set_size(LogicalSize::new(1920.0, 1080.0));
    pump();
    w
}

fn is_full(w: &AppWindow) -> bool {
    let (view, window) = (w.get_full_view(), w.window().is_fullscreen());
    assert_eq!(view, window, "보기와 창이 따로 논다");
    view
}

fn press_button(w: &AppWindow, label: &str) {
    find(w, label).invoke_accessible_default_action();
    pump();
    if label == "전체 화면" {
        // 버튼 막대가 다 올라올 때까지
        skip(Duration::from_millis(300));
    }
}

fn key(w: &AppWindow, key: impl Into<SharedString>) {
    let text = key.into();
    let win = w.window();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

fn move_to(w: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    pump();
}

fn click(w: &AppWindow, x: f32, y: f32) {
    move_to(w, x, y);
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    pump();
}

fn double_click(w: &AppWindow, x: f32, y: f32) {
    // 앞서 누른 것과 이어지지 않게 한다.
    skip(Duration::from_secs(1));
    click(w, x, y);
    click(w, x, y);
}

/// (왼쪽, 위, 폭, 높이)
fn area(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let (at, size) = (e.absolute_position(), e.size());
    (at.x, at.y, size.width, size.height)
}

fn center(e: &ElementHandle) -> (f32, f32) {
    let (x, y, w, h) = area(e);
    (x + w / 2.0, y + h / 2.0)
}

fn by_id(w: &AppWindow, id: &str) -> ElementHandle {
    let mut all: Vec<_> = ElementHandle::find_by_element_id(w, id).collect();
    assert_eq!(all.len(), 1, "{id}이(가) {}개", all.len());
    all.remove(0)
}

/// 이름이 이렇게 시작하는 버튼 하나.
fn by_label_start(w: &AppWindow, start: &str) -> ElementHandle {
    let all = [start.to_owned(), format!("{start}, 꺼짐")];
    let mut found: Vec<_> = all.iter().flat_map(|l| find_all(w, l)).collect();
    assert_eq!(found.len(), 1, "{start}");
    found.remove(0)
}

/// 창의 한 부분을 그린 그림.
fn pixels(w: &AppWindow, x: f32, y: f32, width: usize, height: usize) -> Vec<Rgba8Pixel> {
    let shot = w.window().take_snapshot().unwrap();
    let rows = shot.as_slice().chunks(shot.width() as usize);
    let rows = rows.skip(y as usize).take(height);
    rows.flat_map(|r| r[x as usize..x as usize + width].to_vec())
        .collect()
}

/// 버튼 막대가 화면에 있는지. 올라오기 시작한 것도 센다.
fn bar_is_up(w: &AppWindow) -> bool {
    (0..5).any(|_| {
        let up = find_all(w, "창으로 보기");
        let up = up.iter().filter(|e| e.computed_opacity() > 0.0).count();
        assert!(up <= 1);
        skip(Duration::from_millis(10));
        up == 1
    })
}

/// 한 칸마다 색이 뒤집히는 그림. 반 픽셀만 밀려도 회색이 된다.
fn picture(width: u32, height: u32) -> Image {
    let mut px = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    for (i, p) in px.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i as u32 % width, i as u32 / width);
        let v = if (x + y) % 2 == 0 { 255 } else { 0 };
        *p = Rgba8Pixel::new(v, v, (x * 7 + y * 13) as u8 | 1, 255);
    }
    Image::from_rgba8(px)
}

fn call(id: &str, name: &str) -> NoticeItem {
    NoticeItem {
        kind: "call".into(),
        id: id.into(),
        name: name.into(),
        bird: 2,
        detail: "전화 왔어요".into(),
    }
}

// ── 들어가고 나오기 ──

/// 1
#[test]
fn the_button_is_there_only_while_watching() {
    on_ui(|| {
        let w = watching();
        let (x, y, width, height) = area(&find(&w, "전체 화면"));
        assert_eq!(x + width, 974.0 - 16.0, "막대 오른쪽 끝");
        assert!(y > 656.0 - 67.0 && y + height < 656.0, "아래 막대 안");
        assert!(!is_full(&w));
        press_button(&w, "전체 화면");
        assert!(is_full(&w));
        assert!(find_all(&w, "전체 화면").is_empty());
        press_button(&w, "창으로 보기");
        assert!(!is_full(&w));

        w.set_remote_sharing(false);
        pump();
        assert!(find_all(&w, "전체 화면").is_empty(), "볼 화면이 없다");
    });
}

/// 1, 3
#[test]
fn double_clicking_the_screen_goes_in_and_out() {
    on_ui(|| {
        let w = watching();
        click(&w, 400.0, 300.0);
        assert!(!is_full(&w), "한 번으로는 그대로");
        double_click(&w, 400.0, 300.0);
        assert!(is_full(&w));
        double_click(&w, 400.0, 300.0);
        assert!(!is_full(&w));
    });
}

/// 2
#[test]
fn only_the_shared_screen_is_left() {
    on_ui(|| {
        let w = watching();
        let around = ["친구 목록", "정보", "창 닫기", "창 키우기"];
        for label in around {
            assert_eq!(find_all(&w, label).len(), 1, "{label}");
        }
        w.set_list_open(true);
        pump();
        assert_eq!(find_all(&w, "친구 추가").len(), 1);
        press_button(&w, "전체 화면");
        w.window().set_size(LogicalSize::new(1920.0, 1080.0));
        skip(IDLE);
        for label in around.into_iter().chain(["친구 추가"]) {
            assert!(find_all(&w, label).is_empty(), "{label}");
        }
        assert!(!shows(&w, "가온 님과 통화 중"));
        let shared = by_id(&w, "AppWindow::shared");
        assert_eq!(area(&shared), (0.0, 0.0, 1920.0, 1080.0));
        // 나오면 펴 두었던 목록이 그대로 있다.
        key(&w, Key::Escape);
        for label in around.into_iter().chain(["친구 추가"]) {
            assert_eq!(find_all(&w, label).len(), 1, "{label}");
        }
    });
}

/// 3
#[test]
fn escape_and_the_system_both_lead_out() {
    on_ui(|| {
        let w = watching();
        key(&w, Key::Escape);
        assert!(!is_full(&w));
        press_button(&w, "전체 화면");
        assert!(is_full(&w));
        key(&w, Key::Escape);
        assert!(!is_full(&w));

        // 채팅을 쓰던 중이어도 나온다.
        press_button(&w, "전체 화면");
        press_button(&w, "채팅");
        key(&w, "가");
        key(&w, Key::Escape);
        assert!(!is_full(&w));

        // 채팅을 열어 쓰다가 접은 뒤에도 나온다 (앞에서 연 채팅이 그대로 있다).
        press_button(&w, "전체 화면");
        for _ in 0..3 {
            press_button(&w, "채팅");
        }
        assert!(find_all(&w, "메시지").is_empty());
        key(&w, Key::Escape);
        assert!(!is_full(&w));

        press_button(&w, "전체 화면");
        w.window().set_fullscreen(false);
        pump();
        assert!(!is_full(&w), "운영체제가 창을 되돌렸다");
        assert_eq!(find_all(&w, "전체 화면").len(), 1);
    });
}

/// 3: Mac의 초록 버튼은 창이 다 줄어든 뒤에야 상태가 바뀌고, 그때는 알림이 오지 않는다.
#[test]
fn a_window_that_shrank_on_its_own_is_noticed() {
    on_ui(|| {
        let w = in_full();
        for still in [Some(true), None] {
            leave_if_shrunk(&w, still);
            pump();
            assert!(is_full(&w), "{still:?}");
        }
        leave_if_shrunk(&w, Some(false));
        pump();
        assert!(!is_full(&w));
    });
}

/// 4
#[test]
fn a_window_that_was_already_full_stays_so() {
    on_ui(|| {
        let w = watching();
        w.window().set_fullscreen(true);
        pump();
        assert!(!w.get_full_view(), "창만 키운 것은 보기를 바꾸지 않는다");
        press_button(&w, "전체 화면");
        assert!(is_full(&w));
        press_button(&w, "창으로 보기");
        assert!(!w.get_full_view() && w.window().is_fullscreen());
        // 다음에 창에서 들어가면 창으로 돌아온다.
        w.window().set_fullscreen(false);
        pump();
        press_button(&w, "전체 화면");
        press_button(&w, "창으로 보기");
        assert!(!is_full(&w));
    });
}

/// 5
#[test]
fn it_ends_with_the_share_or_the_call() {
    on_ui(|| {
        let w = in_full();
        w.set_remote_sharing(false);
        pump();
        assert!(!is_full(&w));
        find(&w, "통화하는 사람");

        w.set_remote_sharing(true);
        pump();
        assert!(!is_full(&w), "다시 공유해도 창에서 시작한다");
        press_button(&w, "전체 화면");
        w.set_remote_sharing(false);
        w.set_call_phase("idle".into());
        pump();
        assert!(!is_full(&w));
        assert_eq!(find_all(&w, "친구 추가").len(), 1);
    });
}

// ── 조작 버튼 ──

/// 6
#[test]
fn the_buttons_are_in_one_row_at_the_bottom() {
    on_ui(|| {
        let w = in_full();
        assert!(bar_is_up(&w), "처음 들어가면 보인다");
        let row = by_id(&w, "FullBar::row");
        let (x, y, width, height) = area(&row);
        assert_eq!(x + width / 2.0, 960.0, "가운데");
        assert_eq!((height, 1080.0 - y - height), (66.0, 52.0));
        let spots: Vec<_> = BAR.iter().map(|l| area(&find(&w, l))).collect();
        for pair in spots.windows(2) {
            assert!(pair[0].0 + pair[0].2 < pair[1].0, "차례와 겹침");
        }
        let last = spots.last().unwrap();
        assert!(spots[0].0 > x && last.0 + last.2 < x + width);

        let (done, on) = log::<&str>();
        let on = std::rc::Rc::new(on);
        let (a, b) = (on.clone(), on);
        w.on_hang_up(move || a("끊기"));
        w.on_toggle_share(move || b("공유"));
        press_button(&w, "음소거");
        assert!(w.get_muted());
        press_button(&w, "음소거 해제");
        press_button(&w, "화면 공유");
        press_button(&w, "끊기");
        assert_eq!(*done.borrow(), ["공유", "끊기"]);
    });
}

/// 7
#[test]
fn the_buttons_come_with_the_mouse_and_leave_when_it_rests() {
    on_ui(|| {
        let w = in_full();
        let hung_up = log::<()>();
        w.on_hang_up(move || hung_up.1(()));
        move_to(&w, 300.0, 300.0);
        let (x, y) = center(&find(&w, "끊기"));
        skip(Duration::from_millis(2500));
        assert!(bar_is_up(&w));
        skip(Duration::from_millis(800));
        assert!(!bar_is_up(&w) && w.get_pointer_hidden());
        // 멈춘 마우스 자리로 오는 신호는 움직인 것이 아니다.
        move_to(&w, 300.0, 300.0);
        assert!(!bar_is_up(&w));
        move_to(&w, 301.0, 300.0);
        assert!(bar_is_up(&w) && !w.get_pointer_hidden());
        skip(IDLE);
        move_to(&w, 301.0, 340.0);
        assert!(bar_is_up(&w), "세로로만 움직여도");

        // 움직이는 동안에는 남아 있고, 버튼 위에서는 멈춰도 남아 있다.
        for i in 0..5 {
            skip(Duration::from_secs(2));
            move_to(&w, 400.0 + i as f32, 300.0);
            assert!(bar_is_up(&w));
        }
        move_to(&w, x, y);
        skip(Duration::from_secs(20));
        assert!(bar_is_up(&w));
        move_to(&w, 400.0, 300.0);
        skip(IDLE);
        assert!(!bar_is_up(&w));

        // 움직이지 않고 눌러도 뜬다.
        let press = |x, y| {
            let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
            w.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            w.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
            pump();
        };
        press(400.0, 300.0);
        assert!(bar_is_up(&w));
        skip(IDLE);

        // 숨은 끊기 자리를 눌러도 끊기지 않는다. 화면이 손가락으로 눌리면 바로 누르는 일이 있다.
        press(x, y);
        assert!(hung_up.0.borrow().is_empty());
        assert!(bar_is_up(&w), "대신 버튼이 뜬다");
    });
}

/// 7
#[test]
fn the_keyboard_finds_the_buttons_too() {
    on_ui(|| {
        let w = in_full();
        skip(IDLE);
        let muted = w.get_muted();
        key(&w, " ");
        key(&w, Key::Return);
        assert!(!bar_is_up(&w) && w.get_muted() == muted && is_full(&w));
        key(&w, Key::Tab);
        assert!(bar_is_up(&w));
        // 탭으로 옮겨 다니는 동안에는 남아 있다.
        for _ in 0..4 {
            skip(Duration::from_secs(2));
            assert!(bar_is_up(&w));
            key(&w, Key::Tab);
        }
        // 버튼에 가 있다가 숨으면, 안 보이는 버튼이 눌리지 않는다.
        skip(IDLE);
        assert!(!bar_is_up(&w));
        key(&w, Key::Return);
        assert!(is_full(&w) && w.get_muted() == muted && !w.get_chat_open());
        key(&w, Key::Escape);
        assert!(!is_full(&w), "Esc는 그래도 듣는다");
    });
}

/// 8
#[test]
fn numbers_come_and_go_with_the_buttons() {
    on_ui(|| {
        let w = in_full();
        assert!(shows(&w, NUMBERS));
        let e = ElementHandle::find_by_accessible_label(&w, NUMBERS).next();
        let (x, y, width, _) = area(&e.unwrap());
        // 글자 옆 여백 8, 구석까지 24
        assert_eq!(x + width, 1920.0 - 32.0);
        assert!(y > 20.0 && y < 40.0);
        skip(IDLE);
        assert!(!shows(&w, NUMBERS));
        move_to(&w, 500.0, 500.0);
        assert!(shows(&w, NUMBERS));
        w.set_show_share_stats(false);
        pump();
        assert!(!shows(&w, NUMBERS));
    });
}

/// 9
#[test]
fn the_buttons_are_readable_over_any_screen() {
    on_ui(|| {
        let w = in_full();
        let t = Theme::get(&w);
        let over = |under: u8| {
            let (c, a) = (t.get_float(), f64::from(t.get_float().alpha()) / 255.0);
            let mix = |v: u8| (f64::from(v) * a + f64::from(under) * (1.0 - a)).round() as u8;
            Color::from_rgb_u8(mix(c.red()), mix(c.green()), mix(c.blue()))
        };
        for under in [0, 128, 255] {
            for (what, ink) in [("글자", t.get_ink()), ("보조 글자", t.get_sub())] {
                let c = crate::look::contrast(ink, over(under));
                assert!(c >= 4.5, "{what}, 아래 화면 밝기 {under}: {c:.2}");
            }
        }
    });
}

/// 10
#[test]
fn my_own_share_is_always_said() {
    on_ui(|| {
        let w = in_full();
        w.set_recv_weak("신호가 약해요".into());
        pump();
        assert!(shows(&w, "신호가 약해요"));
        skip(IDLE);
        assert!(!shows(&w, "신호가 약해요") && !shows(&w, "내 화면을 공유하고 있어요"));
        w.set_sharing(true);
        pump();
        skip(IDLE);
        assert!(!bar_is_up(&w) && shows(&w, "내 화면을 공유하고 있어요"));
        // 누가 나갔는지 같은 말은 잠깐 보인다.
        w.set_status_text("나래 님이 나갔어요".into());
        pump();
        assert!(shows(&w, "나래 님이 나갔어요"));
        skip(Duration::from_secs(7));
        assert!(!shows(&w, "나래 님이 나갔어요"));
    });
}

/// 6, 7: 공유할 화면을 고르는 동안에는 버튼과 커서가 숨지 않고, 닫으면 Esc가 다시 듣는다.
#[test]
fn picking_my_own_screen_works_from_here() {
    on_ui(|| {
        let w = in_full();
        let weak = w.as_weak();
        w.on_toggle_share(move || weak.unwrap().set_share_picker_open(true));
        let weak = w.as_weak();
        w.on_cancel_share_picker(move || weak.unwrap().set_share_picker_open(false));
        press_button(&w, "화면 공유");
        assert!(shows(&w, "무엇을 공유할까요?"));
        skip(Duration::from_secs(20));
        assert!(!w.get_pointer_hidden());
        key(&w, Key::Escape);
        assert!(!shows(&w, "무엇을 공유할까요?") && is_full(&w));
        skip(IDLE);
        assert!(w.get_pointer_hidden());
        key(&w, Key::Escape);
        assert!(!is_full(&w));
    });
}

// ── 채팅과 전화 ──

/// 11
#[test]
fn a_message_shows_for_a_moment() {
    on_ui(|| {
        let w = in_full();
        skip(IDLE);
        push_chat(&w, "나", "내가 한 말", true);
        pump();
        assert!(find_all(&w, "나: 내가 한 말").is_empty());
        push_chat(&w, "가온", "오 통과", false);
        pump();
        let said = find(&w, "가온: 오 통과");
        let (x, y, _, height) = area(&said);
        assert_eq!((x, 1080.0 - y - height), (24.0, 52.0), "왼쪽 아래");
        assert!(!bar_is_up(&w), "버튼까지 띄우지는 않는다");
        skip(Duration::from_secs(3));
        // 새 말은 앞의 말을 밀어내고 다시 5초를 센다.
        push_chat(&w, "가온", "이제 됐다", false);
        pump();
        assert!(find_all(&w, "가온: 오 통과").is_empty());
        skip(Duration::from_secs(4));
        find(&w, "가온: 이제 됐다");
        skip(Duration::from_secs(2));
        assert!(find_all(&w, "가온: 이제 됐다").is_empty());

        move_to(&w, 500.0, 500.0);
        assert!(bar_is_up(&w));
        find(&w, "채팅, 새 말 있음");
        push_chat(&w, "가온", "봐 봐", false);
        pump();
        press_button(&w, "가온: 봐 봐");
        assert!(w.get_chat_open() && !w.get_chat_unread());
        assert!(find_all(&w, "가온: 봐 봐").is_empty(), "채팅에 보인다");
        push_chat(&w, "가온", "열려 있을 때", false);
        pump();
        assert!(find_all(&w, "가온: 열려 있을 때").is_empty());
    });
}

/// 11: 창에서 온 말이 나중에 들어갔을 때 뜨지 않는다.
#[test]
fn old_messages_do_not_pop_up() {
    on_ui(|| {
        let w = watching();
        push_chat(&w, "가온", "창에서 온 말", false);
        pump();
        assert!(find_all(&w, "가온: 창에서 온 말").is_empty());
        press_button(&w, "전체 화면");
        assert!(find_all(&w, "가온: 창에서 온 말").is_empty());
        push_chat(&w, "가온", "전체 화면에서 온 말", false);
        pump();
        press_button(&w, "창으로 보기");
        assert!(find_all(&w, "가온: 전체 화면에서 온 말").is_empty());
        press_button(&w, "전체 화면");
        assert!(find_all(&w, "가온: 전체 화면에서 온 말").is_empty());
    });
}

/// 12
#[test]
fn chat_floats_over_the_screen_and_keeps_what_i_typed() {
    on_ui(|| {
        let w = watching();
        let (sent, on_send) = log::<String>();
        w.on_send_chat(move |t| on_send(t.into()));
        press_button(&w, "채팅");
        find(&w, "메시지").mock_single_click(PointerEventButton::Left);
        for c in ["쓰", "던"] {
            key(&w, c);
        }
        press_button(&w, "전체 화면");
        w.window().set_size(LogicalSize::new(1920.0, 1080.0));
        pump();
        let shared = by_id(&w, "AppWindow::shared");
        assert_eq!(area(&shared), (0.0, 0.0, 1920.0, 1080.0), "줄지 않는다");
        let (x, y, width, height) = area(&find(&w, "메시지"));
        assert!(x > 1920.0 - 24.0 - 320.0 && x + width < 1920.0 - 24.0);
        assert!(y > 1080.0 - 52.0 - 460.0 && y + height < 1080.0 - 52.0);
        let typed = || find(&w, "메시지").accessible_value().unwrap_or_default();
        assert_eq!(typed(), "쓰던");

        // 접었다 열면 바로 쓸 수 있다.
        press_button(&w, "채팅");
        assert!(find_all(&w, "메시지").is_empty());
        press_button(&w, "채팅");
        for c in [" ", "글"] {
            key(&w, c);
        }
        assert_eq!(typed(), "쓰던 글");
        press_button(&w, "창으로 보기");
        assert_eq!(typed(), "쓰던 글");
        find(&w, "메시지").mock_single_click(PointerEventButton::Left);
        key(&w, Key::Return);
        assert_eq!(*sent.borrow(), ["쓰던 글"]);
        assert_eq!(typed(), "");
    });
}

/// 13
#[test]
fn a_call_is_answered_without_leaving() {
    on_ui(|| {
        let w = in_full();
        let (answers, on_answer) = log::<(String, bool)>();
        w.on_answer_call(move |id, yes| on_answer((id.into(), yes)));
        let ring = |calls: Vec<NoticeItem>, watching: bool| {
            w.set_notices(ModelRc::new(VecModel::from(calls)));
            toast::sync_for(&w, watching);
            pump();
        };
        ring(vec![call("1", "나래"), call("2", "다솜")], true);
        assert!(!toast::is_open(), "겹쳐 뜨지 않는다");
        let (x, y, width, _) = area(&find(&w, "나래 전화 받기"));
        assert!(x > 1920.0 - 24.0 - 336.0 && x + width < 1920.0 - 24.0 && y < 24.0 + 62.0);
        assert!(shows(&w, "전화 왔어요"));
        assert!(!shows(&w, NUMBERS), "숫자와 겹치지 않는다");
        skip(IDLE);
        press_button(&w, "다솜 전화 거절");
        press_button(&w, "나래 전화 받기");
        assert_eq!(*answers.borrow(), [("2".into(), false), ("1".into(), true)]);

        // 다른 앱을 보고 있으면 작은 창이 뜬다.
        ring(vec![call("1", "나래")], false);
        assert!(toast::is_open() && find_all(&w, "나래 전화 받기").is_empty());
        ring(vec![call("1", "나래")], true);
        assert!(!toast::is_open() && find_all(&w, "나래 전화 받기").len() == 1);
        // 창으로 나오면 목록에서 받는다. 창에 포커스가 없는 시험이라 작은 창도 뜬다.
        key(&w, Key::Escape);
        assert!(toast::is_open());
        ring(vec![], false);
        assert!(!toast::is_open());
    });
}

/// 13: 친구 요청은 전화가 아니다.
#[test]
fn other_notices_wait_in_the_list() {
    on_ui(|| {
        let w = in_full();
        let request = NoticeItem {
            kind: "request".into(),
            ..call("r", "나은")
        };
        w.set_notices(ModelRc::new(VecModel::from(vec![request])));
        toast::sync_for(&w, true);
        pump();
        assert!(!shows(&w, "나은") && find_all(&w, "나은 전화 받기").is_empty());
    });
}

// ── 선명함과 가벼움 ──

/// 14
#[test]
fn received_pixels_land_on_the_monitor_one_to_one() {
    on_ui(|| {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            // 모니터와 같은 크기, 폭이 모자람(짝수와 홀수), 높이가 모자람(홀수)
            for (iw, ih) in [(1920, 1080), (1660, 1080), (1661, 1080), (1920, 1001)] {
                let w = watching();
                let scale_factor = scale;
                w.window()
                    .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
                w.set_remote_frame(picture(iw, ih));
                press_button(&w, "전체 화면");
                w.window().set_size(PhysicalSize::new(1920, 1080));
                skip(IDLE);
                let shot = w.window().take_snapshot().unwrap();
                assert_eq!((shot.width(), shot.height()), (1920, 1080));
                let want = picture(iw, ih).to_rgba8().unwrap();
                let (left, top) = ((1920 - iw) / 2, (1080 - ih) / 2);
                let row = |b: &SharedPixelBuffer<Rgba8Pixel>, x: u32, y: u32| -> Vec<_> {
                    let at = (y * b.width() + x) as usize;
                    b.as_slice()[at..at + iw as usize].to_vec()
                };
                // 홀수로 남으면 어느 쪽으로든 한 픽셀 치우칠 수 있다.
                let found = [(0, 0), (1, 0), (0, 1)].into_iter().any(|(dx, dy)| {
                    left + dx + iw <= 1920
                        && top + dy + ih <= 1080
                        && (0..ih).all(|y| row(&shot, left + dx, top + dy + y) == row(&want, 0, y))
                });
                assert!(found, "{iw}×{ih}, 배율 {scale}: 픽셀이 섞임");
                w.hide().unwrap();
            }
        }
    });
}

/// 15
#[test]
fn nothing_is_redrawn_once_the_buttons_are_gone() {
    on_ui(|| {
        let w = in_full();
        skip(IDLE);
        let draws = |w: &AppWindow| crate::testing::needs_drawing(w);
        w.window().take_snapshot().unwrap();
        draws(&w);
        for _ in 0..20 {
            skip(Duration::from_millis(500));
            assert!(!draws(&w), "가만히 있는데 다시 그린다");
        }
        move_to(&w, 700.0, 300.0);
        assert!(draws(&w));
    });
}
