//! 얼굴이 자리를 얻고 내놓는 일, 켜기 전에 내 모습 보기 시험 (이슈 #198).

use std::sync::atomic::{AtomicU32, Ordering};

use jojal_core::camera::CameraInfo;
use jojal_core::video::{FacePattern, I420Buffer};
use slint::ComponentHandle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::*;
use crate::call::{remove_peer, set_peer_secure, set_peer_sharing, upsert_peer};
use crate::testing::{
    find, find_all, needs_drawing, on_ui, pump, shows, wait_until, window, TempDir,
};

mod numbers;
mod view;

/// 한 가지 밝기로 채운 얼굴 한 장.
fn face(luma: u8, width: u32, height: u32) -> Picture {
    let mut buffer = I420Buffer::new(width, height);
    let (y, u, v) = buffer.data_mut();
    y.fill(luma);
    u.fill(128);
    v.fill(128);
    Picture::new(Box::new(buffer), false)
}

fn names(m: slint::ModelRc<PeerItem>) -> Vec<String> {
    m.iter().map(|p| p.name.to_string()).collect()
}

fn seated(w: &AppWindow) -> (Vec<String>, Vec<String>) {
    (names(w.get_faces()), names(w.get_sitting()))
}

fn picture_size(w: &AppWindow, place: i32) -> (u32, u32) {
    let image = w.get_face_pictures().row_data(place as usize);
    let size = image.unwrap_or_default().size();
    (size.width, size.height)
}

fn call(people: &[&str]) -> (AppWindow, Arc<Faces>) {
    let w = window();
    w.set_call_phase("in-call".into());
    w.set_chat_ready(true);
    for n in people {
        upsert_peer(&w, n, "", true);
    }
    let faces = Faces::new(w.as_weak());
    w.show().unwrap();
    pump();
    (w, faces)
}

fn turn(w: &AppWindow, faces: &Faces, name: &str, on: bool) {
    faces.turned(name, on);
    set_peer_camera(w, name, on);
    pump();
}

fn arrive(faces: &Arc<Faces>, name: &str) {
    faces.friend(name, |gpu| {
        assert!(!gpu);
        face(200, 64, 36)
    });
    pump();
}

#[test]
fn a_friend_leaves_the_wire_with_the_first_picture() {
    on_ui(|| {
        let (w, faces) = call(&["가온", "나래"]);
        assert_eq!(seated(&w), (vec![], vec!["가온".into(), "나래".into()]));
        assert!(!w.get_any_camera());
        // 켜기 전에 온 장면은 쓰지 않는다
        arrive(&faces, "나래");
        assert!(w.get_faces().row_count() == 0);
        turn(&w, &faces, "나래", true);
        assert!(w.get_any_camera());
        assert_eq!(w.get_faces().row_count(), 0, "첫 장면 전에는 새로 보인다");
        arrive(&faces, "나래");
        assert_eq!(seated(&w), (vec!["나래".into()], vec!["가온".into()]));
        let place = w.get_faces().row_data(0).unwrap().face;
        assert_eq!(picture_size(&w, place), (64, 36));
        // 다른 소식이 와도 얼굴은 그대로다
        set_peer_sharing(&w, "나래", true);
        upsert_peer(&w, "나래", "", true);
        let still = w.get_faces().row_data(0).unwrap();
        assert!(still.sharing && still.face == place);

        // 끄면 바로 새로 돌아가고, 마지막 장면은 남지 않는다. 늦게 온 장면은 버린다.
        turn(&w, &faces, "나래", false);
        assert_eq!(seated(&w).0.len(), 0);
        assert_eq!(picture_size(&w, place), (0, 0));
        arrive(&faces, "나래");
        faces.turned("나래", true);
        arrive(&faces, "나래");
        assert_eq!(seated(&w).0.len(), 0, "화면이 켰다는 소식을 아직 못 받음");
        assert_eq!(picture_size(&w, place), (0, 0));
        assert!(!w.get_any_camera());
    });
}

