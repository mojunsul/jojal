//! 얼굴의 크기와 fps 시험. 번호는 이슈 #224의 완료 조건이다.

use i_slint_backend_testing::ElementHandle;
use jojal_core::media_key::MediaEncryption;
use jojal_core::quality::{CallStats, VideoRecvStats, VideoSendStats};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{LogicalPosition, LogicalSize};

use super::view::{
    apart, area, button, inside, mine, no_tiles, people, tile, tiles, watch, Area, NAMES,
};
use super::*;
use crate::settings::ThemeChoice;
use crate::testing::{skip, TempDir};

const TEXT: &str = "1280×720 30fps";
const SHARE: &str = "1920×1080 60fps";
const SHARE_CHECK: &str = "공유 화면에 크기와 fps 보기";
const CAMERA_CHECK: &str = "카메라에 크기와 fps 보기";

/// 정보 창을 열어 누르고 닫는다. 누른 뒤에 켜져 있는지.
fn check(w: &AppWindow, what: &str) -> bool {
    w.set_show_about(true);
    pump();
    find(w, what).mock_single_click(PointerEventButton::Left);
    pump();
    let on = find(w, what).accessible_checked() == Some(true);
    w.set_show_about(false);
    pump();
    on
}

/// 이 폴더의 설정으로 켠 앱에서 얼굴 셋이 보인다.
fn open(dir: &TempDir) -> AppWindow {
    let w = people(2, 0);
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    wire(&w, &tx, Faces::new(w.as_weak()), &dir.0);
    mine(&w, true);
    everyone(&w);
    w
}

fn stats(name: &str, sent: (u32, u32, f64), got: (u32, u32, f64)) -> PeerStats {
    PeerStats {
        name: name.into(),
        stats: CallStats {
            camera_send: Some(VideoSendStats {
                width: sent.0,
                height: sent.1,
                fps: sent.2,
                bitrate_bps: 1.5e6,
                bitrate_known: true,
                encoder: "libvpx".into(),
                codec: "video/VP8".into(),
                limited_by: "대역폭".into(),
                ..VideoSendStats::default()
            }),
            camera_recv: Some(VideoRecvStats {
                width: got.0,
                height: got.1,
                fps: got.2,
                bitrate_bps: 1.5e6,
                decoder: "libvpx".into(),
                codec: "video/VP8".into(),
                ..VideoRecvStats::default()
            }),
            ..CallStats::default()
        },
        encryption: MediaEncryption::Ok,
    }
}

fn numbers(mine: &str, friends: &[(&str, &str)]) -> Numbers {
    Numbers {
        mine: mine.into(),
        friends: friends
            .iter()
            .map(|(n, t)| ((*n).to_owned(), (*t).to_owned()))
            .collect(),
    }
}

/// 보이는 얼굴 숫자들의 자리.
fn shown(w: &AppWindow) -> Vec<Area> {
    ElementHandle::find_by_accessible_label(w, TEXT)
        .filter(|e| e.computed_opacity() > 0.0)
        .map(|e| area(&e))
        // 글 둘레의 어두운 바탕까지
        .map(|(x, y, w, h)| (x - 6.0, y - 3.0, w + 12.0, h + 6.0))
        .collect()
}

fn everyone(w: &AppWindow) {
    let friends: Vec<_> = NAMES.iter().map(|n| (*n, TEXT)).collect();
    set_numbers(w, &numbers(TEXT, &friends));
    pump();
}

/// 1, 2, 3
#[test]
fn numbers_are_what_really_goes_and_comes() {
    let all = [
        stats("가온", (640, 360, 30.2), (1280, 720, 29.6)),
        stats("나래", (1280, 720, 29.8), (640, 360, 15.0)),
        stats("다솜", (1280, 720, 0.0), (0, 0, 0.0)),
    ];
    let want = numbers(
        "1280×720 30fps",
        &[("가온", "1280×720 30fps"), ("나래", "640×360 15fps")],
    );
    assert_eq!(Numbers::of(&all), want, "보내는 것은 가장 큰 것");
    // 멈춘 연결에는 앞의 크기가 남아 있다
    let paused = [stats("가온", (1280, 720, 0.0), (0, 0, 0.0))];
    assert_eq!(Numbers::of(&paused), Numbers::default());
    let none = PeerStats {
        stats: CallStats::default(),
        ..stats("가온", (0, 0, 0.0), (0, 0, 0.0))
    };
    assert_eq!(Numbers::of(&[none]), Numbers::default());
}

