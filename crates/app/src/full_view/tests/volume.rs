//! 공유 소리 크기 시험. 번호는 이슈 #209의 완료 조건이다.

use i_slint_backend_testing::AccessibleRole;

use super::*;

const BUTTON: &str = "공유 소리";
const SLIDER: &str = "공유 소리 크기";

/// 가온의 화면을 소리와 함께 보는 창.
fn hearing() -> AppWindow {
    let w = watching();
    w.set_share_has_sound(true);
    pump();
    w
}

fn hearing_in_full() -> AppWindow {
    let w = in_full();
    w.set_share_has_sound(true);
    pump();
    w
}

/// 막대를 연 창과, 정한 크기를 차례로 적는 곳.
fn opened(w: AppWindow) -> (AppWindow, std::rc::Rc<std::cell::RefCell<Vec<i32>>>) {
    let (picked, on_pick) = log::<i32>();
    w.on_set_share_volume(on_pick);
    press_button(&w, BUTTON);
    assert!(is_open(&w));
    (w, picked)
}

fn is_open(w: &AppWindow) -> bool {
    let n = find_all(w, SLIDER).len();
    assert!(n <= 1);
    n == 1
}

/// 막대 위에서 `volume`%인 곳
fn spot(w: &AppWindow, volume: f32) -> (f32, f32) {
    let (x, y, width, height) = area(&find(w, SLIDER));
    // 손잡이가 14라서 양 끝 7씩은 못 간다.
    (x + 7.0 + (width - 14.0) * volume / 200.0, y + height / 2.0)
}

fn press_at(w: &AppWindow, (x, y): (f32, f32)) {
    move_to(w, x, y);
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    pump();
}

fn let_go(w: &AppWindow, (x, y): (f32, f32)) {
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    pump();
}

fn wheel(w: &AppWindow, (x, y): (f32, f32), delta_y: f32) {
    let position = LogicalPosition::new(x, y);
    w.window().dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.0,
        delta_y,
    });
    pump();
}

/// 4
#[test]
fn the_button_is_there_only_when_sound_comes_along() {
    on_ui(|| {
        let w = watching();
        assert!(find_all(&w, BUTTON).is_empty(), "소리 없는 공유");
        w.set_share_has_sound(true);
        pump();
        let (sound, full) = (area(&find(&w, BUTTON)), area(&find(&w, "전체 화면")));
        assert_eq!(sound.0 + sound.2 + 4.0, full.0, "전체 화면 바로 왼쪽");
        assert_eq!(sound.1, full.1);

        // 막대를 연 채로 소리가 멈추면 함께 사라지고, 다시 와도 닫혀 있다.
        press_button(&w, BUTTON);
        assert!(is_open(&w));
        w.set_share_has_sound(false);
        pump();
        assert!(find_all(&w, BUTTON).is_empty() && !is_open(&w));
        w.set_share_has_sound(true);
        pump();
        assert!(find_all(&w, BUTTON).len() == 1 && !is_open(&w));

        press_button(&w, BUTTON);
        w.set_remote_sharing(false);
        pump();
        assert!(
            find_all(&w, BUTTON).is_empty() && !is_open(&w),
            "볼 화면이 없다"
        );
        w.set_remote_sharing(true);
        pump();
        assert!(!is_open(&w));
    });
}

/// 4
#[test]
fn it_is_in_the_row_of_the_full_view_too() {
    on_ui(|| {
        let w = hearing_in_full();
        let spots = ["끊기", BUTTON, "채팅", "창으로 보기"].map(|l| area(&find(&w, l)));
        for pair in spots.windows(2) {
            assert!(pair[0].0 + pair[0].2 < pair[1].0, "차례와 겹침");
        }
        let row = area(&by_id(&w, "FullBar::row"));
        assert_eq!(row.0 + row.2 / 2.0, 960.0, "여전히 가운데");
        w.set_share_has_sound(false);
        pump();
        assert!(find_all(&w, BUTTON).is_empty());
    });
}

