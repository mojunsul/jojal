//! 전체 화면의 버튼 막대가 올라오고 내려가는 시험. 번호는 이슈 #214의 완료 조건이다.

use super::*;

const STEP: Duration = Duration::from_millis(10);
/// 다 올라왔을 때 막대의 위쪽: 높이 66, 아래 여백 52
const UP: f32 = 1080.0 - 66.0 - 52.0;

/// 시간이 시험에서 돌린 만큼만 가게 하고 본다.
fn on_still(test: impl FnOnce() + Send + 'static) {
    on_ui(|| {
        let _clock = crate::testing::stop_clock();
        test();
    });
}

/// 지금 막대의 위쪽. 막대가 없거나 화면 밖이면 `None`.
fn top(w: &AppWindow) -> Option<f32> {
    let row = ElementHandle::find_by_element_id(w, "FullBar::row").next()?;
    Some(row.absolute_position().y)
}

/// 이만큼 지나는 동안 화면 안에서 본 막대의 위쪽들.
fn watch(w: &AppWindow, time: Duration) -> Vec<f32> {
    let mut seen = Vec::new();
    for _ in 0..time.as_millis() / STEP.as_millis() {
        seen.extend(top(w));
        skip(STEP);
    }
    seen
}

/// 창에서 들어간다. 막대가 올라오기를 기다리지 않는다.
fn enter(w: &AppWindow) {
    find(w, "전체 화면").invoke_accessible_default_action();
    pump();
}

fn only_goes(up: bool, seen: &[f32]) {
    let ok = |p: &[f32]| if up { p[1] <= p[0] } else { p[1] >= p[0] };
    assert!(seen.windows(2).all(ok), "되돌아갔다: {seen:?}");
    let steps = seen.windows(2).map(|p| (p[1] - p[0]).abs());
    assert!(steps.fold(0.0, f32::max) < 70.0, "튀었다: {seen:?}");
}

/// 막대가 내려가기 시작할 때까지 기다린다.
fn until_sinking(w: &AppWindow) -> f32 {
    skip(Duration::from_millis(1500));
    assert_eq!(top(w), Some(UP));
    for _ in 0..200 {
        let y = top(w).expect("내려가는 것이 안 보이고 없어졌다");
        if y > UP + 20.0 {
            return y;
        }
        skip(STEP);
    }
    panic!("내려가지 않는다");
}

/// 마우스를 움직이지 않고 누른다.
fn press(w: &AppWindow, (x, y): (f32, f32)) {
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    pump();
}

/// 1
#[test]
fn it_rises_from_below_the_screen() {
    on_still(|| {
        let w = watching();
        enter(&w);
        w.window().set_size(LogicalSize::new(1920.0, 1080.0));
        pump();
        for (i, what) in ["들어갈 때", "마우스를 움직일 때"].iter().enumerate() {
            let seen = watch(&w, Duration::from_millis(300));
            assert!(seen[0] > 1030.0, "{what} 화면 밑에서 시작한다: {seen:?}");
            only_goes(true, &seen);
            assert!(seen[5] > UP, "{what} 50ms 만에 다 올라왔다");
            assert_eq!(top(&w), Some(UP), "{what} 제자리에 선다");
            skip(IDLE);
            assert_eq!(top(&w), None);
            move_to(&w, 400.0 + i as f32, 300.0);
        }
    });
}

/// 2
#[test]
fn it_sinks_out_of_the_screen() {
    on_still(|| {
        let w = in_full();
        move_to(&w, 960.0, 500.0);
        skip(Duration::from_millis(2900));
        let seen = watch(&w, Duration::from_millis(500));
        only_goes(false, &seen);
        assert_eq!(seen[0], UP, "3초가 되기 전에는 그대로");
        let moving = seen.iter().filter(|y| **y > UP).count();
        assert!((8..=20).contains(&moving), "0.18초쯤 움직인다: {seen:?}");
        assert!(*seen.last().unwrap() > 1060.0, "다 나가기 전에 없어졌다");
        assert_eq!(top(&w), None);
    });
}