/// 4
#[test]
fn every_face_has_room_for_its_numbers() {
    on_ui(|| {
        for (size, faces, watching, chat, full) in [
            ((972.0, 656.0), 1, false, true, false),
            ((972.0, 656.0), 3, false, true, false),
            ((760.0, 560.0), 7, false, true, false),
            ((760.0, 560.0), 7, true, false, false),
            ((760.0, 560.0), 7, true, true, false),
            ((1280.0, 720.0), 7, true, false, true),
        ] {
            let at = format!("{size:?} {faces}명 화면 {watching} 채팅 {chat} 전체 {full}");
            let w = people(faces, 7 - faces);
            crate::full_view::wire(&w);
            w.window().set_size(LogicalSize::new(size.0, size.1));
            mine(&w, true);
            if watching {
                watch(&w);
            }
            w.set_chat_open(chat);
            if full {
                button(&w, "전체 화면");
                w.window().set_size(LogicalSize::new(size.0, size.1));
                skip(std::time::Duration::from_millis(400));
            }
            everyone(&w);
            let (faces_at, numbers_at) = (tiles(&w), shown(&w));
            // 가장 작은 창에서 일곱 명이 다 켜면 칸이 숫자보다 좁다. 그때는 얼굴만 보인다.
            let narrow = |t: &&Area| t.2 < 112.0;
            assert!(
                size.0 == 760.0 || !faces_at.iter().any(|t| narrow(&t)),
                "{at}"
            );
            let room: Vec<_> = faces_at.iter().filter(|t| !narrow(t)).collect();
            assert_eq!(numbers_at.len(), room.len(), "{at}");
            for (n, t) in numbers_at.iter().zip(room) {
                assert!(inside(*n, *t), "{at}: {n:?} {t:?}");
                assert!(n.0 - t.0 < 10.0 && n.1 - t.1 < 10.0, "{at}: 왼쪽 위");
            }
            for name in NAMES.iter().take(faces) {
                let t = tile(&w, name);
                let menu = area(&find(&w, &format!("{name} 메뉴")));
                let words = ElementHandle::find_by_accessible_label(&w, name)
                    .map(|e| area(&e))
                    .find(|e| inside(*e, t))
                    .unwrap();
                let Some(n) = numbers_at.iter().find(|n| inside(**n, t)) else {
                    continue;
                };
                assert!(apart(*n, words), "{at}: 이름 {n:?} {words:?}");
                // 메뉴는 가리킬 때 나온다. 둘 다 들어갈 자리가 없으면 숫자가 비켜 준다.
                let position = LogicalPosition::new(t.0 + t.2 / 2.0, t.1 + t.3 / 2.0);
                w.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                pump();
                let left = shown(&w).iter().any(|n| inside(*n, t));
                let gap = menu.0 - (n.0 + n.2);
                // 4px은 띄운다. 글꼴이 달라 딱 그쯤이면 어느 쪽이든 괜찮다.
                assert!(!left || gap >= 3.0, "{at}: 겹침 {n:?} {menu:?}");
                assert!(
                    left || gap <= 5.0,
                    "{at}: 자리가 있는데 없음 {n:?} {menu:?}"
                );
            }
            w.hide().unwrap();
        }
    });
}

