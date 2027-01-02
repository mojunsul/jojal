//! 내 새의 색 고르기 시험 (이슈 #233).

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jojal_core::Color;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{Global, LogicalPosition, LogicalSize, Model, SharedString};

use super::tests::{friend, person};
use super::*;
use crate::birds::{color_of, picked};
use crate::testing::{color_at, find, find_all, key, log, on_ui, pump, shows, state, window};
use crate::{Birds, Theme, ThemeMode};

const SKY: Color = Color([0x6F, 0xA6, 0xCC]);
const OPEN: &str = "내 새의 색 바꾸기";
const CUSTOM: &str = "직접 고르기";
const PAD: &str = "짙기와 밝기";
const HUE: &str = "색";
const CODE: &str = "색상 코드";

type Picks = Rc<std::cell::RefCell<Vec<Option<Color>>>>;

/// 고르는 창을 연 앱. 고른 색은 로비가 하듯이 바로 화면에 돌려준다.
fn open() -> (AppWindow, Picks) {
    let w = window();
    render(&w, &state(&key()), &CallView::default(), &[]);
    let (seen, add) = log::<Option<Color>>();
    let weak = w.as_weak();
    w.on_pick_bird(move |bird| {
        add(color_of(bird));
        Birds::get(&weak.unwrap()).set_me(bird);
    });
    w.show().unwrap();
    pump();
    click(&w, OPEN);
    assert!(w.get_show_bird(), "내 새를 누르면 열린다");
    (w, seen)
}

fn click(w: &AppWindow, label: &str) {
    find(w, label).mock_single_click(PointerEventButton::Left);
    pump();
}

fn press(w: &AppWindow, key: impl Into<SharedString>) {
    let text = key.into();
    let win = w.window();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

fn mouse(w: &AppWindow, e: &ElementHandle, x: f32, y: f32, kind: &str) {
    let (at, size) = (e.absolute_position(), e.size());
    let position = LogicalPosition::new(at.x + size.width * x, at.y + size.height * y);
    let button = PointerEventButton::Left;
    w.window().dispatch_event(match kind {
        "down" => WindowEvent::PointerPressed { position, button },
        "up" => WindowEvent::PointerReleased { position, button },
        _ => WindowEvent::PointerMoved { position },
    });
    pump();
}

/// 글자 칸에 쓰인 것.
fn code(w: &AppWindow) -> String {
    find(w, CODE).accessible_value().unwrap().to_string()
}

fn type_code(w: &AppWindow, text: &str) {
    find(w, CODE).set_accessible_value(text);
    pump();
}

const NAMES: [&str; 12] = [
    "숯색",
    "갈색",
    "벽돌색",
    "황토색",
    "노랑",
    "올리브색",
    "청록",
    "하늘색",
    "남색",
    "보라",
    "분홍",
    "자주",
];

/// 고른 것으로 보이는 준비된 색들
fn chosen(w: &AppWindow) -> Vec<&'static str> {
    let on = |n: &&str| {
        let swatch = find(w, n);
        assert_eq!(swatch.accessible_role(), Some(AccessibleRole::RadioButton));
        swatch.accessible_checked() == Some(true)
    };
    NAMES.into_iter().filter(on).collect()
}

#[test]
fn a_ready_color_is_picked_with_one_press() {
    on_ui(|| {
        let (w, picks) = open();
        assert!(
            chosen(&w).is_empty(),
            "고른 적이 없으면 아무것도 고른 것으로 보이지 않는다"
        );
        assert!(shows(&w, "고르면 친구에게도 그 색으로 보여요."));
        click(&w, "하늘색");
        assert_eq!(*picks.borrow(), [Some(SKY)]);
        assert_eq!(chosen(&w), ["하늘색"]);
        assert!(shows(&w, "친구에게도 이 색으로 보여요."));
        assert!(w.get_show_bird(), "골라도 닫히지 않는다");
        // 열두 가지가 모두 다른 색이다
        for name in NAMES {
            click(&w, name);
            assert_eq!(chosen(&w), [name]);
        }
        let all: std::collections::HashSet<_> = picks.borrow().iter().copied().collect();
        assert!(all.len() == 12 && !all.contains(&None), "{all:?}");
        w.hide().unwrap();
    });
}

