//! 색, 단추, 아이콘 시험. 정한 디자인(이슈 #62)과 달라지면 여기서 알게 된다.

use std::cell::Cell;
use std::rc::Rc;

use slint::platform::PointerEventButton;
use slint::{Color, ComponentHandle};

use crate::testing::{find, on_ui, window};
use crate::{Theme, ThemeMode};

fn hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue())
}

/// WCAG 2의 밝기 차이 (1~21).
pub fn contrast(a: Color, b: Color) -> f64 {
    let light = |c: Color| {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c.red()) + 0.7152 * part(c.green()) + 0.0722 * part(c.blue())
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn colors_are_the_ones_that_were_chosen() {
    on_ui(|| {
        let w = window();
        let t = w.global::<Theme>();
        assert_eq!(hex(t.get_go()), "#23794F");
        assert_eq!(hex(t.get_stop()), "#CC3B30");
        assert_eq!(hex(t.get_online()), "#34A56F");
        assert_eq!(hex(t.get_weak()), "#E3A33B");
        let table = || {
            [
                t.get_win(),
                t.get_bar(),
                t.get_ink(),
                t.get_sub(),
                t.get_hair(),
                t.get_hover(),
                t.get_on(),
                t.get_ctl_line(),
                t.get_field_line(),
                t.get_sky(),
                t.get_sky_ink(),
                t.get_wire(),
            ]
            .map(hex)
        };
        assert!(!t.get_dark(), "설정을 모르면 밝은 화면");
        assert_eq!(
            table(),
            [
                "#FFFFFF", "#F1F1F2", "#1D1D1F", "#626265", "#DCDCDE", "#E3E3E5", "#DCDCDF",
                "#C6C6C9", "#C8C8CB", "#7FAE9C", "#14231C", "#2C3B35",
            ]
        );
        t.set_mode(ThemeMode::Dark);
        assert!(t.get_dark());
        assert_eq!(
            table(),
            [
                "#1B1B1C", "#242425", "#F3F3F1", "#A9A9A8", "#3A3A3C", "#343436", "#434346",
                "#4A4A4D", "#626266", "#2F4C42", "#EAF2EE", "#A9BDB4",
            ]
        );
        let sizes = (t.get_body(), t.get_button(), t.get_small());
        assert_eq!(sizes, (13.0, 12.0, 11.0));
    });
}

/// 뜻이 있는 색(통화, 끊기, 켜짐, 전깃줄 자리)이 아니면 초록기가 없어야 한다 (이슈 #190, #194).
#[test]
fn surfaces_are_gray_without_a_tint() {
    on_ui(|| {
        let w = window();
        let t = w.global::<Theme>();
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            t.set_mode(mode);
            for (what, c) in [
                ("채팅", t.get_win()),
                ("목록과 막대", t.get_bar()),
                ("떠 있는 창", t.get_pop()),
                ("떠 있는 창 테두리", t.get_edge()),
                ("뒤를 가리는 색", t.get_shade()),
                ("공유 화면 둘레", t.get_stage()),
                ("글자", t.get_ink()),
                ("보조 글자", t.get_sub()),
                ("선", t.get_hair()),
                ("가리킨 줄", t.get_hover()),
                ("켜진 단추", t.get_on()),
                ("단추", t.get_ctl()),
                ("단추 테두리", t.get_ctl_line()),
                ("입력 칸", t.get_field()),
                ("입력 칸 테두리", t.get_field_line()),
            ] {
                let parts = [c.red(), c.green(), c.blue()];
                let spread = parts.iter().max().unwrap() - parts.iter().min().unwrap();
                assert!(spread <= 4, "{what} ({mode:?}): {}", hex(c));
            }
        }
    });
}

#[test]
fn text_is_readable_on_every_background() {
    on_ui(|| {
        let w = window();
        let t = w.global::<Theme>();
        for dark in [false, true] {
            t.set_mode(if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            });
            let pairs = [
                ("글자/통화 바탕", t.get_ink(), t.get_win()),
                ("글자/막대", t.get_ink(), t.get_bar()),
                ("글자/가리킨 줄", t.get_ink(), t.get_hover()),
                ("글자/단추", t.get_ink(), t.get_ctl()),
                ("보조 글자/통화 바탕", t.get_sub(), t.get_win()),
                ("보조 글자/막대", t.get_sub(), t.get_bar()),
                ("보조 글자/작은 창", t.get_sub(), t.get_pop()),
                ("보조 글자/가리킨 줄", t.get_sub(), t.get_hover()),
                ("초록 글자/작은 창", t.get_go_ink(), t.get_pop()),
                ("초록 글자/막대", t.get_go_ink(), t.get_bar()),
                ("빨간 글자/막대", t.get_stop_ink(), t.get_bar()),
                ("빨간 글자/작은 창", t.get_stop_ink(), t.get_pop()),
                ("흰 글자/초록 단추", t.get_on_color(), t.get_go()),
                ("흰 글자/빨간 단추", t.get_on_color(), t.get_stop()),
                ("이름/전깃줄 배경", t.get_sky_ink(), t.get_sky()),
            ];
            for (what, a, b) in pairs {
                let c = contrast(a, b);
                assert!(c >= 4.5, "{what} (어두움 {dark}): {c:.2}");
            }
        }
    });
}

