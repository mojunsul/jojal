//! 카메라 공유(#198): 진짜 연결로 얼굴이 오가는지 본다.
//!
//! 시그널링 서버를 이 프로세스 안에서 띄우고, 사람마다 색이 다른 시험 얼굴([`FacePattern`])을 보내
//! 누구의 얼굴이 어느 자리로 왔는지까지 확인한다. 얼마나 크게 보낼지 고르는 규칙은 엔진의 단위 시험이 본다.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteVideo};
use jojal_core::camera::{Camera, CameraTarget};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::media_key::MediaEncryption;
use jojal_core::profile::Friends;
use jojal_core::quality::{CallStats, ShareCodec, ShareSettings};
use jojal_core::video::FacePattern;
use jojal_core::{Identity, PublicKey};
use tokio::time::Instant;

async fn start_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    format!("ws://{addr}")
}

fn config(url: &str) -> CallConfig {
    CallConfig {
        server_url: url.to_owned(),
        room: "얼굴".to_owned(),
        ice_servers: vec![],
        audio: AudioMode::Synthetic,
        share: ShareSettings {
            // 붐비는 CI의 Mac에서는 VideoToolbox가 몇 초씩 멈춘다 (screen_share.rs의 flow_codec).
            codec: if cfg!(target_os = "macos") {
                ShareCodec::Vp8
            } else {
                ShareCodec::Auto
            },
            ..Default::default()
        },
        hide_ip: false,
    }
}

/// 한 친구에게서 지금까지 받은 것.
#[derive(Default, Clone, Debug)]
struct Seen {
    faces: usize,
    /// 마지막 얼굴의 주인과 크기
    person: Option<u8>,
    size: (u32, u32),
    screens: usize,
    /// 얼굴 자리에 화면이 오거나 화면 자리에 얼굴이 온 장 수
    mixed: usize,
}

#[derive(Default)]
struct Log {
    seen: HashMap<String, Seen>,
    connected: HashSet<String>,
    camera_on: HashSet<String>,
    events: Vec<String>,
}

struct Member {
    name: &'static str,
    key: PublicKey,
    handle: CallHandle,
    log: Arc<Mutex<Log>>,
}

fn watch(mut video: RemoteVideo, name: String, log: Arc<Mutex<Log>>, camera: bool) {
    tokio::spawn(async move {
        while let Some(frame) = video.next_frame().await {
            let (w, h) = (frame.buffer.width(), frame.buffer.height());
            let person = FacePattern::person_of(&frame.buffer.to_i420());
            let mut log = log.lock().unwrap();
            let seen = log.seen.entry(name.clone()).or_default();
            if camera {
                seen.faces += 1;
                (seen.person, seen.size) = (person, (w, h));
                seen.mixed += person.is_none() as usize;
            } else {
                seen.screens += 1;
                seen.mixed += person.is_some() as usize;
            }
        }
    });
}