#[test]
fn it_closes_with_esc_or_a_press_outside() {
    on_ui(|| {
        let (w, picks) = open();
        press(&w, Key::Escape);
        assert!(!w.get_show_bird());
        click(&w, OPEN);
        click(&w, CUSTOM);
        find(&w, CODE).mock_single_click(PointerEventButton::Left);
        press(&w, Key::Escape);
        assert!(!w.get_show_bird(), "글자를 치던 중에도");
        click(&w, OPEN);
        let position = LogicalPosition::new(800.0, 600.0);
        let button = PointerEventButton::Left;
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        w.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        pump();
        assert!(!w.get_show_bird());
        assert_eq!(*picks.borrow(), []);
        w.hide().unwrap();
    });
}

#[test]
fn any_color_can_be_dragged_and_counts_when_let_go() {
    on_ui(|| {
        let (w, picks) = open();
        assert!(find_all(&w, PAD).is_empty());
        click(&w, CUSTOM);
        let pad = find(&w, PAD);
        let before = code(&w);
        assert_eq!(before, "#33383A", "고르지 않았으면 지금 색에서 시작한다");
        mouse(&w, &pad, 0.99, 0.01, "down");
        let held = code(&w);
        assert_ne!(held, before, "누르자마자 코드와 새가 따라 바뀐다");
        mouse(&w, &pad, 0.5, 0.5, "move");
        assert_ne!(code(&w), held);
        assert_eq!(*picks.borrow(), [], "끄는 동안에는 아직 고른 것이 아니다");
        // 밖으로 끌면 끝에서 멈춘다
        mouse(&w, &pad, 3.0, 0.0, "move");
        mouse(&w, &pad, 3.0, 0.0, "up");
        assert_eq!(picks.borrow().len(), 1);
        let top: Color = code(&w).parse().unwrap();
        assert_eq!(picks.borrow()[0], Some(top));
        assert!(
            top.0.contains(&255) && top.0.contains(&0),
            "{top}: 가장 짙고 밝은 색"
        );
        let value = || find(&w, PAD).accessible_value().unwrap();
        assert_eq!(value(), "짙기 100%, 밝기 100%");

        // 색 막대는 짙기와 밝기를 그대로 둔다
        let bar = find(&w, HUE);
        mouse(&w, &bar, 0.34, 0.5, "down");
        mouse(&w, &bar, 0.34, 0.5, "up");
        let green: Color = code(&w).parse().unwrap();
        assert!(green.0[1] == 255 && green.0[2] < 40, "{green}");
        assert_eq!(picks.borrow().len(), 2);

        // 회색을 거쳐도 색 막대는 제자리다
        let hue = find(&w, HUE).accessible_value();
        mouse(&w, &pad, 0.01, 0.5, "down");
        mouse(&w, &pad, -1.0, 0.5, "move");
        mouse(&w, &pad, -1.0, 0.5, "up");
        let gray: Color = code(&w).parse().unwrap();
        assert!(gray.0[0] == gray.0[1] && gray.0[1] == gray.0[2], "{gray}");
        assert_eq!(find(&w, HUE).accessible_value(), hue);
        type_code(&w, "888888");
        assert_eq!(find(&w, HUE).accessible_value(), hue, "코드로 쳐도");

        // 손잡이의 흰 테는 누른 자리에 있다
        let (at, size) = (pad.absolute_position(), pad.size());
        mouse(&w, &pad, 0.5, 0.25, "down");
        mouse(&w, &pad, 0.5, 0.25, "up");
        let (x, y) = (at.x + size.width * 0.5, at.y + size.height * 0.25);
        assert_eq!(color_at(&w, x + 6.0, y), (255, 255, 255));

        click(&w, CUSTOM);
        assert!(find_all(&w, PAD).is_empty(), "다시 누르면 접힌다");
        w.hide().unwrap();
    });
}