#[test]
fn everyone_has_their_own_place_and_gives_it_back() {
    on_ui(|| {
        let all = ["가", "나", "다", "라", "마", "바", "사"];
        let (w, faces) = call(&all);
        for n in all {
            turn(&w, &faces, n, true);
            arrive(&faces, n);
        }
        let mut places: Vec<_> = w.get_faces().iter().map(|p| p.face).collect();
        places.sort();
        assert_eq!(places, [1, 2, 3, 4, 5, 6, 7], "0번은 나");
        let of = |n: &str| w.get_faces().iter().find(|p| p.name == n).unwrap().face;
        let third = of("다");
        faces.leave("다");
        remove_peer(&w, "다");
        assert_eq!(w.get_faces().row_count(), 6);
        upsert_peer(&w, "아", "", true);
        turn(&w, &faces, "아", true);
        arrive(&faces, "아");
        assert_eq!(of("아"), third);
        // 통화가 끝나면 모두 비운다
        faces.clear();
        arrive(&faces, "가");
        for n in ["가", "나"] {
            upsert_peer(&w, n, "", true);
        }
        turn(&w, &faces, "나", true);
        arrive(&faces, "나");
        assert_eq!(of("나"), 1);
    });
}

#[test]
fn news_that_changes_nothing_draws_nothing() {
    on_ui(|| {
        let (w, faces) = call(&["가온", "나래"]);
        turn(&w, &faces, "나래", true);
        arrive(&faces, "나래");
        w.set_status_text("".into());
        needs_drawing(&w);
        assert!(!needs_drawing(&w));
        // 몇 초마다 도는 일들
        set_peer_secure(&w, "나래", false);
        set_peer_camera(&w, "나래", true);
        report_view(&w);
        pump();
        assert!(!needs_drawing(&w), "같은 소식");
        set_peer_sharing(&w, "나래", true);
        pump();
        assert!(needs_drawing(&w));
    });
}

// ── 켜기 전에 내 모습 보기 ──

/// 시험용 카메라. 이름표에 따라 켜지거나 안 켜진다.
fn cameras() -> Vec<CameraInfo> {
    ["첫째", "둘째", "막힘", "바쁨"]
        .map(|n| CameraInfo {
            id: format!("id-{n}"),
            name: n.into(),
        })
        .to_vec()
}

fn target(id: Option<String>) -> Result<CameraTarget, CameraProblem> {
    let person = match id.as_deref() {
        None | Some("id-첫째") => 1,
        Some("id-둘째") => 5,
        Some("id-막힘") => return Err(CameraProblem::NoPermission),
        _ => return Err(CameraProblem::Busy),
    };
    Ok(CameraTarget::Pattern {
        width: 640,
        height: 360,
        person,
    })
}

const FAKE: Source = Source {
    list: cameras,
    target,
};

struct Rig {
    w: AppWindow,
    commands: UnboundedReceiver<UiCommand>,
    dir: TempDir,
    faces: Arc<Faces>,
}

fn rig(source: Source) -> Rig {
    let (w, faces) = call(&["가온"]);
    let (tx, commands) = unbounded_channel();
    let dir = TempDir::new();
    wire_source(&w, &tx, faces.clone(), &dir.0, source);
    Rig {
        w,
        commands,
        dir,
        faces,
    }
}

/// 보이는 창은 Slint가 붙잡고 있으니 닫아 준다. 그러지 않으면 카메라가 다음 시험까지 돈다.
impl Drop for Rig {
    fn drop(&mut self) {
        self.w.hide().unwrap();
    }
}

impl Rig {
    fn ready(&self) {
        wait_until("내 모습", || self.w.get_camera_ready());
    }

    fn started(&mut self) -> Option<jojal_core::camera::Camera> {
        while let Ok(command) = self.commands.try_recv() {
            if let UiCommand::StartCamera(camera) = command {
                return Some(camera);
            }
        }
        None
    }
}