/// 5
#[test]
fn it_opens_above_the_button_and_closes_easily() {
    on_ui(|| {
        for w in [hearing(), hearing_in_full()] {
            let full = is_full(&w);
            let button = area(&find(&w, BUTTON));
            press_button(&w, BUTTON);
            let slider = area(&find(&w, SLIDER));
            assert!(slider.1 + slider.3 < button.1, "버튼 위");
            let middle = button.0 + button.2 / 2.0;
            assert!(slider.0 < middle && middle < slider.0 + slider.2);
            assert!(shows(&w, "100%"));

            press_button(&w, BUTTON);
            assert!(!is_open(&w), "다시 누르기");
            press_button(&w, BUTTON);
            click(&w, 300.0, 300.0);
            assert!(!is_open(&w), "화면 누르기");
            press_button(&w, BUTTON);
            key(&w, Key::Escape);
            assert!(!is_open(&w), "Esc");
            assert_eq!(is_full(&w), full, "Esc는 막대부터 닫는다");
            // 막대를 닫은 Esc 다음의 Esc는 전처럼 전체 화면에서 나온다.
            key(&w, Key::Escape);
            assert!(!is_full(&w));
        }
    });
}

/// 5
#[test]
fn touching_the_panel_does_not_reach_the_screen_below() {
    on_ui(|| {
        for (w, full) in [(hearing(), false), (hearing_in_full(), true)] {
            let (w, _) = opened(w);
            let (x, y, _, height) = area(&find(&w, SLIDER));
            // 스피커와 막대 사이의 빈 곳
            double_click(&w, x - 4.0, y + height / 2.0);
            assert_eq!((is_open(&w), is_full(&w)), (true, full), "빈 곳");
            let (x, y) = spot(&w, 150.0);
            double_click(&w, x, y);
            assert_eq!((is_open(&w), is_full(&w)), (true, full), "막대");
        }
    });
}

/// 6
#[test]
fn it_follows_the_mouse() {
    on_ui(|| {
        for w in [hearing(), hearing_in_full()] {
            let (w, picked) = opened(w);
            for volume in [50, 170, 30] {
                let (x, y) = spot(&w, volume as f32);
                click(&w, x, y);
                assert_eq!(w.get_share_volume(), volume);
                assert!(shows(&w, &format!("{volume}%")));
            }
            assert_eq!(*picked.borrow(), [50, 170, 30], "바뀔 때 한 번씩만 알린다");
            picked.borrow_mut().clear();

            // 끄는 동안 바로바로 바뀐다. 100% 가까이에서는 100%에 붙는다.
            press_at(&w, spot(&w, 30.0));
            for (to, got) in [(60, 60), (95, 95), (97, 100), (104, 100), (106, 106)] {
                let (x, y) = spot(&w, to as f32);
                move_to(&w, x, y);
                assert_eq!(w.get_share_volume(), got, "{to}%");
            }
            // 막대 밖으로 나가도 끝에서 멈추고, 놓을 때까지 따라온다.
            let (x, y) = spot(&w, 200.0);
            move_to(&w, x + 90.0, y - 200.0);
            assert_eq!(w.get_share_volume(), 200);
            let (x, y) = spot(&w, 0.0);
            move_to(&w, x - 90.0, y - 200.0);
            assert_eq!(w.get_share_volume(), 0);
            let at = spot(&w, 140.0);
            move_to(&w, at.0, at.1);
            let_go(&w, at);
            assert_eq!(*picked.borrow(), [60, 95, 100, 106, 200, 0, 140]);
            let (x, y) = spot(&w, 60.0);
            move_to(&w, x, y);
            assert_eq!(w.get_share_volume(), 140, "놓은 뒤에는 그대로");
        }
    });
}

/// 6
#[test]
fn it_follows_the_wheel_and_the_keys() {
    on_ui(|| {
        for w in [hearing(), hearing_in_full()] {
            let (w, picked) = opened(w);
            let at = spot(&w, 20.0);
            move_to(&w, at.0, at.1);
            // 마우스 휠 한 칸은 60
            wheel(&w, at, 60.0);
            wheel(&w, at, -120.0);
            assert_eq!(*picked.borrow(), [105, 95]);
            // 터치패드는 조금씩 여러 번 온다.
            for _ in 0..6 {
                wheel(&w, at, 20.0);
            }
            assert_eq!(*picked.borrow(), [105, 95, 100, 105]);
            // 스피커 위에서 굴려도 된다.
            let speaker = center(&find(&w, "공유 소리 끄기"));
            wheel(&w, speaker, -60.0);
            assert_eq!(w.get_share_volume(), 100);

            picked.borrow_mut().clear();
            key(&w, Key::RightArrow);
            key(&w, Key::UpArrow);
            key(&w, Key::LeftArrow);
            key(&w, Key::DownArrow);
            key(&w, Key::End);
            key(&w, Key::RightArrow);
            key(&w, Key::Home);
            key(&w, Key::LeftArrow);
            assert_eq!(*picked.borrow(), [105, 110, 105, 100, 200, 0]);
        }
    });
}