#[test]
fn a_code_can_be_typed() {
    on_ui(|| {
        let (w, picks) = open();
        click(&w, CUSTOM);
        // 여섯 자리를 다 치면 바로 바뀌고, 치던 글은 건드리지 않는다
        type_code(&w, "6fa6c");
        assert_eq!(*picks.borrow(), []);
        type_code(&w, "6fa6cc");
        assert_eq!(*picks.borrow(), [Some(SKY)]);
        assert_eq!(code(&w), "6fa6cc");
        assert_eq!(chosen(&w), ["하늘색"]);
        // 세 자리는 여섯 자리를 치는 중일 수 있으니 Enter를 눌러야 읽는다
        type_code(&w, "#6ac");
        assert_eq!(picks.borrow().len(), 1);
        find(&w, CODE).mock_single_click(PointerEventButton::Left);
        press(&w, Key::Return);
        assert_eq!(
            picks.borrow().last(),
            Some(&Some(Color([0x66, 0xAA, 0xCC])))
        );
        assert_eq!(code(&w), "#66AACC");
        // 읽을 수 없으면 그대로 두고 알려 준다
        const HELP: &str = "색상 코드는 #6FA6CC처럼 적어 주세요";
        assert!(!shows(&w, HELP));
        type_code(&w, "하늘색");
        press(&w, Key::Return);
        assert!(shows(&w, HELP));
        assert_eq!(picks.borrow().len(), 2);
        click(&w, "노랑");
        assert!(!shows(&w, HELP));
        assert_eq!(
            code(&w),
            picks.borrow().last().unwrap().unwrap().to_string()
        );
        w.hide().unwrap();
    });
}

#[test]
fn it_works_with_the_keyboard_and_a_reader() {
    on_ui(|| {
        let (w, picks) = open();
        let group = find(&w, "준비된 색");
        assert_eq!(group.accessible_role(), Some(AccessibleRole::RadioGroup));
        press(&w, Key::Tab);
        press(&w, Key::RightArrow);
        assert_eq!(chosen(&w), [NAMES[0]], "처음에는 첫 색부터");
        press(&w, Key::RightArrow);
        assert_eq!(chosen(&w), [NAMES[1]]);
        press(&w, Key::DownArrow);
        assert_eq!(chosen(&w), [NAMES[7]], "아래 줄");
        press(&w, Key::UpArrow);
        press(&w, Key::LeftArrow);
        press(&w, Key::LeftArrow);
        assert_eq!(chosen(&w), [NAMES[0]], "끝에서 멈춘다");
        assert_eq!(picks.borrow().len(), 5, "멈춰 있으면 또 고르지 않는다");

        press(&w, Key::Tab);
        press(&w, " ");
        let pad = find(&w, PAD);
        assert_eq!(pad.accessible_role(), Some(AccessibleRole::Slider));
        let n = picks.borrow().len();
        press(&w, Key::Tab);
        press(&w, Key::UpArrow);
        assert_eq!(picks.borrow().len(), n + 1);
        let bright = picks.borrow().last().unwrap().unwrap();
        assert!(
            (0x34..0x50).contains(&bright.0[0]),
            "{bright}: 위로 가면 조금 밝다"
        );
        press(&w, Key::RightArrow);
        let value = pad.accessible_value().unwrap();
        assert!(value.contains("짙기") && value.contains("밝기"), "{value}");
        press(&w, Key::Tab);
        let hue = || find(&w, HUE).accessible_value().unwrap();
        let before: f32 = hue().parse().unwrap();
        press(&w, Key::RightArrow);
        assert!(hue().parse::<f32>().unwrap() > before);
        find(&w, HUE).invoke_accessible_decrement_action();
        pump();
        assert!((hue().parse::<f32>().unwrap() - before).abs() < 1.0);
        w.hide().unwrap();
    });
}

#[test]
fn everything_fits_in_the_smallest_window() {
    on_ui(|| {
        for height in [420.0, 500.0, 656.0] {
            let w = window();
            w.window().set_size(LogicalSize::new(760.0, height));
            render(&w, &state(&key()), &CallView::default(), &[]);
            w.show().unwrap();
            pump();
            click(&w, OPEN);
            for label in [CUSTOM, CODE] {
                let e = find(&w, label);
                let bottom = e.absolute_position().y + e.size().height;
                assert!(bottom <= height - 12.0, "{height}: {label} {bottom}");
                if label == CUSTOM {
                    click(&w, CUSTOM);
                }
            }
            assert!(find(&w, "준비된 색").absolute_position().y > 0.0);
            w.hide().unwrap();
        }
    });
}

#[test]
fn the_preview_follows_the_color() {
    on_ui(|| {
        let (w, _) = open();
        Theme::get(&w).set_mode(ThemeMode::Light);
        let cap = || {
            let bird = ElementHandle::find_by_element_id(&w, "MyBird::preview").next();
            let bird = bird.expect("미리 보기");
            let (at, size) = (bird.absolute_position(), bird.size());
            // 정수리 한가운데
            let (r, g, b) = color_at(&w, at.x + size.width * 0.5, at.y + size.height * 0.25);
            Color([r, g, b])
        };
        click(&w, "하늘색");
        assert_eq!(cap(), SKY, "고른 색 그대로 칠한다");
        click(&w, CUSTOM);
        mouse(&w, &find(&w, PAD), 0.99, 0.01, "down");
        assert_ne!(cap(), SKY, "끄는 동안에도 따라온다");
        mouse(&w, &find(&w, PAD), 0.99, 0.01, "up");
        w.hide().unwrap();
    });
}

