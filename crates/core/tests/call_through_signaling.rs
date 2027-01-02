//! 시그널링 서버를 이 프로세스 안에서 띄우고, 두 친구가 그 서버를 거쳐 직접 연결되는지 본다.
//!
//! 마이크와 스피커 대신 코드로 소리를 넣고 받으므로(AudioMode::Synthetic) CI 러너에서도 돈다.
//! A는 440Hz, B는 660Hz 시험음을 보내고, 각자 상대의 높이를 제대로 받는지 확인한다.

use std::sync::Arc;
use std::time::Duration;

use jojal_core::audio::{estimate_hz, peak, ToneGenerator};
use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteAudio};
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
        share: Default::default(),
        hide_ip: false,
    }
}

fn friends_with(name: &str, id: &Identity) -> Friends {
    let mut f = Friends::default();
    f.add(name, id.public_key()).unwrap();
    f
}

/// 한 피어의 이벤트를 따라가며 필요한 것을 모은다.
struct Peer {
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    remote_audio: Option<RemoteAudio>,
    log: Vec<String>,
}

impl Peer {
    /// `pred`에 맞는 이벤트가 올 때까지 기다린다. 소리 출구는 따로 챙겨 둔다.
    async fn wait(&mut self, what: &str, secs: u64, pred: impl Fn(&CallEvent) -> bool) {
        let res = timeout(Duration::from_secs(secs), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                let hit = pred(&ev);
                if let CallEvent::RemoteAudio { audio, .. } = ev {
                    self.remote_audio = Some(audio);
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

/// 시험음을 계속 보낸다.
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

/// 받은 소리를 몇 초 듣고 (소리 있는 프레임 수, 추정 주파수)를 돌려준다.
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
async fn two_friends_talk_through_local_signaling() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());

    let (ha, ea) = start_call(
        a_id.clone(),
        friends_with("비", &b_id),
        config(&url, "test-room"),
    )
    .await
    .expect("A 시작");
    let mut a = Peer {
        handle: ha,
        events: ea,
        remote_audio: None,
        log: vec![],
    };
    a.wait("A 대기", 5, |e| matches!(e, CallEvent::WaitingForFriend))
        .await;

    // B는 A보다 늦게 들어온다 (Welcome과 PeerJoined 두 경로를 모두 지나게).
    let (hb, eb) = start_call(
        b_id.clone(),
        friends_with("에이", &a_id),
        config(&url, "test-room"),
    )
    .await
    .expect("B 시작");
    let mut b = Peer {
        handle: hb,
        events: eb,
        remote_audio: None,
        log: vec![],
    };

    // 1. 직접 연결
    a.wait(
        "A 연결",
        20,
        |e| matches!(e, CallEvent::Connected { name, .. } if name == "비"),
    )
    .await;
    b.wait(
        "B 연결",
        20,
        |e| matches!(e, CallEvent::Connected { name, .. } if name == "에이"),
    )
    .await;

    // 2. 데이터 채널 (양방향)
    a.wait("A 채팅 준비", 10, |e| {
        matches!(e, CallEvent::ChatReady { .. })
    })
    .await;
    b.wait("B 채팅 준비", 10, |e| {
        matches!(e, CallEvent::ChatReady { .. })
    })
    .await;
    a.handle.send_text("안녕, 조잘!").unwrap();
    b.wait(
        "B 메시지",
        10,
        |e| matches!(e, CallEvent::Chat { name, text } if name == "에이" && text == "안녕, 조잘!"),
    )
    .await;
    b.handle.send_text("반가워").unwrap();
    a.wait(
        "A 메시지",
        10,
        |e| matches!(e, CallEvent::Chat { name, text } if name == "비" && text == "반가워"),
    )
    .await;

    // 3. 오디오 (양방향, Opus 인코딩/디코딩 경유)
    let tone_a = spawn_tone(&a.handle, 440.0);
    let tone_b = spawn_tone(&b.handle, 660.0);
    if a.remote_audio.is_none() {
        a.wait("A 원격 소리", 10, |e| {
            matches!(e, CallEvent::RemoteAudio { .. })
        })
        .await;
    }
    if b.remote_audio.is_none() {
        b.wait("B 원격 소리", 10, |e| {
            matches!(e, CallEvent::RemoteAudio { .. })
        })
        .await;
    }
    let mut a_audio = a.remote_audio.take().unwrap();
    let mut b_audio = b.remote_audio.take().unwrap();
    let ((a_loud, a_hz), (b_loud, b_hz)) =
        tokio::join!(listen(&mut a_audio, 3), listen(&mut b_audio, 3));
    println!("A가 받은 소리: 소리 프레임 {a_loud}개, {a_hz:.0}Hz");
    println!("B가 받은 소리: 소리 프레임 {b_loud}개, {b_hz:.0}Hz");
    assert!(
        b_loud > 50 && (b_hz - 440.0).abs() < 40.0,
        "B가 A의 440Hz를 못 받음"
    );
    assert!(
        a_loud > 50 && (a_hz - 660.0).abs() < 40.0,
        "A가 B의 660Hz를 못 받음"
    );

    // 4. A가 음소거하면 B에게 소리가 가지 않고, 풀면 다시 간다.
    a.handle.set_muted(true).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (muted_loud, _) = listen(&mut b_audio, 2).await;
    a.handle.set_muted(false).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (unmuted_loud, unmuted_hz) = listen(&mut b_audio, 2).await;
    tone_a.abort();
    tone_b.abort();
    println!(
        "음소거 중 B가 받은 소리 프레임 {muted_loud}개, 푼 뒤 {unmuted_loud}개 ({unmuted_hz:.0}Hz)"
    );
    assert!(muted_loud < 10, "음소거했는데 B에게 소리가 감");
    assert!(
        unmuted_loud > 30 && (unmuted_hz - 440.0).abs() < 40.0,
        "음소거를 풀었는데 B에게 소리가 다시 가지 않음"
    );

    // 5. A가 끊으면 B는 상대가 나갔음을 안다.
    a.handle.hang_up().await;
    b.wait("B가 종료 알림 받음", 10, |e| {
        matches!(e, CallEvent::PeerLeft { .. })
    })
    .await;
    b.handle.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn strangers_are_not_connected() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let stranger = Arc::new(Identity::generate().unwrap());
    let someone_else = Identity::generate().unwrap();

    // A는 낯선 사람을 친구로 등록하지 않았다. 낯선 사람은 A를 친구로 등록했다.
    let (ha, mut ea) = start_call(
        a_id.clone(),
        friends_with("다른 친구", &someone_else),
        config(&url, "room"),
    )
    .await
    .unwrap();
    let (hs, mut es) = start_call(
        stranger.clone(),
        friends_with("에이", &a_id),
        config(&url, "room"),
    )
    .await
    .unwrap();

    let mut saw_stranger = false;
    let res = timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                Some(ev) = ea.recv() => {
                    assert!(!matches!(ev, CallEvent::Connected { .. }), "A가 낯선 사람과 연결됨");
                    if matches!(ev, CallEvent::StrangerIgnored { .. }) {
                        saw_stranger = true;
                    }
                }
                Some(ev) = es.recv() => {
                    assert!(!matches!(ev, CallEvent::Connected { .. }), "낯선 사람이 A와 연결됨");
                }
            }
        }
    })
    .await;
    assert!(res.is_err(), "이벤트 채널이 일찍 닫힘");
    assert!(saw_stranger, "A가 낯선 사람을 알아채지 못함");
    ha.hang_up().await;
    hs.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnects_when_friend_comes_back() {
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let start = |me: &Arc<Identity>, friend: &Arc<Identity>, name: &str| {
        let (me, friends, cfg) = (
            me.clone(),
            friends_with(name, friend),
            config(&url, "again"),
        );
        async move {
            let (handle, events) = start_call(me, friends, cfg).await.unwrap();
            Peer {
                handle,
                events,
                remote_audio: None,
                log: vec![],
            }
        }
    };

    let mut a = start(&a_id, &b_id, "비").await;
    let b = start(&b_id, &a_id, "에이").await;
    a.wait("A 첫 연결", 20, |e| {
        matches!(e, CallEvent::Connected { .. })
    })
    .await;

    // B가 프로그램을 껐다가 다시 켠다 (같은 신원, 새 세션).
    b.handle.hang_up().await;
    a.wait("A가 B 종료를 앎", 10, |e| {
        matches!(e, CallEvent::PeerLeft { .. })
    })
    .await;
    let mut b = start(&b_id, &a_id, "에이").await;
    a.wait("A 다시 연결", 20, |e| {
        matches!(e, CallEvent::Connected { .. })
    })
    .await;
    b.wait("B 다시 연결", 20, |e| {
        matches!(e, CallEvent::Connected { .. })
    })
    .await;
    a.handle.hang_up().await;
    b.handle.hang_up().await;
}

