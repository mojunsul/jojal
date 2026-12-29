use super::*;
use std::sync::Mutex;
use std::time::Instant;

fn wanted() -> Wanted {
    Wanted {
        id: None,
        width: 1280,
        height: 720,
        fps: 30,
    }
}

fn shape(width: u32, height: u32, fps: f64, packed: bool) -> Shape {
    Shape {
        width,
        height,
        fps,
        packed,
    }
}

fn pick(shapes: &[Shape]) -> Shape {
    shapes[choose(shapes, &wanted()).unwrap()]
}

#[test]
fn a_smooth_picture_beats_an_uncompressed_one() {
    // 흔한 USB 카메라: 720p를 그대로 보내면 10장, 압축하면 30장
    let raw = shape(1280, 720, 10.0, false);
    let mjpeg = shape(1280, 720, 30.0, true);
    let small = shape(640, 480, 30.0, false);
    assert_eq!(pick(&[raw, mjpeg, small]), mjpeg);
    assert_eq!(pick(&[small, mjpeg, raw]), mjpeg);
}

#[test]
fn the_same_size_without_compression_costs_less() {
    let raw = shape(1280, 720, 30.0, false);
    let mjpeg = shape(1280, 720, 30.0, true);
    assert_eq!(pick(&[mjpeg, raw]), raw);
    // 60장까지 필요 없다
    assert_eq!(pick(&[shape(1280, 720, 60.0, true), raw]), raw);
}

#[test]
fn the_smallest_shape_that_is_large_enough_is_used() {
    let hd = shape(1280, 720, 30.0, true);
    let full = shape(1920, 1080, 30.0, false);
    let four_k = shape(3840, 2160, 30.0, true);
    assert_eq!(pick(&[four_k, full, hd]), hd);
    assert_eq!(pick(&[four_k, full]), full);
    // 720p가 없고 세로만 같은 4:3이 있으면 그것도 충분하다
    let square = shape(960, 720, 30.0, false);
    assert_eq!(pick(&[full, square]), square);
    assert_eq!(pick(&[square, hd]), hd, "넓은 쪽을 먼저 쓴다");
}

#[test]
fn a_small_camera_uses_its_largest_shape() {
    let vga = shape(640, 480, 30.0, false);
    let tiny = shape(320, 240, 30.0, false);
    assert_eq!(pick(&[tiny, vga]), vga);
    // 모두 느리면 가장 덜 끊기는 것
    let slow = shape(1280, 720, 5.0, false);
    let slower = shape(1920, 1080, 2.0, false);
    let less_slow = shape(640, 480, 15.0, false);
    assert_eq!(pick(&[slower, slow, less_slow]), less_slow);
    assert_eq!(choose(&[], &wanted()), None);
}

#[test]
fn almost_thirty_is_thirty() {
    // 29.97장짜리를 느리다고 보지 않는다. 24장도 얼굴에는 충분하다.
    let ntsc = shape(1280, 720, 29.97, false);
    assert_eq!(pick(&[shape(640, 480, 30.0, false), ntsc]), ntsc);
    let film = shape(1280, 720, 24.0, false);
    assert_eq!(pick(&[shape(640, 480, 30.0, false), film]), film);
}

#[test]
fn every_problem_says_something_different() {
    let all = [
        Problem::NoPermission,
        Problem::NoCamera,
        Problem::Busy,
        Problem::Unplugged,
        Problem::Other("0x1".into()),
    ]
    .map(|p| p.to_string());
    for (i, a) in all.iter().enumerate() {
        assert!(!a.is_empty());
        assert!(all[i + 1..].iter().all(|b| a != b), "{a}");
    }
    assert!(all[4].contains("0x1"));
}

const LUMA: [u8; 4 * 2] = [16; 8];
const CHROMA: [u8; 4] = [128; 4];

fn small() -> Frame<'static> {
    Frame {
        width: 4,
        height: 2,
        y: &LUMA,
        stride_y: 4,
        uv: &CHROMA,
        stride_uv: 4,
    }
}

#[test]
fn a_frame_shorter_than_its_size_is_not_whole() {
    assert!(small().is_whole());
    assert!(!Frame {
        height: 3,
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        y: &LUMA[..7],
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        uv: &CHROMA[..3],
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        stride_y: 3,
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        stride_uv: 2,
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        width: 0,
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        height: 0,
        ..small()
    }
    .is_whole());
    // 마지막 줄은 줄 간격만큼 다 차 있지 않아도 된다
    let y = [0u8; 16 + 4];
    assert!(Frame {
        y: &y,
        stride_y: 16,
        ..small()
    }
    .is_whole());
    assert!(!Frame {
        y: &y[..19],
        stride_y: 16,
        ..small()
    }
    .is_whole());
}

type Seen = Arc<Mutex<Vec<String>>>;