#[test]
fn i_see_myself_before_anyone_else_does() {
    on_ui(|| {
        let mut r = rig(FAKE);
        assert!(!r.w.get_camera_on() && !r.w.get_camera_sheet_open());
        find(&r.w, "카메라").invoke_accessible_default_action();
        pump();
        assert!(r.w.get_camera_sheet_open());
        assert!(!find(&r.w, "카메라 켜기").accessible_enabled().unwrap());
        r.ready();
        pump();
        assert_eq!(picture_size(&r.w, 0), (640, 360));
        let listed: Vec<_> = r.w.get_cameras().iter().collect();
        assert_eq!(listed, ["첫째", "둘째", "막힘", "바쁨"]);
        assert_eq!(r.w.get_camera_index(), 0);
        assert!(r.started().is_none(), "켜기 전에는 나가지 않는다");
        assert!(!r.w.get_camera_on());

        find(&r.w, "카메라 켜기").invoke_accessible_default_action();
        assert!(!r.w.get_camera_sheet_open());
        let camera = r.started().expect("보던 카메라를 그대로 켠다");
        let before = camera.frames();
        assert!(before > 0);
        // 켜진 뒤에도 내 모습이 이어진다
        set_mine(&r.w, true);
        wait_until("이어서 찍힘", || camera.frames() > before + 2);
        assert!(r.w.get_camera_on() && r.w.get_any_camera());
        assert_eq!(find_all(&r.w, "나, 카메라 켬").len(), 1);
        gpu_video::clear(&r.w, Place::Face(0));
        wait_until("이어서 보임", || picture_size(&r.w, 0) == (640, 360));

        // 켜져 있으면 한 번 눌러 끈다
        find(&r.w, "카메라 끄기").invoke_accessible_default_action();
        let stop = std::iter::from_fn(|| r.commands.try_recv().ok())
            .any(|c| matches!(c, UiCommand::StopCamera));
        assert!(stop && !r.w.get_camera_sheet_open());
        drop(camera);
        set_mine(&r.w, false);
        pump();
        assert_eq!(picture_size(&r.w, 0), (0, 0), "마지막 모습은 남지 않는다");
        assert!(!r.w.get_any_camera());
    });
}

#[test]
fn my_picture_is_a_mirror() {
    on_ui(|| {
        let r = rig(FAKE);
        r.w.invoke_toggle_camera();
        r.ready();
        let image = r.w.get_face_pictures().row_data(0).unwrap();
        let shown = image.to_rgba8().unwrap();
        let mut pattern = FacePattern::new(640, 360, 30, 1);
        let same = (0..300).any(|_| {
            let mut plain = pattern.next_frame();
            let flipped = mirrored(&mut plain, 360);
            let Picture::Rgba(rgba) = Picture::new(Box::new(flipped), false) else {
                unreachable!()
            };
            rgba.as_bytes() == shown.as_bytes()
        });
        assert!(same, "찍힌 장면을 좌우로 뒤집은 것");
    });
}

#[test]
fn another_camera_is_remembered() {
    on_ui(|| {
        let mut r = rig(FAKE);
        r.w.invoke_toggle_camera();
        r.ready();
        r.w.invoke_pick_camera(1);
        assert!(!r.w.get_camera_ready(), "새 카메라를 기다린다");
        assert_eq!(picture_size(&r.w, 0), (0, 0));
        r.ready();
        assert_eq!(r.w.get_camera_index(), 1);
        assert_eq!(AppSettings::load(&r.dir.0).camera, "id-둘째");
        r.w.invoke_cancel_camera();
        assert!(!r.w.get_camera_sheet_open() && r.started().is_none());
        pump();
        assert_eq!(picture_size(&r.w, 0), (0, 0));
        // 다음에 열면 그 카메라다
        r.w.invoke_toggle_camera();
        r.ready();
        assert_eq!(r.w.get_camera_index(), 1);
        // 빠르게 여러 번 바꿔도 마지막 것만 남는다
        for i in [0, 2, 1, 0] {
            r.w.invoke_pick_camera(i);
        }
        r.ready();
        assert_eq!(
            (r.w.get_camera_index(), r.w.get_camera_problem().as_str()),
            (0, "")
        );
    });
}

