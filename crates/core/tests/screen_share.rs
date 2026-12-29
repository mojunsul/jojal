//! 통화 중 화면 공유: 시그널링 서버를 이 프로세스 안에서 띄우고, 두 친구가 연결된 뒤
//! 한쪽이 화면(시험 영상)을 공유하면 다른 쪽이 실제로 압축·전송·복호화된 프레임을 받는지 본다.
//!
//! 실제 화면 대신 프레임 번호가 찍힌 시험 영상을 보내므로 CI 러너에서도 돈다.

use std::sync::Arc;
use std::time::Duration;

use jojal_core::audio::{estimate_hz, peak, ToneGenerator};
use jojal_core::call::{
    start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteAudio, RemoteVideo,
};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::share_audio::SHARE_TEST_TONE_HZ;
use jojal_core::video::{rgba_len, write_rgba, I420Buffer, MovingWindow, TestPattern, VideoBuffer};
use jojal_core::Identity;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

async fn start_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    format!("ws://{addr}")
}

fn config(url: &str, room: &str) -> CallConfig {
    CallConfig {
        server_url: url.to_owned(),
        room: room.to_owned(),
        ice_servers: vec![],
        audio: AudioMode::Synthetic,
        share: Default::default(),
        hide_ip: false,
    }
}

fn friends_with(name: &str, id: &Identity) -> Friends {
    let mut f = Friends::default();
    f.add(name, id.public_key()).unwrap();
    f
}

fn pattern(width: u32, height: u32, fps: u32) -> CaptureConfig {
    CaptureConfig {
        target: CaptureTarget::TestPattern { width, height },
        fps,
        max_size: (1920, 1080),
        include_cursor: false,
        audio: false,
    }
}

struct Peer {
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    video: Option<RemoteVideo>,
    share_audio: Option<RemoteAudio>,
    log: Vec<String>,
}

impl Peer {
    async fn wait(&mut self, what: &str, secs: u64, pred: impl Fn(&CallEvent) -> bool) {
        let res = timeout(Duration::from_secs(secs), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                let hit = pred(&ev);
                match ev {
                    CallEvent::RemoteVideo { video: v, .. } => self.video = Some(v),
                    CallEvent::RemoteShareAudio { audio, .. } => self.share_audio = Some(audio),
                    _ => {}
                }
                if hit {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(
            matches!(res, Ok(true)),
            "{what} 대기 실패. 지금까지 이벤트: {:#?}",
            self.log
        );
    }
}

/// 받은 프레임을 `secs`초 동안 세고 (프레임 수, 번호를 읽은 수, 마지막 크기)를 돌려준다.
async fn watch(video: &mut RemoteVideo, secs: u64) -> (usize, usize, (u32, u32)) {
    let (mut got, mut read, mut size) = (0, 0, (0, 0));
    // 첫 장은 인코더가 뜨고 키프레임이 오기까지 느린 CI 기기(Mac)에서 몇 초 걸린다.
    // 첫 장을 10초까지 기다린 뒤부터 `secs`초 동안 센다.
    if let Ok(Some(frame)) = timeout(Duration::from_secs(10), video.next_frame()).await {
        got += 1;
        size = (frame.buffer.width(), frame.buffer.height());
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(frame)) = timeout(Duration::from_secs(2), video.next_frame()).await else {
            continue;
        };
        got += 1;
        let (w, h) = (frame.buffer.width(), frame.buffer.height());
        size = (w, h);
        let mut rgba = vec![0u8; rgba_len(w, h)];
        write_rgba(frame.buffer.as_ref(), &mut rgba);
        if TestPattern::read_counter(&rgba, w, h).is_some() {
            read += 1;
        }
    }
    (got, read, size)
}

/// 받은 공유 소리를 `secs`초 듣고 (소리 있는 10ms 조각 수, 주파수)를 돌려준다.
///
/// 주파수는 0.1초씩 잰 것의 가운데 값이다. 컴퓨터가 잠깐 얼면 libwebrtc가 빈 곳을 비슷한 소리로 메우는데,
/// 한꺼번에 재면 그 이은 자국까지 세어 높게 나온다 (0.25초씩 얼리면 660Hz가 708Hz, CI의 Mac에서 690Hz).
async fn listen(audio: &mut RemoteAudio, secs: u64) -> (usize, f32) {
    let mut loud = 0usize;
    let mut heard: Vec<i16> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(frame)) = timeout(Duration::from_secs(2), audio.next_frame()).await else {
            break;
        };
        if peak(&frame) > 1000 {
            loud += 1;
            heard.extend_from_slice(&frame);
        }
    }
    let mut hz: Vec<f32> = heard.chunks_exact(4_800).map(estimate_hz).collect();
    hz.sort_by(f32::total_cmp);
    (loud, hz.get(hz.len() / 2).copied().unwrap_or(0.0))
}