/// 3
#[test]
fn a_move_on_the_way_down_brings_it_back() {
    on_still(|| {
        let w = in_full();
        move_to(&w, 960.0, 500.0);
        let from = until_sinking(&w);
        assert!(w.get_pointer_hidden());
        move_to(&w, 961.0, 500.0);
        assert!(!w.get_pointer_hidden());
        let seen = watch(&w, Duration::from_millis(300));
        assert!((seen[0] - from).abs() < 25.0, "{from}에서 뛰었다: {seen:?}");
        only_goes(true, &seen);
        assert_eq!(top(&w), Some(UP));
        // 다시 3초를 센다.
        until_sinking(&w);
    });
}

/// 3
#[test]
fn moving_on_does_not_hold_it_back() {
    on_still(|| {
        let w = in_full();
        skip(IDLE);
        assert_eq!(top(&w), None);
        let mut seen = Vec::new();
        for i in 0..30 {
            move_to(&w, 500.0 + i as f32, 300.0);
            seen.extend(top(&w));
            skip(STEP);
        }
        only_goes(true, &seen);
        assert_eq!(top(&w), Some(UP), "움직이는 동안에도 0.3초면 다 올라온다");
    });
}

/// 4
#[test]
fn a_sinking_button_does_not_listen() {
    on_still(|| {
        let w = in_full();
        let (calls, on) = log::<&str>();
        w.on_hang_up(move || on("끊기"));
        move_to(&w, 960.0, 500.0);
        until_sinking(&w);
        press(&w, center(&find(&w, "끊기")));
        assert!(calls.borrow().is_empty(), "사라지는 버튼이 눌렸다");
        skip(Duration::from_millis(300));
        assert_eq!(top(&w), Some(UP), "대신 다시 올라온다");
        press(&w, center(&find(&w, "끊기")));
        assert_eq!(*calls.borrow(), ["끊기"], "올라온 버튼은 눌린다");
    });
}

/// 4
#[test]
fn the_keyboard_leaves_a_sinking_button() {
    on_still(|| {
        let w = in_full();
        key(&w, Key::Tab);
        let muted = w.get_muted();
        until_sinking(&w);
        key(&w, Key::Return);
        key(&w, " ");
        assert!(w.get_muted() == muted && is_full(&w) && !w.get_chat_open());
        key(&w, Key::Tab);
        skip(Duration::from_millis(300));
        assert_eq!(top(&w), Some(UP), "탭을 누르면 다시 올라온다");
        assert_eq!(w.get_muted(), muted);
    });
}

/// 5
#[test]
fn it_stays_when_it_rose_under_the_mouse() {
    on_still(|| {
        let w = in_full();
        let at = center(&find(&w, "끊기"));
        move_to(&w, 960.0, 500.0);
        skip(IDLE);
        assert_eq!(top(&w), None);
        move_to(&w, at.0, at.1);
        skip(Duration::from_secs(10));
        assert_eq!(top(&w), Some(UP), "마우스가 버튼 위에 있다");
        move_to(&w, 960.0, 500.0);
        skip(IDLE);
        assert_eq!(top(&w), None);
    });
}

/// 6
#[test]
fn nothing_is_redrawn_once_it_stands() {
    on_still(|| {
        let w = in_full();
        w.window().take_snapshot().unwrap();
        crate::testing::needs_drawing(&w);
        for _ in 0..4 {
            skip(Duration::from_millis(100));
            assert!(!crate::testing::needs_drawing(&w), "다 올라왔는데 그린다");
        }
        until_sinking(&w);
        assert!(
            crate::testing::needs_drawing(&w),
            "움직이는 동안에는 그린다"
        );
    });
}

/// 7
#[test]
fn it_is_gone_at_once_in_a_window() {
    on_still(|| {
        let w = in_full();
        key(&w, Key::Escape);
        assert_eq!(top(&w), None);
        for wait in [0, 60, 1000] {
            skip(Duration::from_millis(wait));
            enter(&w);
            let seen = watch(&w, Duration::from_millis(300));
            assert!(seen[0] > 1030.0, "{wait}ms 뒤에도 밑에서: {seen:?}");
            assert_eq!(top(&w), Some(UP));
            key(&w, Key::Escape);
            assert_eq!(top(&w), None);
        }
    });
}