impl Member {
    async fn join(url: &str, me: usize, ids: &[Arc<Identity>]) -> Self {
        let mut friends = Friends::default();
        for (i, id) in ids.iter().enumerate().filter(|(i, _)| *i != me) {
            friends.add(NAMES[i], id.public_key()).unwrap();
        }
        let (handle, mut events) = start_call(ids[me].clone(), friends, config(url))
            .await
            .expect("통화 시작");
        let log = Arc::new(Mutex::new(Log::default()));
        let shared = log.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                let line = format!("{ev:?}");
                match ev {
                    CallEvent::RemoteVideo { name, video } => {
                        watch(video, name, shared.clone(), false)
                    }
                    CallEvent::RemoteCameraVideo { name, video } => {
                        watch(video, name, shared.clone(), true)
                    }
                    CallEvent::Connected { name, .. } => {
                        shared.lock().unwrap().connected.insert(name);
                    }
                    CallEvent::RemoteCamera { name, on } => {
                        let on_now = &mut shared.lock().unwrap().camera_on;
                        if on {
                            on_now.insert(name);
                        } else {
                            on_now.remove(&name);
                        }
                    }
                    _ => {}
                }
                shared.lock().unwrap().events.push(line);
            }
        });
        Self {
            name: NAMES[me],
            key: ids[me].public_key(),
            handle,
            log,
        }
    }

    fn turn_on(&self, person: u8) {
        let target = CameraTarget::Pattern {
            width: 1280,
            height: 720,
            person,
        };
        let camera = Camera::open(target, |_| {}, |_| {}).unwrap();
        self.handle.start_camera(camera).unwrap();
    }

    fn seen(&self, who: &Member) -> Seen {
        let log = self.log.lock().unwrap();
        log.seen.get(who.name).cloned().unwrap_or_default()
    }

    fn knows_on(&self, who: &Member) -> bool {
        self.log.lock().unwrap().camera_on.contains(who.name)
    }

    /// `ok`가 될 때까지 기다린다.
    async fn until(&self, what: &str, secs: u64, ok: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        while !ok(self) {
            if Instant::now() > end {
                let log = self.log.lock().unwrap();
                panic!(
                    "{}: {what} 실패. {:?} {:#?}",
                    self.name, log.seen, log.events
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn connected(&self, n: usize) {
        self.until("연결", 30, |m| m.log.lock().unwrap().connected.len() >= n)
            .await;
    }

    async fn stats_of(&self, who: &Member) -> (CallStats, MediaEncryption) {
        let all = self.handle.stats().await.unwrap();
        let s = all.into_iter().find(|s| s.name == who.name).unwrap();
        (s.stats, s.encryption)
    }
}

const NAMES: [&str; 5] = ["가", "나", "다", "라", "마"];

fn ids(n: usize) -> Vec<Arc<Identity>> {
    (0..n)
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect()
}

const T: Duration = Duration::from_millis(1500);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn faces_reach_everyone_even_who_comes_late() {
    let (url, ids) = (start_server().await, ids(3));
    let a = Member::join(&url, 0, &ids).await;
    let b = Member::join(&url, 1, &ids).await;
    // 이어지기 전에 켜도 된다
    a.turn_on(3);
    a.connected(1).await;
    b.connected(1).await;
    b.until("가의 얼굴", 15, |m| m.seen(&a).faces > 10).await;
    assert!(b.knows_on(&a) && !a.knows_on(&b));
    b.turn_on(6);
    a.until("나의 얼굴", 15, |m| m.seen(&b).faces > 10).await;

    let c = Member::join(&url, 2, &ids).await;
    c.until("먼저 켠 두 얼굴", 30, |m| {
        m.seen(&a).faces > 10 && m.seen(&b).faces > 10
    })
    .await;
    assert_eq!((c.seen(&a).person, c.seen(&b).person), (Some(3), Some(6)));
    assert_eq!((b.seen(&a).person, a.seen(&b).person), (Some(3), Some(6)));
    assert_eq!(a.seen(&c).faces + b.seen(&c).faces, 0, "켜지 않은 사람");
    for (me, who) in [(&a, &b), (&b, &a), (&c, &a), (&c, &b)] {
        let seen = me.seen(who);
        assert_eq!(
            (seen.mixed, seen.screens),
            (0, 0),
            "{} ← {}",
            me.name,
            who.name
        );
        assert_eq!(me.stats_of(who).await.1, MediaEncryption::Ok);
    }

    // 끄면 모두 알고, 더 오지 않는다
    a.handle.stop_camera();
    for m in [&b, &c] {
        m.until("껐다는 알림", 10, |m| !m.knows_on(&a)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = (b.seen(&a).faces, c.seen(&a).faces);
    tokio::time::sleep(T).await;
    assert_eq!((b.seen(&a).faces, c.seen(&a).faces), before);
    let sent = a.stats_of(&b).await.0.camera_send;
    assert!(
        sent.is_none_or(|s| s.fps == 0.0),
        "끈 뒤에는 압축하지 않는다"
    );

    // 다시 켜면 곧 다시 온다
    a.turn_on(1);
    b.until("다시 켠 얼굴", 5, |m| m.seen(&a).person == Some(1))
        .await;
    for m in [a, b, c] {
        m.handle.hang_up().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_friend_gets_the_size_they_draw() {
    let (url, ids) = (start_server().await, ids(3));
    let a = Member::join(&url, 0, &ids).await;
    let b = Member::join(&url, 1, &ids).await;
    let c = Member::join(&url, 2, &ids).await;
    for m in [&a, &b, &c] {
        m.connected(2).await;
    }
    b.handle.set_camera_view(a.key, 90);
    a.turn_on(2);
    b.until("작은 얼굴", 15, |m| m.seen(&a).size == (320, 180))
        .await;
    // 크기를 알려 주지 않은 친구는 보통 크기 (360p). 느린 컴퓨터에서는 libwebrtc가 여기서 더 줄이기도 한다.
    c.until("보통 얼굴", 15, |m| {
        (181..=360).contains(&m.seen(&a).size.1)
    })
    .await;
    // 보지 않는다고 하면 멈춘다
    c.handle.set_camera_view(a.key, 0);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let before = c.seen(&a).faces;
    tokio::time::sleep(T).await;
    assert_eq!(c.seen(&a).faces, before);
    assert!(c.knows_on(&a), "켜져 있는 것은 안다");
    b.handle.set_camera_view(a.key, 700);
    b.until("큰 얼굴", 20, |m| m.seen(&a).size.1 > 360).await;
    c.handle.set_camera_view(a.key, 300);
    c.until("다시 보는 얼굴", 10, |m| {
        m.seen(&a).faces > before + 5
    })
    .await;
    for m in [a, b, c] {
        m.handle.hang_up().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn face_and_screen_go_side_by_side() {
    let (url, ids) = (start_server().await, ids(2));
    let a = Member::join(&url, 0, &ids).await;
    let b = Member::join(&url, 1, &ids).await;
    a.connected(1).await;
    b.connected(1).await;
    for (m, person) in [(&a, 0), (&b, 7)] {
        m.turn_on(person);
        let config = CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 30,
            ..CaptureConfig::default()
        };
        m.handle.start_share(config).unwrap();
    }
    for (me, who, person) in [(&a, &b, 7), (&b, &a, 0)] {
        me.until("얼굴과 화면", 20, |m| {
            let seen = m.seen(who);
            seen.faces > 20 && seen.screens > 20
        })
        .await;
        let seen = me.seen(who);
        assert_eq!((seen.person, seen.mixed), (Some(person), 0));
        assert!(seen.size.1 <= 360, "공유 중에는 작게: {:?}", seen.size);
        let (stats, encryption) = me.stats_of(who).await;
        assert_eq!(encryption, MediaEncryption::Ok);
        let sizes = (
            stats.camera_recv.unwrap().height,
            stats.video_recv.unwrap().height,
        );
        assert_eq!(sizes, (seen.size.1, 360));
        assert!(stats.camera_send.unwrap().fps > 0.0);
        assert!(stats.video_send.unwrap().fps > 0.0);
    }
    for m in [a, b] {
        m.handle.hang_up().await;
    }
}