/// 통화 중에 서버를 껐다 켜도 통화가 이어지고, 그 뒤에 나갔다 온 친구와도 다시 만난다 (#236).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_call_outlives_a_server_restart() {
    let serve = |listener| {
        tokio::spawn(jojal_signaling::serve(
            listener,
            jojal_signaling::ServerConfig::default(),
        ))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (url, server) = (format!("ws://{addr}"), serve(listener));
    let ids = [0; 2].map(|_| Arc::new(Identity::generate().unwrap()));
    let join = |me: usize, name: &'static str| {
        let (id, friends) = (ids[me].clone(), friends_with(name, &ids[1 - me]));
        let config = config(&url, "restart-room");
        async move {
            let (handle, events) = start_call(id, friends, config).await.expect("입장");
            Peer {
                handle,
                events,
                remote_audio: None,
                log: vec![],
            }
        }
    };
    let (mut a, mut b) = (join(0, "비").await, join(1, "에이").await);
    let connected = |e: &CallEvent| matches!(e, CallEvent::Connected { .. });
    a.wait("연결", 20, connected).await;
    b.wait("연결", 20, connected).await;
    if a.remote_audio.is_none() {
        a.wait("소리", 10, |e| matches!(e, CallEvent::RemoteAudio { .. }))
            .await;
    }
    let _tone = spawn_tone(&b.handle, 660.0);

    server.abort();
    for p in [&mut a, &mut b] {
        p.wait("끊긴 것을 앎", 5, |e| {
            matches!(e, CallEvent::ServerLost)
        })
        .await;
    }
    let listener = loop {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => break l,
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let _server = serve(listener);
    for p in [&mut a, &mut b] {
        p.wait("다시 붙음", 20, |e| matches!(e, CallEvent::ServerBack))
            .await;
        let cut = |l: &String| l.starts_with("PeerLeft") || l.starts_with("ConnectionLost");
        assert!(!p.log.iter().any(cut), "통화가 끊김: {:#?}", p.log);
    }
    let (loud, hz) = listen(a.remote_audio.as_mut().unwrap(), 2).await;
    assert!(loud > 100 && (hz - 660.0).abs() < 15.0, "{loud}, {hz}");

    // 새로 켠 서버에서도 나갔다 들어온 친구를 만난다
    b.handle.hang_up().await;
    a.wait("나감", 10, |e| matches!(e, CallEvent::PeerLeft { .. }))
        .await;
    let mut b = join(1, "에이").await;
    a.wait("다시 만남", 20, connected).await;
    b.wait("다시 만남", 20, connected).await;
}