/// 7
#[test]
fn the_speaker_turns_it_off_and_back() {
    on_ui(|| {
        let (w, picked) = opened(hearing());
        let (x, y) = spot(&w, 70.0);
        click(&w, x, y);
        let icon = |w: &AppWindow| {
            let (x, y, width, _) = area(&by_label_start(w, BUTTON));
            pixels(w, x + width / 2.0 - 9.0, y + 6.0, 18, 20)
        };
        let loud = icon(&w);
        press_button(&w, "공유 소리 끄기");
        assert_eq!(w.get_share_volume(), 0);
        assert!(shows(&w, "0%"));
        find(&w, "공유 소리, 꺼짐");
        assert_ne!(icon(&w), loud, "버튼 그림도 바뀐다");
        press_button(&w, "공유 소리 켜기");
        assert_eq!(*picked.borrow(), [70, 0, 70]);
        assert_eq!(icon(&w), loud);

        // 끝까지 끌어서 껐으면 끌기 전 크기로 돌아온다.
        press_at(&w, spot(&w, 70.0));
        for to in [40.0, 3.0, 0.0] {
            let (x, y) = spot(&w, to);
            move_to(&w, x, y);
        }
        let_go(&w, spot(&w, 0.0));
        press_button(&w, "공유 소리 켜기");
        assert_eq!(w.get_share_volume(), 70);
        // 키보드로 끝까지 줄였을 때는 줄이기 바로 앞 크기로
        for _ in 0..14 {
            key(&w, Key::LeftArrow);
        }
        assert_eq!(w.get_share_volume(), 0);
        press_button(&w, "공유 소리 켜기");
        assert_eq!(w.get_share_volume(), 5);
    });
}

/// 8
#[test]
fn the_window_and_the_full_view_share_one_volume() {
    on_ui(|| {
        let (w, _) = opened(hearing());
        let (x, y) = spot(&w, 60.0);
        click(&w, x, y);
        press_button(&w, "전체 화면");
        assert!(!is_open(&w), "옮겨 가면 닫힌다");
        w.window().set_size(LogicalSize::new(1920.0, 1080.0));
        pump();
        press_button(&w, BUTTON);
        assert!(shows(&w, "60%"));
        let (x, y) = spot(&w, 130.0);
        click(&w, x, y);
        press_button(&w, "창으로 보기");
        assert!(!is_open(&w));
        w.window().set_size(LogicalSize::new(974.0, 656.0));
        pump();
        press_button(&w, BUTTON);
        assert!(shows(&w, "130%"));
    });
}

/// 8
#[test]
fn the_buttons_stay_while_the_volume_is_touched() {
    on_ui(|| {
        let (w, _) = opened(hearing_in_full());
        let at = spot(&w, 60.0);
        move_to(&w, at.0, at.1);
        skip(Duration::from_secs(20));
        assert!(bar_is_up(&w) && is_open(&w), "막대 위에 가만히");
        press_at(&w, at);
        move_to(&w, at.0, 300.0);
        skip(Duration::from_secs(20));
        assert!(bar_is_up(&w) && is_open(&w), "막대 밖으로 끄는 중");
        let_go(&w, (at.0, 300.0));
        move_to(&w, 400.0, 300.0);
        skip(IDLE);
        assert!(!bar_is_up(&w) && !is_open(&w) && w.get_pointer_hidden());
        let before = w.get_share_volume();
        key(&w, Key::LeftArrow);
        assert_eq!(w.get_share_volume(), before, "안 보이는 막대는 안 움직인다");
        move_to(&w, 401.0, 300.0);
        assert!(bar_is_up(&w) && !is_open(&w), "버튼만 다시 뜬다");
        // 막대 위에서 닫아도 버튼은 쉬면 사라진다.
        press_button(&w, BUTTON);
        move_to(&w, at.0, at.1);
        press_button(&w, BUTTON);
        move_to(&w, 400.0, 300.0);
        skip(IDLE);
        assert!(!bar_is_up(&w));
        // Esc는 그래도 듣는다.
        key(&w, Key::Escape);
        assert!(!is_full(&w));

        // 마우스 없이 키보드로만 바꾸는 동안에도 남아 있다.
        press_button(&w, "전체 화면");
        skip(Duration::from_secs(2));
        press_button(&w, BUTTON);
        for _ in 0..4 {
            skip(Duration::from_secs(2));
            assert!(is_open(&w));
            key(&w, Key::RightArrow);
        }
        skip(IDLE);
        assert!(!bar_is_up(&w) && !is_open(&w));
    });
}