#[test]
fn buttons_can_be_pressed_with_the_mouse_and_named_by_a_reader() {
    on_ui(|| {
        let w = window();
        w.show().unwrap();
        let hung_up = Rc::new(Cell::new(0));
        let count = hung_up.clone();
        w.on_hang_up(move || count.set(count.get() + 1));

        w.set_call_phase("starting".into());
        w.window().set_size(slint::LogicalSize::new(974.0, 656.0));
        let stop = find(&w, "끊기");
        assert_eq!(
            stop.accessible_enabled(),
            Some(false),
            "준비하는 동안에는 못 누름"
        );
        stop.mock_single_click(PointerEventButton::Left);
        stop.invoke_accessible_default_action();
        assert_eq!(hung_up.get(), 0);

        w.set_call_phase("in-call".into());
        assert_eq!(stop.accessible_enabled(), Some(true));
        stop.mock_single_click(PointerEventButton::Left);
        assert_eq!(hung_up.get(), 1, "마우스");
        stop.invoke_accessible_default_action();
        assert_eq!(hung_up.get(), 2, "화면을 읽어 주는 기능");
        w.hide().unwrap();
    });
}

/// ICO 머리말에 적힌 그림 크기들.
fn ico_sizes(file: &[u8]) -> Vec<u32> {
    let count = u16::from_le_bytes([file[4], file[5]]) as usize;
    let mut sizes: Vec<u32> = (0..count)
        .map(|i| match file[6 + 16 * i] {
            0 => 256,
            n => n.into(),
        })
        .collect();
    sizes.sort();
    sizes
}

/// ICNS에 든 그림 종류들.
fn icns_kinds(file: &[u8]) -> Vec<String> {
    let (mut at, mut kinds) = (8, vec![]);
    while at + 8 <= file.len() {
        kinds.push(String::from_utf8_lossy(&file[at..at + 4]).into_owned());
        at += u32::from_be_bytes(file[at + 4..at + 8].try_into().unwrap()) as usize;
    }
    kinds
}

#[test]
fn the_icon_is_the_sparrow_in_every_size() {
    assert_eq!(
        ico_sizes(include_bytes!("../assets/jojal.ico")),
        [16, 24, 32, 48, 64, 128, 256]
    );
    let mac = icns_kinds(include_bytes!("../assets/jojal.icns"));
    // 128, 256, 512, 1024와 레티나용 32, 64
    for kind in ["ic07", "ic08", "ic09", "ic10", "ic11", "ic12"] {
        assert!(mac.iter().any(|k| k == kind), "{kind}이(가) 없음: {mac:?}");
    }
    let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.png");
    on_ui(move || {
        let icon = slint::Image::load_from_path(&png).unwrap();
        let px = icon.to_rgba8().unwrap();
        let at = |x: u32, y: u32| {
            let p = px.as_slice()[(y * px.width() + x) as usize];
            [p.r, p.g, p.b, p.a]
        };
        assert_eq!((px.width(), px.height()), (256, 256));
        assert_eq!(at(230, 60), [0x6F, 0xA0, 0x8E, 255], "초록 바탕");
        assert_eq!(at(80, 60), [0x7A, 0x45, 0x28, 255], "갈색 정수리");
        assert_eq!(at(0, 0)[3], 0, "모서리는 비어 있음");
    });
}

#[test]
fn fields_boxes_and_lists_work_with_the_keyboard() {
    use slint::platform::{Key, WindowEvent};
    on_ui(|| {
        let w = window();
        w.show().unwrap();
        let press = |text: slint::SharedString| {
            w.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            w.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        let sent = Rc::new(std::cell::RefCell::new(vec![]));
        let log = sent.clone();
        w.on_add_friend(move |t| log.borrow_mut().push(t.to_string()));

        // 입력 칸: 치고 엔터
        w.set_show_add(true);
        find(&w, "친구 태그").mock_single_click(PointerEventButton::Left);
        for c in "나래#7K3M9".chars() {
            press(c.to_string().into());
        }
        press(Key::Return.into());
        assert_eq!(*sent.borrow(), ["나래#7K3M9"]);

        // 체크 칸: 눌러서 켜고 끔
        w.set_show_add(false);
        w.set_show_sound(true);
        let tone = find(&w, "마이크 대신 시험 소리 쓰기");
        assert_eq!(tone.accessible_checked(), Some(false));
        tone.mock_single_click(PointerEventButton::Left);
        assert!(w.get_tone_mode());
        tone.invoke_accessible_default_action();
        assert!(!w.get_tone_mode());

        // 고르기 칸: 탭으로 가서 화살표로 바꾸고, 끝에서는 더 가지 않음
        let names: Vec<slint::SharedString> = vec!["기본 장치".into(), "마이크 가".into()];
        w.set_microphones(slint::ModelRc::new(slint::VecModel::from(names)));
        press(Key::Tab.into());
        for (key, want) in [
            (Key::UpArrow, 0),
            (Key::DownArrow, 1),
            (Key::DownArrow, 1),
            (Key::UpArrow, 0),
        ] {
            press(key.into());
            assert_eq!(w.get_mic_index(), want);
        }
        w.hide().unwrap();
    });
}
