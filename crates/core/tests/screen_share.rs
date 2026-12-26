//! 통화 중 화면 공유: 시그널링 서버를 이 프로세스 안에서 띄우고, 두 친구가 연결된 뒤
//! 한쪽이 화면(시험 영상)을 공유하면 다른 쪽이 실제로 압축·전송·복호화된 프레임을 받는지 본다.
//!
//! 실제 화면 대신 프레임 번호가 찍힌 시험 영상을 보내므로 CI 러너에서도 돈다.

use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteVideo};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::video::{rgba_len, write_rgba, TestPattern};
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
    }
}

struct Peer {
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    video: Option<RemoteVideo>,
    log: Vec<String>,
}

impl Peer {
    async fn wait(&mut self, what: &str, secs: u64, pred: impl Fn(&CallEvent) -> bool) {
        let res = timeout(Duration::from_secs(secs), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                let hit = pred(&ev);
                if let CallEvent::RemoteVideo(v) = ev {
                    self.video = Some(v);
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

async fn connected_pair(room: &str) -> (Peer, Peer) {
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
        log: vec![],
    };
    let mut b = Peer {
        handle: hb,
        events: eb,
        video: None,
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
    let (mut a, mut b) = connected_pair("share-room").await;

    // 공유 전에는 영상 자리만 있고 프레임은 오지 않는다.
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo(_))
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
            matches!(e, CallEvent::RemoteVideo(_))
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
        log: vec![],
    };
    b.wait("B 공유 알림", 20, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo(_))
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

/// 1080p 30fps 공유가 기본 설정(H.264 우선, 3Mbps 상한)대로 오가는지 통계로 본다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_hd_share_uses_h264_under_bitrate_cap() {
    let (a, mut b) = connected_pair("hd-room").await;
    a.handle.start_share(pattern(1920, 1080, 30)).unwrap();
    b.wait("B 공유 알림", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: true, .. })
    })
    .await;
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo(_))
        })
        .await;
    }
    // 받는 쪽은 프레임을 계속 비워 줘야 한다.
    let mut video = b.video.take().unwrap();
    let drain = tokio::spawn(async move { while video.next_frame().await.is_some() {} });

    // 대역폭 추정이 올라갈 시간을 준 뒤, 비트레이트를 2초 간격으로 잰다.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let _ = a.handle.stats().await.unwrap();
    let _ = b.handle.stats().await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sa = a.handle.stats().await.unwrap();
    let sb = b.handle.stats().await.unwrap();
    println!("보내는 쪽: {:?}", sa.send_line());
    println!("받는 쪽: {:?}", sb.recv_line());
    let send = sa.video_send.expect("보내는 통계");
    let recv = sb.video_recv.expect("받는 통계");
    assert!(send.codec.contains("H264"), "H.264여야 함: {}", send.codec);
    assert!(recv.codec.contains("H264"), "H.264여야 함: {}", recv.codec);
    assert!(
        send.bitrate_bps <= 3_300_000.0,
        "3Mbps 상한을 넘음: {}",
        send.bitrate_bps
    );
    assert!(send.bitrate_bps > 100_000.0, "보내는 양이 너무 적음");
    assert!(recv.width > 0 && recv.fps > 5.0, "받는 화면: {recv:?}");
    drain.abort();
    a.handle.hang_up().await;
    b.handle.hang_up().await;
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
        log: vec![],
    };
    let mut b = Peer {
        handle: hb,
        events: eb,
        video: None,
        log: vec![],
    };
    a.wait("A 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    b.wait("B 연결", 20, |e| matches!(e, CallEvent::Connected { .. }))
        .await;
    a.handle.start_share(pattern(640, 360, 15)).unwrap();
    if b.video.is_none() {
        b.wait("B 영상 자리", 10, |e| {
            matches!(e, CallEvent::RemoteVideo(_))
        })
        .await;
    }
    let (got, _, _) = watch(b.video.as_mut().unwrap(), 3).await;
    assert!(got > 10);
    let sa = a.handle.stats().await.unwrap();
    let codec = sa.video_send.map(|s| s.codec).unwrap_or_default();
    assert!(codec.contains("VP8"), "VP8이어야 함: {codec}");
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 임시 조사: Mac에서 공유 크기·순서·코덱별로 받은 fps를 본다 (실패하지 않음).
async fn probe_one(label: &str, first: (u32, u32, u32), second: Option<(u32, u32, u32)>) {
    let (mut a, mut b) = connected_pair(&format!("probe-{}", label.len())).await;
    for p in [&mut a, &mut b] {
        if p.video.is_none() {
            p.wait("영상 자리", 10, |e| {
                matches!(e, CallEvent::RemoteVideo(_))
            })
            .await;
        }
    }
    a.handle
        .start_share(pattern(first.0, first.1, first.2))
        .unwrap();
    let (got, _, size) = watch(b.video.as_mut().unwrap(), 4).await;
    println!(
        "PROBE {label} A→B {first:?}: {got}장 {size:?} A통계 {:?}",
        a.handle.stats().await.ok().and_then(|s| s.video_send)
    );
    if let Some(sec) = second {
        a.handle.stop_share();
        tokio::time::sleep(Duration::from_millis(500)).await;
        b.handle.start_share(pattern(sec.0, sec.1, sec.2)).unwrap();
        let (got, _, size) = watch(a.video.as_mut().unwrap(), 4).await;
        println!(
            "PROBE {label} B→A {sec:?}: {got}장 {size:?} B통계 {:?}",
            b.handle.stats().await.ok().and_then(|s| s.video_send)
        );
    }
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zz_probe_mac() {
    probe_one("small-first", (640, 360, 15), None).await;
    probe_one("big-then-big", (1280, 720, 30), Some((1280, 720, 30))).await;
    probe_one("small-then-small", (640, 360, 15), Some((640, 360, 15))).await;
    probe_one("big-then-small30", (1280, 720, 30), Some((640, 360, 30))).await;
}

/// 임시 조사 2: 공유 세션을 한 프로세스에서 여러 번 열고 닫으면 뒤로 갈수록 느려지는지.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zz_probe_mac_repeat() {
    for round in 0..6 {
        let (mut a, mut b) = connected_pair(&format!("repeat-{round}")).await;
        if b.video.is_none() {
            b.wait("영상 자리", 10, |e| {
                matches!(e, CallEvent::RemoteVideo(_))
            })
            .await;
        }
        a.handle.start_share(pattern(1280, 720, 30)).unwrap();
        let (got, _, _) = watch(b.video.as_mut().unwrap(), 3).await;
        let fps = a
            .handle
            .stats()
            .await
            .ok()
            .and_then(|s| s.video_send)
            .map(|v| v.fps);
        println!("PROBE2 round {round}: 받은 {got}장, 보낸 fps {fps:?}");
        a.handle.hang_up().await;
        b.handle.hang_up().await;
    }
}