/// 9
#[test]
fn nothing_overlaps_in_the_smallest_window() {
    on_ui(|| {
        for (width, list) in [(760.0, true), (760.0, false), (974.0, true)] {
            let w = hearing();
            w.window().set_size(LogicalSize::new(width, 420.0));
            w.set_list_open(list);
            pump();
            let spots =
                ["음소거", "화면 공유", "끊기", BUTTON, "전체 화면"].map(|l| area(&find(&w, l)));
            for pair in spots.windows(2) {
                assert!(
                    pair[0].0 + pair[0].2 + 4.0 <= pair[1].0,
                    "폭 {width}, 목록 {list}: {pair:?}"
                );
            }
            let left = if list { 293.0 } else { 0.0 };
            assert!(spots[0].0 >= left + 16.0);
            if !list {
                let middle = (spots[0].0 + spots[2].0 + spots[2].2) / 2.0;
                assert!((middle - width / 2.0).abs() < 1.0, "넉넉하면 가운데");
            }
            press_button(&w, BUTTON);
            let (x, y, wide, _) = area(&find(&w, SLIDER));
            assert!(x > left && x + wide < width && y > 41.0);
        }
    });
}

/// 10
#[test]
fn screen_readers_can_read_and_change_it() {
    on_ui(|| {
        let (w, picked) = opened(hearing());
        let slider = find(&w, SLIDER);
        assert_eq!(slider.accessible_role(), Some(AccessibleRole::Slider));
        assert_eq!(slider.accessible_value().unwrap(), "100");
        assert_eq!(slider.accessible_value_minimum(), Some(0.0));
        assert_eq!(slider.accessible_value_maximum(), Some(200.0));
        slider.invoke_accessible_increment_action();
        slider.invoke_accessible_decrement_action();
        slider.invoke_accessible_decrement_action();
        slider.set_accessible_value("40");
        slider.set_accessible_value("900");
        slider.set_accessible_value("조금");
        assert_eq!(*picked.borrow(), [105, 100, 95, 40, 200]);
    });
}

/// 8, 그리고 이슈 #214: 버튼 막대가 움직이는 동안에도 소리를 바꿀 수 있다.
#[test]
fn it_works_while_the_buttons_are_moving() {
    on_ui(|| {
        let w = hearing_in_full();
        let (picked, on_pick) = log::<i32>();
        w.on_set_share_volume(on_pick);
        let row = |w: &AppWindow| {
            Some(
                area(
                    ElementHandle::find_by_element_id(w, "FullBar::row")
                        .next()
                        .as_ref()?,
                )
                .1,
            )
        };
        let step = Duration::from_millis(10);
        skip(IDLE);
        assert_eq!(row(&w), None);

        // 올라오는 중인 버튼을 누른다.
        move_to(&w, 500.0, 300.0);
        while row(&w).is_none_or(|y| y > 1000.0) {
            skip(step);
        }
        assert!(row(&w).unwrap() > 962.0, "아직 올라오는 중");
        click(&w, center(&find(&w, BUTTON)).0, center(&find(&w, BUTTON)).1);
        assert!(is_open(&w));
        let at = area(&find(&w, SLIDER));
        let to = spot(&w, 60.0);
        press_at(&w, to);
        let_go(&w, to);
        assert_eq!(*picked.borrow(), [60]);
        // 쓰는 동안 버튼은 제자리에 남고, 크기 막대는 버튼을 따라 움직이지 않는다.
        for _ in 0..10 {
            skip(Duration::from_secs(1));
            assert!(is_open(&w) && row(&w) == Some(962.0));
            assert_eq!(area(&find(&w, SLIDER)), at);
        }

        // 내려가기 시작하면 함께 닫히고, 내려가는 버튼은 다시 열지 못한다.
        move_to(&w, 500.0, 300.0);
        skip(Duration::from_millis(2500));
        while row(&w).unwrap() < 980.0 {
            skip(step);
        }
        assert!(!is_open(&w));
        let (x, y) = center(&find(&w, BUTTON));
        let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        let_go(&w, (x, y));
        assert!(!is_open(&w));
        assert_eq!(*picked.borrow(), [60]);
    });
}