fn listeners() -> (Seen, OnFrame, OnStopped) {
    let seen = Seen::default();
    let (a, b) = (seen.clone(), seen.clone());
    (
        seen,
        Box::new(move |f| a.lock().unwrap().push(format!("{}x{}", f.width, f.height))),
        Box::new(move |p| b.lock().unwrap().push(format!("{p:?}"))),
    )
}

#[test]
fn starting_waits_for_the_first_picture() {
    let (seen, on_frame, on_stopped) = listeners();
    let let_go = Arc::new(AtomicBool::new(false));
    let gone = let_go.clone();
    let stream = CameraStream::with(on_frame, on_stopped, move |s| {
        std::thread::sleep(Duration::from_millis(50));
        while !s.stopping() {
            s.frame(small());
            std::thread::sleep(Duration::from_millis(1));
        }
        gone.store(true, Ordering::SeqCst);
    })
    .unwrap();
    assert_eq!(
        seen.lock().unwrap()[0],
        "4x2",
        "첫 장면이 온 다음에 돌아온다"
    );
    drop(stream);
    assert!(
        let_go.load(Ordering::SeqCst),
        "버리면 카메라를 놓은 다음에 돌아온다"
    );
    let count = seen.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(20));
    let after = seen.lock().unwrap();
    assert_eq!(after.len(), count, "끈 뒤에는 장면이 오지 않는다");
    assert!(
        after.iter().all(|s| s == "4x2"),
        "내가 끄면 까닭을 알리지 않는다"
    );
}

#[test]
fn a_camera_that_does_not_start_says_why() {
    for problem in [Problem::Busy, Problem::NoCamera] {
        let (seen, on_frame, on_stopped) = listeners();
        let p = problem.clone();
        let got = CameraStream::with(on_frame, on_stopped, move |s| s.failed(p));
        assert_eq!(got.unwrap_err(), problem);
        assert!(seen.lock().unwrap().is_empty(), "까닭은 한 곳으로만 알린다");
    }
    // 아무 말 없이 끝나도 기다리고만 있지 않는다
    let (_, on_frame, on_stopped) = listeners();
    let started = Instant::now();
    let got = CameraStream::with(on_frame, on_stopped, |_| {});
    assert!(matches!(got, Err(Problem::Other(_))));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_camera_that_stops_later_says_why_once() {
    let (seen, on_frame, on_stopped) = listeners();
    let stream = CameraStream::with(on_frame, on_stopped, |s| {
        s.frame(small());
        s.failed(Problem::Unplugged);
        s.failed(Problem::Busy);
    })
    .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while seen.lock().unwrap().len() < 2 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(stream);
    assert_eq!(*seen.lock().unwrap(), ["4x2", "Unplugged"]);
}

#[test]
fn broken_pictures_are_not_passed_on() {
    let (seen, on_frame, on_stopped) = listeners();
    let stream = CameraStream::with(on_frame, on_stopped, |s| {
        s.frame(Frame {
            height: 200,
            ..small()
        });
        s.frame(small());
    })
    .unwrap();
    drop(stream);
    assert_eq!(*seen.lock().unwrap(), ["4x2"]);
}

#[test]
fn a_picture_that_comes_after_closing_is_not_passed_on() {
    let (seen, on_frame, on_stopped) = listeners();
    let stream = CameraStream::with(on_frame, on_stopped, |s| {
        s.frame(small());
        while !s.stopping() {
            std::thread::yield_now();
        }
        s.frame(small());
    })
    .unwrap();
    drop(stream);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_stuck_driver_does_not_hold_the_app() {
    let (_, on_frame, on_stopped) = listeners();
    let stream = CameraStream::with(on_frame, on_stopped, |s| {
        s.frame(small());
        std::thread::sleep(Duration::from_secs(8));
    })
    .unwrap();
    let started = Instant::now();
    drop(stream);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

/// 진짜 카메라로 켜 본다. 카메라가 있는 컴퓨터에서 `JOJAL_CAMERA_TEST=1`로 돌린다.
#[test]
fn real_camera() {
    let cameras = list();
    println!("카메라: {cameras:?}");
    if std::env::var_os("JOJAL_CAMERA_TEST").is_none() {
        return;
    }
    let (seen, on_frame, on_stopped) = listeners();
    let stream = CameraStream::start(wanted(), on_frame, on_stopped).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    drop(stream);
    let seen = seen.lock().unwrap();
    println!("3초 동안 {}장, 크기 {}", seen.len(), seen[0]);
    assert!(seen.len() > 20);
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn other_systems_have_no_camera() {
    assert_eq!(list(), Ok(vec![]));
    let (_, on_frame, on_stopped) = listeners();
    let got = CameraStream::start(wanted(), on_frame, on_stopped);
    assert!(matches!(got, Err(Problem::Other(_))));
}