/// 몸 한가운데의 색. 목록의 머리는 정수리, 줄에 앉은 새는 등이다.
fn body(w: &AppWindow, e: &ElementHandle, x: f32, y: f32) -> Color {
    let (at, size) = (e.absolute_position(), e.size());
    let (r, g, b) = color_at(w, at.x + size.width * x, at.y + size.height * y);
    Color([r, g, b])
}

#[test]
fn birds_wear_the_color_outside_the_sheet_too() {
    on_ui(|| {
        let w = window();
        Theme::get(&w).set_mode(ThemeMode::Light);
        let mut s = state(&key());
        s.color = Some(SKY);
        render(&w, &s, &CallView::default(), &[]);
        w.show().unwrap();
        pump();
        assert_eq!(body(&w, &find(&w, OPEN), 0.37, 0.3), SKY, "목록의 내 새");
        let seat = |id: &str| {
            let bird = ElementHandle::find_by_element_id(&w, id).next();
            body(&w, &bird.expect(id), 0.5, 0.25)
        };
        assert_eq!(seat("Idle::waiting"), SKY, "혼자 기다리는 내 새");

        let red = Color([0xC8, 0x50, 0x3C]);
        s.friends = vec![friend("가온", true)];
        s.friends[0].color = Some(red);
        render(&w, &s, &CallView::default(), &[]);
        pump();
        assert_eq!(seat("Bird::sitting"), red, "줄에 앉은 친구");
        w.hide().unwrap();
    });
}

#[test]
fn picked_colors_show_up_and_do_not_move_the_others() {
    on_ui(|| {
        let w = window();
        let mut s = state(&key());
        s.friends = ["가온", "나래", "다솜"].map(|n| friend(n, true)).into();
        s.introductions = vec![person("소개", Some("가온"))];
        s.requests = vec![person("요청", None)];
        let birds = |w: &AppWindow| -> Vec<i32> {
            let notices = w.get_notices();
            let notices: Vec<_> = notices.iter().map(|n| n.bird).collect();
            w.get_friends()
                .iter()
                .map(|f| f.bird)
                .chain(notices)
                .collect()
        };
        render(&w, &s, &CallView::default(), &[]);
        let before = birds(&w);
        assert!(
            before.iter().all(|b| (1..=10).contains(b)),
            "고르지 않으면 전과 같다"
        );
        assert_eq!(Birds::get(&w).get_me(), 0);

        s.color = Some(SKY);
        s.friends[1].color = Some(SKY);
        s.introductions[0].color = Some(Color([1, 2, 3]));
        s.requests[0].color = Some(Color([0, 0, 0]));
        render(&w, &s, &CallView::default(), &[]);
        let after = birds(&w);
        assert_eq!(Birds::get(&w).get_me(), picked(SKY));
        assert_eq!((after[0], after[2]), (before[0], before[2]));
        let colors: Vec<_> = after.iter().map(|b| color_of(*b)).collect();
        assert_eq!(
            colors,
            [
                None,
                Some(SKY),
                None,
                Some(Color([1, 2, 3])),
                Some(Color([0, 0, 0]))
            ]
        );
    });
}

#[test]
fn the_color_i_pick_reaches_the_lobby_and_stays() {
    use crate::testing::{quiet_lobby, runtime, wait_state, TempDir};
    use jojal_core::profile::Profile;
    use jojal_core::Identity;
    on_ui(|| {
        let (rt, dir) = (runtime(), TempDir::new());
        let profile = Profile::at(&dir.0);
        let me = std::sync::Arc::new(Identity::generate().unwrap());
        let (lobby, mut events) = quiet_lobby(&rt, &me, &profile);
        let w = window();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        wire(&w, &lobby, &tx);
        w.invoke_pick_bird(picked(SKY));
        wait_state(&mut events, "고른 색", |s| s.color == Some(SKY));
        assert_eq!(profile.load_social().color, Some(SKY));
    });
}
