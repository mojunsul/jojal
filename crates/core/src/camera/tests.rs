use super::*;
use std::sync::mpsc;

const WAIT: Duration = Duration::from_secs(10);

fn pattern(width: u32, height: u32) -> CameraTarget {
    CameraTarget::Pattern {
        width,
        height,
        person: 3,
    }
}

/// 한 가지 색으로 채운 NV12.
struct Nv12(u32, u32, u32, Vec<u8>, Vec<u8>);

impl Nv12 {
    fn new(w: u32, h: u32, stride: u32, (y, u, v): (u8, u8, u8)) -> Self {
        // 줄 끝의 남는 자리는 다른 값으로 채워, 읽으면 티가 나게 한다.
        let mut luma = vec![255; (stride * h) as usize];
        let mut chroma = vec![255; (stride * h.div_ceil(2)) as usize];
        for row in luma.chunks_mut(stride as usize) {
            row[..w as usize].fill(y);
        }
        for row in chroma.chunks_mut(stride as usize) {
            for pair in row[..w as usize].chunks_mut(2) {
                pair.copy_from_slice(&[u, v]);
            }
        }
        Self(w, h, stride, luma, chroma)
    }

    fn frame(&self) -> Frame<'_> {
        Frame {
            width: self.0,
            height: self.1,
            y: &self.3,
            stride_y: self.2,
            uv: &self.4,
            stride_uv: self.2,
        }
    }
}

#[test]
fn pictures_keep_their_colors_and_shape() {
    for (w, h, stride, out) in [
        (640, 480, 640, (640, 480)),
        (1280, 720, 1344, (1280, 720)),
        // 더 크면 비율을 지키며 720p 안으로
        (1920, 1080, 1920, (1280, 720)),
        (1600, 1200, 1600, (960, 720)),
    ] {
        let i420 = convert(&Nv12::new(w, h, stride, (90, 60, 200)).frame());
        assert_eq!((i420.width(), i420.height()), out, "{w}x{h}");
        let (sy, su, sv) = i420.strides();
        let (y, u, v) = i420.data();
        for (plane, stride, value, w, h) in [
            (y, sy, 90, out.0, out.1),
            (u, su, 60, out.0 / 2, out.1 / 2),
            (v, sv, 200, out.0 / 2, out.1 / 2),
        ] {
            for row in plane.chunks(stride as usize).take(h as usize) {
                assert!(row[..w as usize].iter().all(|p| p.abs_diff(value) <= 1));
            }
        }
    }
}

#[test]
fn a_sixty_fps_camera_is_halved_evenly() {
    let count = |gaps: &[u64], secs: u64| {
        let (t0, mut at, mut pace, mut n) = (Instant::now(), 0, Pace::new(30), 0);
        for gap in gaps.iter().cycle() {
            if at >= secs * 1_000_000 {
                break;
            }
            n += pace.take(t0 + Duration::from_micros(at)) as u32;
            at += gap;
        }
        n
    };
    assert_eq!(count(&[16_667], 2), 60);
    // 30장짜리는 간격이 흔들려도 버리지 않는다
    assert_eq!(count(&[33_333], 2), 61);
    assert_eq!(count(&[28_000, 38_667], 2), 60);
    assert_eq!(count(&[66_667], 3), 45, "느린 카메라는 있는 대로");
}

#[test]
fn a_preview_starts_with_a_picture_and_ends_when_dropped() {
    let (tx, rx) = mpsc::channel();
    let camera = Camera::open(
        pattern(640, 360),
        move |f| {
            let _ = tx.send((f.width(), f.height(), FacePattern::person_of(&f)));
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(camera.size(), (640, 360), "열리면 크기를 안다");
    assert!(camera.frames() >= 1);
    for _ in 0..3 {
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), (640, 360, Some(3)));
    }
    drop(camera);
    // 버린 뒤에는 보내는 쪽이 사라져 통로가 닫힌다
    while rx.try_recv().is_ok() {}
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn a_large_camera_is_never_sent_larger_than_720p() {
    let (tx, rx) = mpsc::channel();
    let camera = Camera::open(
        pattern(1920, 1080),
        move |f| {
            let _ = tx.send((f.width(), f.height()));
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), (1280, 720));
    assert_eq!(camera.size(), (1280, 720));
}

#[tokio::test]
async fn nothing_goes_to_the_call_until_it_is_connected() {
    use libwebrtc::video_source::VideoResolution;
    let source = NativeVideoSource::new(VideoResolution::default(), false);
    let (tx, rx) = mpsc::channel();
    let camera = Camera::open(
        pattern(320, 180),
        move |_| {
            let _ = tx.send(());
        },
        |_| {},
    )
    .unwrap();
    let has_call = |c: &Camera| c.shared.sinks().call.is_some();
    rx.recv_timeout(WAIT).unwrap();
    assert!(!has_call(&camera));
    camera.send_to(source, |_| {});
    assert!(has_call(&camera));
    // 이어 준 뒤에도 미리 보기는 끊기지 않는다
    while rx.try_recv().is_ok() {}
    rx.recv_timeout(WAIT).unwrap();
}

#[test]
fn the_call_hears_when_the_camera_stops() {
    let problems = || {
        let (tx, rx) = mpsc::channel();
        (move |p: CameraProblem| tx.send(p).unwrap(), rx)
    };
    let ((to_app, app), (to_call, call)) = (problems(), problems());
    let camera = Camera::open(pattern(320, 180), |_| {}, to_app).unwrap();
    camera.shared.stopped(CameraProblem::Unplugged);
    assert_eq!(app.try_recv(), Ok(CameraProblem::Unplugged));
    camera.shared.stopped(CameraProblem::Busy);
    assert!(app.try_recv().is_err(), "한 번만 알린다");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _inside = runtime.enter();
    let source = NativeVideoSource::new(Default::default(), false);
    camera.send_to(source, to_call);
    camera.shared.stopped(CameraProblem::Unplugged);
    assert_eq!(call.try_recv(), Ok(CameraProblem::Unplugged));
    assert!(app.try_recv().is_err());
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn a_missing_camera_says_why() {
    let got = Camera::open(CameraTarget::Device(None), |_| {}, |_| {});
    assert!(matches!(got, Err(CameraProblem::Other(_))));
}

#[test]
fn my_own_picture_is_a_smaller_mirror() {
    let mut face = I420Buffer::new(8, 4);
    {
        let (sy, su, _) = face.strides();
        let (y, u, v) = face.data_mut();
        for row in 0..4 {
            for x in 0..8 {
                y[row * sy as usize + x] = (row * 10 + x) as u8;
            }
        }
        for row in 0..2 {
            for x in 0..4 {
                u[row * su as usize + x] = (100 + row * 10 + x) as u8;
            }
        }
        v.fill(7);
    }
    let out = mirrored(&mut face, 4);
    let (y, u, v) = out.data();
    let (sy, su, _) = out.strides();
    assert_eq!(y[..8], [7, 6, 5, 4, 3, 2, 1, 0]);
    assert_eq!(y[3 * sy as usize..][..8], [37, 36, 35, 34, 33, 32, 31, 30]);
    assert_eq!(u[su as usize..][..4], [113, 112, 111, 110]);
    assert_eq!(v[0], 7);
    let mut large = I420Buffer::new(1280, 720);
    let out = mirrored(&mut large, 540);
    assert_eq!((out.width(), out.height()), (960, 540));
}