/// 영상 흐름(켜고 끄고 반대로) 시험에 쓸 코덱.
///
/// CI의 Mac 가상 머신은 붐빌 때 대역폭 추정이 0.4Mbps 아래로 떨어지면 VideoToolbox 하드웨어 인코더가
/// 몇 초씩 프레임을 내지 않는다 (같은 시험을 따로 돌리거나 공유를 10번 열고 닫아도 정상).
/// 흐름 시험은 우리 코드를 보는 것이라 Mac에서는 VP8로 돌리고, H.264 하드웨어 경로는
/// `full_hd_share_uses_the_right_codec_under_bitrate_cap`이 계속 본다.
fn flow_codec() -> jojal_core::quality::ShareCodec {
    if cfg!(target_os = "macos") {
        jojal_core::quality::ShareCodec::Vp8
    } else {
        jojal_core::quality::ShareCodec::Auto
    }
}

async fn connected_pair(room: &str) -> (Peer, Peer) {
    connected_pair_with(room, jojal_core::quality::ShareCodec::Auto).await
}

async fn connected_pair_with(room: &str, codec: jojal_core::quality::ShareCodec) -> (Peer, Peer) {
    let config = |url: &str, room: &str| {
        let mut c = config(url, room);
        c.share.codec = codec;
        c
    };
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let (ha, ea) = start_call(a_id.clone(), friends_with("비", &b_id), config(&url, room))
        .await
        .expect("A 시작");
    let (hb, eb) = start_call(
        b_id.clone(),
        friends_with("에이", &a_id),
        config(&url, room),
    )
    .await
    .expect("B 시작");
    let mut a = Peer {
        handle: ha,
        events: ea,
        video: None,
        share_audio: None,
        log: vec![],
    };
    let mut b = Peer {
        handle: hb,
        events: eb,
        video: None,
        share_audio: None,
        log: vec![],
    };
    a.wait("A 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    b.wait("B 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    (a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_starts_streams_and_stops() {
    let (mut a, mut b) = connected_pair_with("share-room", flow_codec()).await;

    // 공유 전에는 영상 자리만 있고 프레임은 오지 않는다.
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    // 제어 채널이 열릴 시간을 조금 준다 (열리기 전에 켜도 열릴 때 알려 주지만, 두 경로를 나눠 본다).
    b.wait("B 채팅 준비", 10, |e| {
        matches!(e, CallEvent::ChatReady { .. })
    })
    .await;
    {
        let video = b.video.as_mut().unwrap();
        let idle = timeout(Duration::from_millis(1500), video.next_frame()).await;
        assert!(idle.is_err(), "공유 전에는 프레임이 오면 안 됨");
    }

    // A가 공유를 켠다.
    a.handle.start_share(pattern(1280, 720, 30)).unwrap();
    assert!(a.handle.is_sharing());
    a.wait("A 공유 시작", 5, |e| {
        matches!(
            e,
            CallEvent::ShareStarted {
                width: 1280,
                height: 720
            }
        )
    })
    .await;
    b.wait(
        "B 공유 알림",
        10,
        |e| matches!(e, CallEvent::RemoteShare { name, sharing: true } if name == "에이"),
    )
    .await;

    let (got, read, size) = watch(b.video.as_mut().unwrap(), 4).await;
    println!("받은 프레임 {got}개, 번호 읽음 {read}개, 크기 {size:?}");
    // CI 가상 머신(특히 Mac, 디버그 빌드)은 느려서 흐름만 본다 (로컬에서는 4초에 110장 안팎).
    assert!(got >= 10, "4초에 프레임이 와야 함 ({got}개)");
    assert!(read > 0, "받은 프레임에서 번호를 읽지 못함");
    let counters = a.handle.share_counters().expect("공유 중이면 숫자가 있음");
    assert!(counters.frames >= 30, "보낸 쪽 캡처 숫자: {counters:?}");

    // A가 공유를 끈다.
    a.handle.stop_share();
    assert!(!a.handle.is_sharing());
    a.wait("A 공유 멈춤", 5, |e| {
        matches!(e, CallEvent::ShareStopped { reason: None })
    })
    .await;
    b.wait("B 공유 끝 알림", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: false, .. })
    })
    .await;

    // 반대로 B가 공유해도 A가 받는다 (양쪽 다 보낼 수 있는 자리).
    b.handle.start_share(pattern(640, 360, 15)).unwrap();
    a.wait("A 공유 알림", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    if a.video.is_none() {
        a.wait("A 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let (got, _, size) = watch(a.video.as_mut().unwrap(), 3).await;
    println!("A가 받은 프레임 {got}개, 크기 {size:?}");
    if got < 5 {
        // 실패할 때 원인을 보도록 양쪽 숫자를 남긴다 (인코더 이름, 보낸·버린 프레임 수).
        println!("B 통계: {:?}", b.handle.stats().await);
        println!("A 통계: {:?}", a.handle.stats().await);
    }
    assert!(got >= 5, "3초에 프레임이 와야 함 ({got}개)");

    b.handle.hang_up().await;
    a.wait("A 상대 나감", 10, |e| {
        matches!(e, CallEvent::PeerLeft { .. })
    })
    .await;
    a.handle.hang_up().await;
}

/// 소리를 켜고 공유하면 받는 쪽이 공유 소리 트랙에서 시험음을 듣고, 끄면 조용하다 (#155).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_sends_its_sound_on_its_own_track() {
    let (mut a, mut b) = connected_pair_with("share-audio-room", flow_codec()).await;
    if b.share_audio.is_none() {
        b.wait("B 공유 소리 자리", 10, |e| {
            matches!(e, CallEvent::RemoteShareAudio { .. })
        })
        .await;
    }
    b.wait("B 채팅 준비", 10, |e| {
        matches!(e, CallEvent::ChatReady { .. })
    })
    .await;

    // 소리를 끄고 공유하면 화면만 간다.
    let quiet = CaptureConfig {
        audio: false,
        ..pattern(640, 360, 15)
    };
    a.handle.start_share(quiet).unwrap();
    b.wait("B 공유 알림", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    let (loud, _) = listen(b.share_audio.as_mut().unwrap(), 2).await;
    assert_eq!(loud, 0, "소리를 끄고 공유했는데 소리가 옴");

    // 소리를 켜고 다시 공유하면 시험음이 간다.
    let with_sound = CaptureConfig {
        audio: true,
        ..pattern(640, 360, 15)
    };
    a.handle.start_share(with_sound).unwrap();
    let (loud, hz) = listen(b.share_audio.as_mut().unwrap(), 3).await;
    println!("공유 소리: 소리 있는 조각 {loud}개, {hz:.0}Hz");
    assert!(loud >= 100, "3초에 공유 소리가 와야 함 ({loud}개)");
    assert!(
        (hz - SHARE_TEST_TONE_HZ).abs() < 30.0,
        "시험음 높이가 아님: {hz}Hz"
    );
    assert!(
        !a.log.iter().any(|l| l.contains("Warning")),
        "시험음은 늘 보낼 수 있다: {:#?}",
        a.log
    );

    // 공유를 멈추면 소리도 멈춘다.
    a.handle.stop_share();
    a.wait("A 공유 멈춤", 5, |e| {
        matches!(e, CallEvent::ShareStopped { reason: None })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (loud, _) = listen(b.share_audio.as_mut().unwrap(), 2).await;
    assert!(loud <= 10, "공유를 멈췄는데 소리가 계속 옴 ({loud}개)");

    b.handle.hang_up().await;
    a.handle.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_started_before_connecting_is_announced() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let (ha, ea) = start_call(
        a_id.clone(),
        friends_with("비", &b_id),
        config(&url, "early-room"),
    )
    .await
    .unwrap();
    let mut a = Peer {
        handle: ha,
        events: ea,
        video: None,
        share_audio: None,
        log: vec![],
    };
    // 친구가 오기 전에 공유부터 켠다.
    a.handle.start_share(pattern(640, 360, 15)).unwrap();
    a.wait("A 공유 시작", 5, |e| {
        matches!(e, CallEvent::ShareStarted { .. })
    })
    .await;

    let (hb, eb) = start_call(
        b_id.clone(),
        friends_with("에이", &a_id),
        config(&url, "early-room"),
    )
    .await
    .unwrap();
    let mut b = Peer {
        handle: hb,
        events: eb,
        video: None,
        share_audio: None,
        log: vec![],
    };
    b.wait("B 공유 알림", 20, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let (got, _, _) = watch(b.video.as_mut().unwrap(), 3).await;
    assert!(got >= 5, "프레임이 와야 함 ({got}개)");
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_share_settings_fail_right_away() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Identity::generate().unwrap();
    let (ha, _ea) = start_call(a_id, friends_with("비", &b_id), config(&url, "bad-room"))
        .await
        .unwrap();
    let mut bad = pattern(640, 360, 30);
    bad.fps = 0;
    assert!(ha.start_share(bad).is_err());
    assert!(!ha.is_sharing());
    ha.hang_up().await;
}

/// 1080p 30fps 공유가 기본 설정(하드웨어 인코더가 있으면 H.264, 없으면 VP9, 3Mbps 상한)대로 오가는지 통계로 본다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_hd_share_uses_the_right_codec_under_bitrate_cap() {
    let (a, mut b) = connected_pair("hd-room").await;
    a.handle.start_share(pattern(1920, 1080, 30)).unwrap();
    b.wait("B 공유 알림", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    // 받는 쪽은 프레임을 계속 비워 줘야 한다.
    let mut video = b.video.take().unwrap();
    let drain = tokio::spawn(async move { while video.next_frame().await.is_some() {} });

    // 대역폭 추정이 올라갈 시간을 준 뒤, 비트레이트를 2초 간격으로 잰다.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let _ = a
        .handle
        .stats()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap_or_default()
        .stats;
    let _ = b
        .handle
        .stats()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap_or_default()
        .stats;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sa = a
        .handle
        .stats()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap_or_default()
        .stats;
    let sb = b
        .handle
        .stats()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap_or_default()
        .stats;
    println!("보내는 쪽: {:?}", sa.send_line());
    println!("받는 쪽: {:?}", sb.recv_line());
    let send = sa.video_send.expect("보내는 통계");
    let recv = sb.video_recv.expect("받는 통계");
    // 하드웨어 H.264 인코더가 없으면 VP9로 보낸다 (#199)
    let codec = if a.handle.video_encoders().hardware.contains(&"H264".into()) {
        "H264"
    } else {
        "VP9"
    };
    assert!(send.codec.contains(codec), "{codec}여야 함: {}", send.codec);
    assert!(recv.codec.contains(codec), "{codec}여야 함: {}", recv.codec);
    if cfg!(target_os = "macos") {
        // Mac은 VideoToolbox 하드웨어 인코더를 써야 한다 (소프트웨어 OpenH264로 넘어가면 CPU를 많이 쓰고 fps가 떨어진다).
        assert!(
            send.encoder.contains("VideoToolbox"),
            "Mac이 하드웨어 인코더를 쓰지 않음: {}",
            send.encoder
        );
    }
    assert!(
        send.bitrate_bps <= 3_300_000.0,
        "3Mbps 상한을 넘음: {}",
        send.bitrate_bps
    );
    // 얼마나 보내는지는 기기 속도에 달려 있다. 여기서는 화면이 오가는지만 본다.
    assert!(send.bitrate_bps > 0.0, "화면을 보내지 않음: {send:?}");
    assert!(recv.width > 0 && recv.fps > 0.0, "받는 화면: {recv:?}");
    drain.abort();
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 화면 전체를 공유하며 창을 이리저리 옮겨도 찍은 만큼 간다 (#199).
///
/// OpenH264로 보내면 비트레이트에 안 들어가는 장을 건너뛰어 30fps가 3~5fps로 떨어진다.
/// 하드웨어 인코더를 쓰는 Mac은 이 문제가 없고, CI의 Mac 가상 머신은 그 인코더가 자주 멎어 돌리지 않는다.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dragging_a_window_keeps_the_frame_rate() {
    drag_and_count("drag-room", 1920, 1080, 30).await;
}

/// 60fps에서는 찍는 데 걸리는 시간이 장마다 몇 ms만 달라도 티가 난다. 그래도 버리는 장이 없어야 한다.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uneven_capture_loses_no_frames() {
    drag_and_count("uneven-room", 1280, 720, 60).await;
}

#[cfg(not(target_os = "macos"))]
async fn drag_and_count(room: &str, width: u32, height: u32, fps: u32) {
    let (a, mut b) = connected_pair(room).await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let mut video = b.video.take().unwrap();
    let got = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counter = got.clone();
    let drain = tokio::spawn(async move {
        while video.next_frame().await.is_some() {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
    a.handle
        .start_share(CaptureConfig {
            target: CaptureTarget::MovingWindow { width, height },
            ..pattern(width, height, fps)
        })
        .unwrap();
    // 대역폭 추정이 올라갈 시간을 준 뒤 6초 동안 찍은 장과 받은 장을 견준다. 느린 CI 기기에서는
    // 찍는 장도 줄어들므로 절대 숫자로 보지 않는다.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let now = || {
        let received = got.load(std::sync::atomic::Ordering::Relaxed);
        (a.handle.share_counters().unwrap().frames, received)
    };
    let before = now();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let after = now();
    let (captured, received) = (after.0 - before.0, after.1 - before.1);
    let stats = a.handle.stats().await.unwrap();
    println!(
        "찍음 {captured}장, 받음 {received}장, {:?}",
        stats[0].stats.send_line()
    );
    assert!(captured > 0);
    assert!(
        received * 10 >= captured * 9,
        "6초 동안 {captured}장을 찍어 {received}장만 받음"
    );
    drain.abort();
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 화면이 멈추면 업로드가 남는 만큼 또렷해진다. 전에는 Mac의 하드웨어 인코더가 흐린 채로 멈췄다 (#220).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_still_screen_becomes_sharp() {
    let (width, height) = (1920, 1080);
    let (a, mut b) = connected_pair("still-room").await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let sent = MovingWindow::new(width, height, 30).now();
    a.handle
        .start_share(CaptureConfig {
            target: CaptureTarget::StillWindow { width, height },
            ..pattern(width, height, 30)
        })
        .unwrap();
    let started = std::time::Instant::now();
    let video = b.video.as_mut().unwrap();
    let mut best = 0.0_f64;
    // 보통 2~3초면 되지만, 느린 CI 기기에서는 대역폭 추정이 늦게 오른다.
    while best < STILL_DB && started.elapsed() < Duration::from_secs(30) {
        if let Ok(Some(frame)) = timeout(Duration::from_secs(5), video.next_frame()).await {
            if (frame.buffer.width(), frame.buffer.height()) == (width, height) {
                best = best.max(likeness(&sent, &frame.buffer.to_i420()));
            }
        }
    }
    let line = a.handle.stats().await.unwrap()[0].stats.send_line();
    println!(
        "{best:.1}dB, {:.1}초, {line:?}",
        started.elapsed().as_secs_f64()
    );
    assert!(
        best >= STILL_DB,
        "멈춘 화면이 {best:.1}dB에 머무름, {line:?}"
    );
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 멈춘 글자가 원본만큼 또렷하다고 볼 선 (밝기의 PSNR). 이 그림에서 VP9는 43~45dB, Mac의
/// 하드웨어는 45dB까지 간다. #220을 고치기 전의 Mac은 30초를 기다려도 35dB다.
const STILL_DB: f64 = 40.0;

/// 가운데 있는 글자 창의 밝기가 얼마나 같은지 (PSNR, dB). 클수록 같다.
fn likeness(a: &I420Buffer, b: &I420Buffer) -> f64 {
    let (w, h) = (a.width() as usize, a.height() as usize);
    let row = |f: &I420Buffer, y: usize| -> Vec<i32> {
        let from = y * f.strides().0 as usize;
        f.data().0[from..from + w]
            .iter()
            .map(|v| i32::from(*v))
            .collect()
    };
    let apart: i64 = (h / 5..h * 4 / 5)
        .map(|y| {
            let pairs = row(a, y).into_iter().zip(row(b, y));
            pairs
                .map(|(a, b)| i64::from((a - b) * (a - b)))
                .sum::<i64>()
        })
        .sum();
    let mean = (apart as f64 / (w * h * 9 / 25) as f64).max(1e-6);
    10.0 * (255.0 * 255.0 / mean).log10()
}

/// 두 쪽이 VP8을 고르면 VP8로 오간다 (코덱 순서 정하기가 실제로 먹는지).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codec_choice_is_negotiated() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let vp8 = |room: &str| {
        let mut c = config(&url, room);
        c.share.codec = jojal_core::quality::ShareCodec::Vp8;
        c
    };
    let (ha, ea) = start_call(a_id.clone(), friends_with("비", &b_id), vp8("vp8-room"))
        .await
        .unwrap();
    let (hb, eb) = start_call(b_id.clone(), friends_with("에이", &a_id), vp8("vp8-room"))
        .await
        .unwrap();
    let mut a = Peer {
        handle: ha,
        events: ea,
        video: None,
        share_audio: None,
        log: vec![],
    };
    let mut b = Peer {
        handle: hb,
        events: eb,
        video: None,
        share_audio: None,
        log: vec![],
    };
    a.wait("A 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    b.wait("B 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    a.handle.start_share(pattern(640, 360, 15)).unwrap();
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let (got, _, _) = watch(b.video.as_mut().unwrap(), 3).await;
    assert!(got > 10);
    let sa = a
        .handle
        .stats()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap_or_default()
        .stats;
    let codec = sa.video_send.map(|s| s.codec).unwrap_or_default();
    assert!(codec.contains("VP8"), "VP8이어야 함: {codec}");
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 공유하는 사람만 코덱을 골라도 그 코덱으로 간다. 제안(offer)하는 쪽이든 응답하는 쪽이든.
/// libwebrtc는 상대가 SDP에 적은 순서로 보내서, 고친 전에는 보는 사람 순서(H.264)로 나갔다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharers_codec_choice_wins_either_way() {
    for sharer_offers in [true, false] {
        let url = start_server().await;
        let mut a_id = Arc::new(Identity::generate().unwrap());
        let mut b_id = Arc::new(Identity::generate().unwrap());
        // 공개키가 작은 쪽이 제안한다.
        if (a_id.public_key() < b_id.public_key()) != sharer_offers {
            std::mem::swap(&mut a_id, &mut b_id);
        }
        let room = format!("choice-{sharer_offers}");
        let mut ca = config(&url, &room);
        ca.share.codec = jojal_core::quality::ShareCodec::Vp8;
        let (ha, ea) = start_call(a_id.clone(), friends_with("비", &b_id), ca)
            .await
            .unwrap();
        let (hb, eb) = start_call(
            b_id.clone(),
            friends_with("에이", &a_id),
            config(&url, &room),
        )
        .await
        .unwrap();
        let mut a = Peer {
            handle: ha,
            events: ea,
            video: None,
            share_audio: None,
            log: vec![],
        };
        let mut b = Peer {
            handle: hb,
            events: eb,
            video: None,
            share_audio: None,
            log: vec![],
        };
        a.wait("A 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
            .await;
        b.wait("B 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
            .await;
        a.handle.start_share(pattern(640, 360, 15)).unwrap();
        if b.video.is_none() {
            b.wait("B 영상 자리", 10, |e| {
                matches!(e, CallEvent::RemoteVideo { .. })
            })
            .await;
        }
        let (got, _, _) = watch(b.video.as_mut().unwrap(), 3).await;
        assert!(got > 5, "공유 화면을 {got}장만 받음");
        let sa = a
            .handle
            .stats()
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap_or_default()
            .stats;
        let codec = sa.video_send.map(|s| s.codec).unwrap_or_default();
        assert!(
            codec.contains("VP8"),
            "공유하는 사람이 VP8을 골랐는데 {codec}로 보냄 (공유하는 사람이 제안: {sharer_offers})"
        );
        a.handle.hang_up().await;
        b.handle.hang_up().await;
    }
}

/// 1080p 60fps를 공유하면 비트레이트 상한이 1080p 30fps 기준(3Mbps)보다 높아진다 (#130).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_bitrate_cap_follows_fps() {
    let (a, mut b) = connected_pair_with("cap-60", flow_codec()).await;
    a.handle.start_share(pattern(1920, 1080, 60)).unwrap();
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    // 혼잡 제어가 올라올 때까지 조금 기다리며 목표 비트레이트의 최댓값을 본다.
    let mut best = 0.0_f64;
    for _ in 0..8 {
        let _ = watch(b.video.as_mut().unwrap(), 2).await;
        let sa = a
            .handle
            .stats()
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap_or_default()
            .stats;
        if let Some(s) = sa.video_send {
            best = best.max(s.target_bitrate_bps);
        }
        if best > 3_500_000.0 {
            break;
        }
    }
    assert!(
        best > 3_500_000.0,
        "1080p 60fps인데 목표 비트레이트가 {:.2}Mbps까지만 올라감",
        best / 1e6
    );
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 공유를 끄고 소리만 오간 뒤 다시 켜도 첫 목표 비트레이트가 기본 시작값보다 낮지 않다 (#137).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reshare_does_not_start_from_a_low_estimate() {
    let _ = env_logger::builder().is_test(true).try_init();
    let (a, mut b) = connected_pair_with("reshare", flow_codec()).await;
    a.handle.start_share(pattern(1280, 720, 30)).unwrap();
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo { .. })
        })
        .await;
    }
    let _ = watch(b.video.as_mut().unwrap(), 4).await;
    a.handle.stop_share();
    // 소리만 오가는 동안 혼잡 제어 추정이 내려간다.
    tokio::time::sleep(Duration::from_secs(8)).await;
    a.handle.start_share(pattern(1280, 720, 30)).unwrap();
    // 다시 켠 직후의 첫 목표 비트레이트
    let mut first = None;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let sa = a
            .handle
            .stats()
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap_or_default()
            .stats;
        if let Some(s) = sa.video_send {
            if s.target_bitrate_bps > 0.0 {
                first = Some(s.target_bitrate_bps);
                break;
            }
        }
    }
    let first = first.expect("다시 켠 뒤 보내는 통계가 없음");
    let start = jojal_core::quality::ShareSettings::default().start_bitrate_bps as f64;
    assert!(
        first >= start * 0.8,
        "다시 켠 직후 목표가 {:.2}Mbps (기본 시작값 {:.2}Mbps)",
        first / 1e6,
        start / 1e6
    );
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// `secs`초 동안 `who`에게서 들린 (목소리, 공유 소리)의 크기. 크기를 바꾼 뒤에 잰다.
async fn heard(me: &Peer, who: &str, secs: u64) -> (f64, f64) {
    let read = || async {
        let all = me.handle.stats().await.unwrap();
        all.into_iter().find(|p| p.name == who).unwrap().stats
    };
    // 바꾼 크기가 이미 받아 둔 소리에 닿을 때까지 조금 기다린다.
    tokio::time::sleep(Duration::from_millis(500)).await;
    read().await;
    tokio::time::sleep(Duration::from_secs(secs)).await;
    let s = read().await;
    let heard = (s.voice_level.unwrap(), s.share_level.unwrap());
    println!("{who}: 목소리 {:.3}, 공유 소리 {:.3}", heard.0, heard.1);
    heard
}

/// 끊지 않고 내는 목소리. 버리면 멈춘다.
struct Voice(tokio::task::JoinHandle<()>);

impl Voice {
    fn of(p: &Peer) -> Self {
        let mic = p.handle.local_audio().unwrap();
        Self(tokio::spawn(async move {
            let mut tone = ToneGenerator::new(440.0, 0.2);
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            loop {
                tick.tick().await;
                if mic.push(&tone.next_frame()).await.is_err() {
                    break;
                }
            }
        }))
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn near(got: f64, want: f64) -> bool {
    (got - want).abs() <= want * 0.2 + 0.004
}

/// 공유 소리 크기 1, 2, 3 (이슈 #209): 공유 소리만 정한 만큼 커지고 작아지며, 공유를 다시 시작해도,
/// 다른 사람이 공유해도, 나갔다 들어온 사람이 공유해도 그 크기로 들린다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_share_sound_follows_the_volume() {
    let url = start_server().await;
    let [me, ga, na] = [0; 3].map(|_| Arc::new(Identity::generate().unwrap()));
    let join = |id: &Arc<Identity>, others: [(&str, &Arc<Identity>); 2]| {
        let mut friends = Friends::default();
        for (name, key) in others {
            friends.add(name, key.public_key()).unwrap();
        }
        let mut c = config(&url, "volume-room");
        c.share.codec = flow_codec();
        let id = id.clone();
        async move {
            let (handle, events) = start_call(id, friends, c).await.unwrap();
            Peer {
                handle,
                events,
                video: None,
                share_audio: None,
                log: vec![],
            }
        }
    };
    let is_ready = |name: &'static str| move |e: &CallEvent| matches!(e, CallEvent::ChatReady { name: n } if n == name);
    let started = |e: &CallEvent| matches!(e, CallEvent::RemoteShare { sharing: true, .. });
    let stopped = |e: &CallEvent| matches!(e, CallEvent::RemoteShare { sharing: false, .. });
    let with_sound = || CaptureConfig {
        audio: true,
        ..pattern(320, 180, 10)
    };

    let mut b = join(&me, [("가", &ga), ("나", &na)]).await;
    let a = join(&ga, [("비", &me), ("나", &na)]).await;
    b.wait("가 연결", 20, is_ready("가")).await;
    let mut c = join(&na, [("비", &me), ("가", &ga)]).await;
    b.wait("나 연결", 20, is_ready("나")).await;
    c.wait("나와 가 연결", 20, is_ready("가")).await;
    let _voices = [Voice::of(&a), Voice::of(&c)];

    a.handle.start_share(with_sound()).unwrap();
    b.wait("가 공유", 10, started).await;
    c.wait("가 공유 (나에게도)", 10, started).await;
    let (voice, share) = heard(&b, "가", 2).await;
    assert!(near(voice, 0.2) && near(share, 0.3), "보낸 그대로");
    for volume in [0.5, 2.0, 0.0] {
        b.handle.set_share_volume(volume).unwrap();
        let (v, s) = heard(&b, "가", 1).await;
        let want = share * f64::from(volume);
        assert!(near(s, want), "공유 소리 {s:.3}, {want:.3}이어야 함");
        assert!(near(v, voice), "목소리는 그대로: {v:.3}");
    }
    assert!(heard(&b, "가", 1).await.1 < 0.0005, "0이면 안 들린다");
    let (_, theirs) = heard(&c, "가", 1).await;
    assert!(near(theirs, share), "다른 사람에게는 그대로: {theirs:.3}");

    // 공유를 다시 시작해도
    b.handle.set_share_volume(0.5).unwrap();
    a.handle.stop_share();
    b.wait("가 공유 끝", 10, stopped).await;
    a.handle.start_share(with_sound()).unwrap();
    b.wait("가 다시 공유", 10, started).await;
    let (_, s) = heard(&b, "가", 1).await;
    assert!(near(s, share / 2.0), "다시 시작한 공유 {s:.3}");
    a.handle.stop_share();
    b.wait("가 공유 끝", 10, stopped).await;

    // 다른 사람이 공유해도. 한 번에 한 사람만 공유하므로 (이슈 #215) 앞사람이 끝난 것을 안 뒤에 시작한다.
    c.wait("가 공유 끝 (나에게도)", 10, stopped).await;
    c.wait("가 다시 공유 (나에게도)", 10, started).await;
    c.wait("가 공유 끝 (나에게도)", 10, stopped).await;
    c.handle.start_share(with_sound()).unwrap();
    b.wait("나 공유", 10, started).await;
    let (_, s) = heard(&b, "나", 1).await;
    assert!(near(s, share / 2.0), "다른 사람의 공유 {s:.3}");
    c.handle.hang_up().await;
    b.wait("나 나감", 10, |e| {
        matches!(e, CallEvent::PeerLeft { .. })
    })
    .await;

    // 나갔다 들어온 사람이 공유해도 (새로 이은 연결)
    let c = join(&na, [("비", &me), ("가", &ga)]).await;
    b.wait("나 다시 연결", 20, is_ready("나")).await;
    let _voice = Voice::of(&c);
    c.handle.start_share(with_sound()).unwrap();
    b.wait("나 다시 공유", 10, started).await;
    let (v, s) = heard(&b, "나", 1).await;
    assert!(near(s, share / 2.0), "다시 들어온 사람의 공유 {s:.3}");
    assert!(near(v, voice), "다시 들어온 사람의 목소리 {v:.3}");

    c.handle.hang_up().await;
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}