#[test]
fn a_camera_that_is_gone_gives_way_to_the_first_one() {
    on_ui(|| {
        let r = rig(FAKE);
        AppSettings {
            camera: "id-뽑힘".into(),
            ..AppSettings::default()
        }
        .save(&r.dir.0);
        r.w.invoke_toggle_camera();
        r.ready();
        assert_eq!(r.w.get_camera_index(), 0);
    });
}

#[test]
fn late_news_of_an_earlier_camera_is_dropped() {
    static OPENING: AtomicU32 = AtomicU32::new(0);
    static GO_ON: AtomicU32 = AtomicU32::new(0);
    fn slow(id: Option<String>) -> Result<CameraTarget, CameraProblem> {
        if id.as_deref() == Some("id-막힘") {
            OPENING.store(1, Ordering::SeqCst);
            while GO_ON.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
        }
        target(id)
    }
    on_ui(|| {
        let r = rig(Source {
            target: slow,
            ..FAKE
        });
        r.w.invoke_toggle_camera();
        r.ready();
        r.w.invoke_pick_camera(2);
        wait_until("여는 중", || OPENING.load(Ordering::SeqCst) == 1);
        // 여는 사이에 다른 카메라를 고른다
        r.w.invoke_pick_camera(1);
        GO_ON.store(1, Ordering::SeqCst);
        r.ready();
        assert_eq!(r.w.get_camera_problem(), "");
        assert_eq!(r.w.get_camera_index(), 1);
    });
}

#[test]
fn a_camera_that_does_not_open_says_why_and_the_call_goes_on() {
    on_ui(|| {
        let mut r = rig(FAKE);
        r.w.invoke_toggle_camera();
        r.ready();
        r.w.invoke_pick_camera(2);
        wait_until("까닭", || r.w.get_camera_problem() != "");
        pump();
        assert!(shows(&r.w, "카메라를 쓸 수 없어요"));
        assert!(shows(
            &r.w,
            "시스템 설정에서 Jojal에 카메라를 허용해 주세요."
        ));
        assert!(!r.w.get_camera_ready());
        r.w.invoke_start_camera();
        assert!(r.w.get_camera_sheet_open() && r.started().is_none());
        // 리눅스에는 열어 줄 설정이 없다
        assert_eq!(r.w.get_camera_can_allow(), settings_address().is_some());
        r.w.invoke_pick_camera(3);
        wait_until("다른 까닭", || {
            r.w.get_camera_problem() == "다른 앱이 카메라를 쓰고 있어요"
        });
        assert!(!r.w.get_camera_can_allow() && r.w.get_camera_hint() == "");
        r.w.invoke_pick_camera(0);
        r.ready();
        assert_eq!(r.w.get_camera_problem(), "");
        assert_eq!(r.w.get_call_phase(), "in-call");
    });
}

#[test]
fn a_permission_given_in_the_settings_is_noticed() {
    static OPENED: AtomicU32 = AtomicU32::new(0);
    fn later(_: Option<String>) -> Result<CameraTarget, CameraProblem> {
        match OPENED.fetch_add(1, Ordering::Relaxed) {
            0 => Err(CameraProblem::NoPermission),
            _ => target(None),
        }
    }
    on_ui(|| {
        let r = rig(Source {
            target: later,
            ..FAKE
        });
        r.w.invoke_toggle_camera();
        wait_until("까닭", || r.w.get_camera_problem() != "");
        // 설정에서 돌아오면 창이 다시 앞으로 온다
        returned(&r.w);
        r.ready();
        returned(&r.w);
        pump();
        assert!(r.w.get_camera_ready(), "켜진 카메라는 건드리지 않는다");
        assert_eq!(OPENED.load(Ordering::Relaxed), 2);
    });
}

