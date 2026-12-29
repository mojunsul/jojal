//! 그룹 통화(메시): 시그널링 서버를 이 프로세스 안에서 띄우고, 친구 여러 명이 한 방에 들어와
//! 서로 모두 직접 연결되는지, 채팅·소리·화면 공유가 모두에게 가는지, 한 명이 나가도
//! 나머지 연결은 그대로인지 본다.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use jojal_core::audio::{estimate_hz, peak, ToneGenerator};
use jojal_core::call::{
    start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteAudio, RemoteVideo,
};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::media_key::MediaEncryption;
use jojal_core::profile::Friends;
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
        share: jojal_core::quality::ShareSettings {
            // CI의 Mac 가상 머신에서는 붐빌 때 VideoToolbox가 프레임을 몇 초씩 내지 않아
            // 그룹 흐름 시험은 VP8로 돌린다 (screen_share.rs의 flow_codec 설명 참고).
            codec: if cfg!(target_os = "macos") {
                jojal_core::quality::ShareCodec::Vp8
            } else {
                jojal_core::quality::ShareCodec::Auto
            },
            ..Default::default()
        },
        hide_ip: false,
    }
}

struct Member {
    key: jojal_core::PublicKey,
    name: String,
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    audio: HashMap<String, RemoteAudio>,
    video: HashMap<String, RemoteVideo>,
    connected: HashSet<String>,
    chat_ready: HashSet<String>,
    log: Vec<String>,
}

impl Member {
    /// `pred`에 맞는 이벤트가 올 때까지 기다린다. 소리·영상 출구와 연결된 친구는 따로 챙긴다.
    async fn wait(&mut self, what: &str, secs: u64, pred: impl Fn(&CallEvent) -> bool) {
        let res = timeout(Duration::from_secs(secs), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                let hit = pred(&ev);
                match ev {
                    CallEvent::RemoteAudio { name, audio } => {
                        self.audio.insert(name, audio);
                    }
                    CallEvent::RemoteVideo { name, video } => {
                        self.video.insert(name, video);
                    }
                    CallEvent::Connected { name, .. } => {
                        self.connected.insert(name);
                    }
                    CallEvent::ChatReady { name } => {
                        self.chat_ready.insert(name);
                    }
                    CallEvent::PeerLeft { name } => {
                        self.connected.remove(&name);
                    }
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
            "{} {what} 대기 실패. 지금까지 이벤트: {:#?}",
            self.name,
            self.log
        );
    }

    /// 친구 `n`명과 모두 연결될 때까지 기다린다.
    async fn wait_connected(&mut self, n: usize, secs: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        while self.connected.len() < n {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !left.is_zero(),
                "{}: {n}명 연결 대기 실패 (연결됨 {:?}). 이벤트: {:#?}",
                self.name,
                self.connected,
                self.log
            );
            self.wait("연결", left.as_secs().max(1), |e| {
                matches!(e, CallEvent::Connected { .. })
            })
            .await;
        }
    }
}

const NAMES: [&str; 8] = ["가", "나", "다", "라", "마", "바", "사", "아"];

/// `n`명이 서로 모두 친구인 방을 만든다. 친구 관계는 `friends(i, j)`가 정한다.
async fn group(room: &str, n: usize, friends: impl Fn(usize, usize) -> bool) -> Vec<Member> {
    let url = start_server().await;
    let ids: Vec<Arc<Identity>> = (0..n)
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect();
    let mut members = Vec::new();
    for i in 0..n {
        let mut f = Friends::default();
        for j in 0..n {
            if i != j && friends(i, j) {
                f.add(NAMES[j], ids[j].public_key()).unwrap();
            }
        }
        let (handle, events) = start_call(ids[i].clone(), f, config(&url, room))
            .await
            .expect("통화 시작");
        members.push(Member {
            key: ids[i].public_key(),
            name: NAMES[i].to_owned(),
            handle,
            events,
            audio: HashMap::new(),
            video: HashMap::new(),
            connected: HashSet::new(),
            chat_ready: HashSet::new(),
            log: vec![],
        });
    }
    members
}