/// 5, 6
#[test]
fn numbers_follow_the_setting_and_the_buttons() {
    on_ui(|| {
        let w = people(2, 0);
        crate::full_view::wire(&w);
        mine(&w, true);
        w.set_share_stats(SHARE.into());
        watch(&w);
        assert!(shown(&w).is_empty(), "아직 모르면 비운다");
        everyone(&w);
        assert_eq!(shown(&w).len(), 3);
        // 둘은 따로 켜고 끈다
        let seen = || (shown(&w).len(), shows(&w, SHARE));
        for (what, left) in [(SHARE_CHECK, (3, false)), (CAMERA_CHECK, (0, true))] {
            check(&w, what);
            assert_eq!(seen(), left, "{what}");
            check(&w, what);
            assert_eq!(seen(), (3, true), "{what}");
        }

        button(&w, "전체 화면");
        w.window().set_size(LogicalSize::new(1920.0, 1080.0));
        pump();
        assert_eq!(shown(&w).len(), 3);
        skip(std::time::Duration::from_secs(5));
        assert!(shown(&w).is_empty(), "버튼과 함께 사라진다");
        assert!(!no_tiles(&w), "얼굴은 남는다");
        let position = LogicalPosition::new(300.0, 300.0);
        w.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        pump();
        assert_eq!(shown(&w).len(), 3);
        w.hide().unwrap();
    });
}

/// 7, 8
#[test]
fn numbers_leave_with_the_face() {
    on_ui(|| {
        let w = people(2, 0);
        mine(&w, true);
        everyone(&w);
        assert_eq!(shown(&w).len(), 3);
        needs_drawing(&w);
        everyone(&w);
        assert!(!needs_drawing(&w), "그대로면 다시 그리지 않는다");

        // 가온이 끄고, 그 자리(1번)를 다솜이 쓴다
        set_peer_camera(&w, "가온", false);
        upsert_peer(&w, "다솜", "", true);
        set_peer_camera(&w, "다솜", true);
        show_as_face(&w, "다솜", 1);
        mine(&w, false);
        mine(&w, true);
        assert_eq!(shown(&w).len(), 1, "나래의 것만 남는다");
        // 늦게 온 숫자에 끈 사람이 있어도 보이지 않는다
        set_numbers(&w, &numbers("", &[("가온", TEXT), ("나래", TEXT)]));
        pump();
        assert_eq!(shown(&w).len(), 1);
        set_numbers(&w, &Numbers::default());
        pump();
        assert!(shown(&w).is_empty());
        w.hide().unwrap();
    });
}

/// 1, 2
#[test]
fn everyone_has_their_own_numbers() {
    on_ui(|| {
        let w = people(2, 0);
        mine(&w, true);
        let (me, one, two) = ("640×360 30fps", "1280×720 29fps", "480×270 15fps");
        set_numbers(&w, &numbers(me, &[("나래", two), ("가온", one)]));
        pump();
        for (name, text) in [("나", me), ("가온", one), ("나래", two)] {
            let mut found = ElementHandle::find_by_accessible_label(&w, text);
            let words = area(&found.next().expect(text));
            assert!(inside(words, tile(&w, name)), "{name}");
        }
        w.hide().unwrap();
    });
}

/// 10, 11, 12
#[test]
fn only_a_real_choice_is_remembered() {
    on_ui(|| {
        let dir = TempDir::new();
        let saved = || AppSettings::load(&dir.0).camera_stats;
        let theme = |theme| {
            let s = AppSettings::load(&dir.0);
            AppSettings { theme, ..s }.save(&dir.0);
        };
        // 고른 적이 없으면 켜져 있고, 켜 보거나 다른 것을 저장해도 고른 것이 되지 않는다
        for choice in [ThemeChoice::Dark, ThemeChoice::Light] {
            let w = open(&dir);
            assert_eq!(shown(&w).len(), 3);
            w.hide().unwrap();
            theme(choice);
            assert_eq!(saved(), None);
        }
        for on in [false, true] {
            let w = open(&dir);
            assert_eq!(check(&w, CAMERA_CHECK), on);
            assert_eq!(saved(), Some(on));
            let kept = AppSettings::load(&dir.0).theme;
            assert_eq!(kept, ThemeChoice::Light, "다른 설정은 그대로다");
            w.hide().unwrap();
            theme(ThemeChoice::Dark);
            theme(ThemeChoice::Light);
            let again = open(&dir);
            assert_eq!(shown(&again).len(), if on { 3 } else { 0 });
            assert_eq!(saved(), Some(on));
            again.hide().unwrap();
        }
    });
}