#[test]
fn without_a_camera_the_sheet_says_so() {
    on_ui(|| {
        let none = Source {
            list: Vec::new,
            target: |_| Err(CameraProblem::NoCamera),
        };
        let r = rig(none);
        r.w.invoke_toggle_camera();
        wait_until("까닭", || {
            r.w.get_camera_problem() == "연결된 카메라가 없어요"
        });
        assert_eq!(r.w.get_cameras().row_count(), 0);
        // 통화가 끝나면 창도 닫힌다
        r.w.set_call_phase("idle".into());
        pump();
        assert!(!r.w.get_camera_sheet_open());
    });
}

#[test]
fn closing_the_window_turns_the_camera_off() {
    on_ui(|| {
        let r = rig(FAKE);
        r.w.invoke_toggle_camera();
        r.ready();
        // 켜진 카메라는 얼굴 자리를 붙잡고 있다.
        let faces = Arc::downgrade(&r.faces);
        drop(r);
        wait_until("카메라 놓음", || faces.strong_count() == 0);
    });
}

#[test]
fn the_same_problem_has_the_same_words_everywhere() {
    for (problem, stopped) in [
        (CameraProblem::Unplugged, "카메라 연결이 끊겼어요"),
        (CameraProblem::Busy, "다른 앱이 카메라를 쓰고 있어요"),
        (CameraProblem::Other("0x1".into()), "카메라가 멈췄어요"),
    ] {
        assert_eq!(stopped_text(&problem), stopped);
    }
    assert_eq!(
        problem_text(&CameraProblem::Other("0x1".into())),
        ("카메라를 켜지 못했어요", "")
    );
}

#[test]
fn friends_are_told_how_large_i_draw_them() {
    assert_eq!(view_pixels(180.0, 2.0, false), 360);
    assert_eq!(view_pixels(180.4, 1.0, false), 180);
    assert_eq!(view_pixels(180.0, 2.0, true), 0, "창을 내리면 보지 않는다");
    on_ui(|| {
        let mut r = rig(FAKE);
        let mut last = || {
            pump();
            let all = std::iter::from_fn(|| r.commands.try_recv().ok());
            all.filter_map(|c| match c {
                UiCommand::SetFaceView(px) => Some(px),
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        report_view(&r.w);
        let first = last();
        assert!(
            first.last().is_some_and(|px| *px > 200),
            "켠 사람이 없어도 안다: {first:?}"
        );
        report_view(&r.w);
        assert_eq!(last(), [0u32; 0], "같으면 말하지 않는다");
        r.w.window()
            .set_size(slint::LogicalSize::new(1400.0, 1000.0));
        assert!(last().last() > first.last());
        // 화면을 볼 때 얼굴을 숨기면 받지 않는다
        r.w.set_remote_sharing(true);
        assert!(last().last().is_some_and(|px| *px > 0));
        r.w.set_faces_hidden(true);
        assert_eq!(last(), [0]);
        r.w.set_faces_hidden(false);
        assert_eq!(last().len(), 1);
        r.w.set_call_phase("idle".into());
        assert_eq!(last(), [0]);
    });
}

#[test]
fn my_own_picture_is_not_worked_on_when_nobody_sees_it() {
    // (창을 켰는지, 친구 얼굴의 높이, 창을 내렸는지)
    assert_eq!(my_height(true, 0.0, false), PREVIEW_HEIGHT);
    assert_eq!(my_height(false, 200.0, false), TILE_HEIGHT);
    assert_eq!(my_height(false, 0.0, false), 0);
    assert_eq!(my_height(true, 200.0, true), 0);
}