fn spawn_tone(handle: &CallHandle, hz: f32) -> tokio::task::JoinHandle<()> {
    let input = handle
        .local_audio()
        .expect("Synthetic 모드에는 입구가 있음");
    tokio::spawn(async move {
        let mut tone = ToneGenerator::new(hz, 0.3);
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        loop {
            tick.tick().await;
            if input.push(&tone.next_frame()).await.is_err() {
                break;
            }
        }
    })
}

/// 받은 소리를 들어 소리 있는 프레임 수와 주파수를 돌려준다.
async fn listen(audio: &mut RemoteAudio, secs: u64) -> (usize, f32) {
    let mut loud = 0usize;
    let mut tail: Vec<i16> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(frame)) = timeout(Duration::from_secs(2), audio.next_frame()).await else {
            break;
        };
        if peak(&frame) > 1000 {
            loud += 1;
            tail.extend_from_slice(&frame);
            if tail.len() > 48_000 {
                tail.drain(..tail.len() - 48_000);
            }
        }
    }
    (loud, estimate_hz(&tail))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_friends_form_a_full_mesh() {
    let n = 4;
    let mut m = group("mesh-room", n, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(n - 1, 30).await;
    }

    // 채팅은 모두에게 간다.
    for member in m.iter_mut() {
        while member.chat_ready.len() < n - 1 {
            member
                .wait("채팅 준비", 10, |e| {
                    matches!(e, CallEvent::ChatReady { .. })
                })
                .await;
        }
    }
    m[0].handle.send_text("다들 안녕").unwrap();
    for member in m.iter_mut().skip(1) {
        member
            .wait("채팅", 10, |e| {
                matches!(e, CallEvent::Chat { name, text } if name == "가" && text == "다들 안녕")
            })
            .await;
    }

    // 소리: 사람마다 다른 높이의 시험음을 보내고, 각자 친구마다 그 높이를 받는지 본다.
    let tones: Vec<f32> = vec![300.0, 450.0, 600.0, 750.0];
    let pumps: Vec<_> = m
        .iter()
        .zip(&tones)
        .map(|(member, hz)| spawn_tone(&member.handle, *hz))
        .collect();
    // 받는 소리 출구가 다 올 때까지 기다린다.
    for member in m.iter_mut() {
        while member.audio.len() < n - 1 {
            member
                .wait("소리 출구", 10, |e| {
                    matches!(e, CallEvent::RemoteAudio { .. })
                })
                .await;
        }
    }
    let listener = &mut m[3];
    for (i, from) in ["가", "나", "다"].iter().enumerate() {
        let audio = listener.audio.get_mut(*from).unwrap();
        let (loud, hz) = listen(audio, 2).await;
        println!(
            "라 ← {from}: 소리 프레임 {loud}, {hz:.0}Hz (보낸 {}Hz)",
            tones[i]
        );
        assert!(loud > 50, "{from} 소리가 오지 않음");
        assert!(
            (hz - tones[i]).abs() < 25.0,
            "{from} 소리 높이가 다름: {hz} (기대 {})",
            tones[i]
        );
    }
    for p in pumps {
        p.abort();
    }

    // 화면 공유는 나머지 모두에게 간다.
    m[1].handle
        .start_share(CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 15,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        })
        .unwrap();
    for member in m.iter_mut().filter(|x| x.name != "나") {
        member
            .wait(
                "공유 알림",
                10,
                |e| matches!(e, CallEvent::RemoteShare { name, sharing: true } if name == "나"),
            )
            .await;
        let video = member.video.get_mut("나").expect("나의 영상 자리");
        let mut got = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(_)) = timeout(Duration::from_secs(1), video.next_frame()).await {
                got += 1;
            }
        }
        println!("{} ← 나: 화면 {got}장", member.name);
        assert!(
            got >= 5,
            "{}가 화면을 충분히 받지 못함 ({got}장)",
            member.name
        );
    }
    // 통계는 친구마다 따로 나온다.
    let stats = m[1].handle.stats().await.unwrap();
    assert_eq!(stats.len(), n - 1, "친구마다 통계 하나씩: {stats:?}");
    m[1].handle.stop_share();

    // 한 명이 나가면 나머지 셋은 서로 연결된 채로 남는다.
    let leaving = m.remove(0);
    leaving.handle.hang_up().await;
    for member in m.iter_mut() {
        member
            .wait(
                "가 나감",
                10,
                |e| matches!(e, CallEvent::PeerLeft { name } if name == "가"),
            )
            .await;
        assert_eq!(
            member.connected.len(),
            n - 2,
            "{}: {:?}",
            member.name,
            member.connected
        );
    }
    m[0].handle.send_text("남은 사람").unwrap();
    for member in m.iter_mut().skip(1) {
        member
            .wait(
                "남은 채팅",
                10,
                |e| matches!(e, CallEvent::Chat { text, .. } if text == "남은 사람"),
            )
            .await;
    }
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 보는 사람이 줄어 보내는 코덱이 바뀌어도(H.264 → VP9) 남은 사람은 화면을 이어서 받는다 (#199).
///
/// CI의 Windows, Linux 러너는 CPU 스레드가 4개라 두 명이 볼 때는 H.264, 한 명이 볼 때는 VP9다.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_picture_goes_on_when_the_codec_changes() {
    let threads = std::thread::available_parallelism().unwrap().get();
    let mut m = group("codec-room", 3, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(2, 40).await;
        while member.video.len() < 2 {
            member
                .wait("영상 자리", 10, |e| {
                    matches!(e, CallEvent::RemoteVideo { .. })
                })
                .await;
        }
    }
    m[0].handle
        .start_share(CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 15,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        })
        .unwrap();
    for viewers in [2, 1] {
        if viewers == 1 {
            m.pop().unwrap().handle.hang_up().await;
            m[0].wait("다 나감", 10, |e| {
                matches!(e, CallEvent::PeerLeft { .. })
            })
            .await;
        }
        // 1초마다 다시 정하므로 조금 기다린 뒤 3초 동안 받은 장을 센다
        let video = m[1].video.get_mut("가").unwrap();
        let start = tokio::time::Instant::now();
        let mut got = 0;
        while start.elapsed() < Duration::from_secs(6) {
            if let Ok(Some(_)) = timeout(Duration::from_secs(1), video.next_frame()).await {
                got += usize::from(start.elapsed() > Duration::from_secs(3));
            }
        }
        let stats = m[0].handle.stats().await.unwrap();
        let send = stats.iter().find(|p| p.name == "나").unwrap();
        let codec = send.stats.video_send.as_ref().unwrap().codec.clone();
        println!("보는 사람 {viewers}명: {codec}, 3초 동안 {got}장");
        assert!(got >= 5, "보는 사람 {viewers}명, {codec}: {got}장");
        let expected = if threads >= viewers * 3 {
            "VP9"
        } else {
            "H264"
        };
        assert!(codec.contains(expected), "{codec}, 스레드 {threads}개");
    }
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 친구가 아닌 사람끼리는 연결하지 않는다 (가-나, 가-다는 친구, 나-다는 서로 모름).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_friends_connect_in_a_group() {
    let mut m = group("partial-room", 3, |i, j| i == 0 || j == 0).await;
    m[0].wait_connected(2, 30).await;
    m[1].wait_connected(1, 30).await;
    m[2].wait_connected(1, 30).await;
    // 나와 다는 서로를 모르는 키로 본다.
    tokio::time::sleep(Duration::from_secs(2)).await;
    for i in [1, 2] {
        while let Ok(ev) = m[i].events.try_recv() {
            m[i].log.push(format!("{ev:?}"));
        }
        assert!(
            m[i].log.iter().any(|l| l.contains("StrangerIgnored")),
            "{}: 모르는 키를 알려야 함 {:#?}",
            m[i].name,
            m[i].log
        );
        assert_eq!(m[i].connected.len(), 1);
    }
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 최대 인원(8명)이 한 방에서 서로 모두 연결된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_friends_connect() {
    let n = 8;
    let mut m = group("full-room", n, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(n - 1, 60).await;
    }
    println!("8명 모두 서로 연결됨 (연결 {}개)", n * (n - 1) / 2);
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 소리가 종단 간 암호화되어 오고, 한 명이 나가 키가 바뀐 뒤에도 남은 사람끼리 계속 들린다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_is_encrypted_and_survives_rekey() {
    let n = 3;
    let mut m = group("e2ee-room", n, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(n - 1, 30).await;
    }
    let tones = [300.0f32, 450.0, 600.0];
    let pumps: Vec<_> = m
        .iter()
        .zip(&tones)
        .map(|(member, hz)| spawn_tone(&member.handle, *hz))
        .collect();
    for member in m.iter_mut() {
        while member.audio.len() < n - 1 {
            member
                .wait("소리 출구", 10, |e| {
                    matches!(e, CallEvent::RemoteAudio { .. })
                })
                .await;
        }
    }

    // 다(600Hz)는 가와 나의 소리를 들어야 하고, 모든 친구의 프레임을 풀고 있어야 한다.
    let check = |stats: &[jojal_core::call::PeerStats]| {
        for p in stats {
            assert_eq!(
                p.encryption,
                MediaEncryption::Ok,
                "{} 프레임 풀기 상태: {:?}",
                p.name,
                p.encryption
            );
        }
    };
    for (from, hz) in [("가", 300.0f32), ("나", 450.0)] {
        let (loud, got) = listen(m[2].audio.get_mut(from).unwrap(), 2).await;
        println!("다 ← {from}: 소리 프레임 {loud}, {got:.0}Hz");
        assert!(
            loud > 50 && (got - hz).abs() < 25.0,
            "{from} 소리 ({loud}, {got})"
        );
    }
    let stats = m[2].handle.stats().await.unwrap();
    assert_eq!(stats.len(), 2);
    check(&stats);

    // 가가 나가면 나와 다는 새 키로 바꾼다. 바꾼 뒤에도 서로 들린다.
    let leaving = m.remove(0);
    leaving.handle.hang_up().await;
    for member in m.iter_mut() {
        member
            .wait(
                "가 나감",
                10,
                |e| matches!(e, CallEvent::PeerLeft { name } if name == "가"),
            )
            .await;
    }
    // 새 키를 나눠 주고 바꾸기까지 1초. 넉넉히 기다린 뒤 다시 듣는다.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let (loud, got) = listen(m[1].audio.get_mut("나").unwrap(), 2).await;
    println!("키 바꾼 뒤 다 ← 나: 소리 프레임 {loud}, {got:.0}Hz");
    assert!(
        loud > 50 && (got - 450.0).abs() < 25.0,
        "키 바꾼 뒤 나 소리 ({loud}, {got})"
    );
    let (loud, got) = listen(m[0].audio.get_mut("다").unwrap(), 2).await;
    println!("키 바꾼 뒤 나 ← 다: 소리 프레임 {loud}, {got:.0}Hz");
    assert!(
        loud > 50 && (got - 600.0).abs() < 25.0,
        "키 바꾼 뒤 다 소리 ({loud}, {got})"
    );
    check(&m[1].handle.stats().await.unwrap());

    for p in pumps {
        p.abort();
    }
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 방장은 가장 먼저 들어온 사람이고, 방장만 내보낼 수 있다. 방장이 나가면 다음 사람이 방장.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_kicks_and_host_passes_on() {
    let n = 4;
    let mut m = group("host-room", n, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(n - 1, 30).await;
    }
    // 가가 가장 먼저 들어왔으므로 모두에게 가가 방장이다.
    if !m[0]
        .log
        .iter()
        .any(|l| l.contains("Host") && l.contains("me: true"))
    {
        m[0].wait("방장 알림", 5, |e| {
            matches!(e, CallEvent::Host { me: true, .. })
        })
        .await;
    }
    for member in m.iter_mut().skip(1) {
        let seen = member
            .log
            .iter()
            .any(|l| l.contains("Host") && l.contains("\"가\""));
        if !seen {
            member
                .wait(
                    "방장 알림",
                    5,
                    |e| matches!(e, CallEvent::Host { name, me: false } if name == "가"),
                )
                .await;
        }
    }

    // 방장이 아닌 나는 내보낼 수 없다.
    let da = m[2].key;
    m[1].handle.kick(da).unwrap();
    m[1].wait(
        "방장 아님 경고",
        5,
        |e| matches!(e, CallEvent::Warning(w) if w.contains("방장만")),
    )
    .await;

    // 방장 가가 라를 내보낸다. 라는 통화가 끝나고, 나와 다는 라와 끊는다.
    let ra = m[3].key;
    m[0].handle.kick(ra).unwrap();
    m[3].wait(
        "내보내짐",
        10,
        |e| matches!(e, CallEvent::Stopped { reason } if reason.contains("내보냈어요")),
    )
    .await;
    for member in m.iter_mut().take(3) {
        member
            .wait(
                "라 내보냄",
                10,
                |e| matches!(e, CallEvent::PeerKicked { name, .. } if name == "라"),
            )
            .await;
    }
    let kicked = m.remove(3);
    drop(kicked);
    tokio::time::sleep(Duration::from_millis(500)).await;
    for member in m.iter_mut() {
        member.connected.remove("라");
        assert_eq!(
            member.connected.len(),
            2,
            "{}: {:?}",
            member.name,
            member.connected
        );
    }

    // 방장 가가 나가면 다음으로 들어온 나가 방장이 된다.
    let leaving = m.remove(0);
    leaving.handle.hang_up().await;
    m[0].wait("새 방장", 10, |e| {
        matches!(e, CallEvent::Host { me: true, .. })
    })
    .await;
    m[1].wait(
        "새 방장 알림",
        10,
        |e| matches!(e, CallEvent::Host { name, me: false } if name == "나"),
    )
    .await;
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 차단하면 그 친구와 끊고, 그 친구가 다시 제안해도 잇지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn block_cuts_and_keeps_out() {
    let n = 3;
    let mut m = group("block-room", n, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(n - 1, 30).await;
    }
    let da = m[2].key;
    m[1].handle.block(da).unwrap();
    m[1].wait(
        "차단",
        5,
        |e| matches!(e, CallEvent::PeerBlocked { name } if name == "다"),
    )
    .await;
    // 다가 다시 이으려 해도(끊김 감지 후 재시도) 나는 받지 않는다. 가와는 그대로.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let stats = m[1].handle.stats().await.unwrap();
    let names: Vec<&str> = stats.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["가"], "나에게 남은 연결: {names:?}");
    let stats = m[0].handle.stats().await.unwrap();
    assert_eq!(stats.len(), 2, "가는 둘 다와 이어져 있음");
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 채팅을 너무 빨리 보내면 받는 쪽이 일부를 버리고 경고한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_flood_is_limited() {
    let mut m = group("flood-room", 2, |_, _| true).await;
    for member in m.iter_mut() {
        member.wait_connected(1, 30).await;
        while member.chat_ready.is_empty() {
            member
                .wait("채팅 준비", 10, |e| {
                    matches!(e, CallEvent::ChatReady { .. })
                })
                .await;
        }
    }
    for i in 0..300 {
        m[0].handle.send_text(format!("도배 {i}")).unwrap();
    }
    m[1].wait(
        "도배 경고",
        10,
        |e| matches!(e, CallEvent::Warning(w) if w.contains("너무 많이")),
    )
    .await;
    // 남은 이벤트를 비우며 받은 채팅 수를 센다.
    let _ = timeout(Duration::from_secs(2), async {
        while let Some(ev) = m[1].events.recv().await {
            m[1].log.push(format!("{ev:?}"));
        }
    })
    .await;
    let got = m[1].log.iter().filter(|l| l.contains("Chat {")).count();
    println!("300개 중 받은 채팅 {got}개");
    assert!(got < 120, "속도 제한이 걸려야 함 ({got}개)");
    assert!(got >= 30, "처음 몰린 메시지는 받아야 함 ({got}개)");
    for member in m {
        member.handle.hang_up().await;
    }
}
