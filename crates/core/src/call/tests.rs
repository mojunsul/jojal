//! 통화 엔진의 판단을 하나씩 확인한다.
//!
//! 서버도 네트워크도 없다. 엔진을 돌리는 고리([`Engine::run`]) 대신 시험이 함수를 직접 부르고,
//! 알림(`events`), 서명해 보낸 시그널(`signals`), 보내려 한 제어 메시지(`control`)를 꺼내 본다.
//! 두 엔진이 실제로 소리와 화면을 주고받는 것은 `crates/core/tests`가 확인한다.

use super::*;
use crate::quality::ShareCodec;
use crate::relay::UplinkBasis;
use jojal_protocol::wire::ClientMessage;
use jojal_protocol::SignedSignal;

#[path = "tests/camera.rs"]
mod camera_share;
mod turn;

struct Side {
    e: Engine,
    events: mpsc::UnboundedReceiver<CallEvent>,
    sent: mpsc::UnboundedReceiver<ClientMessage>,
    /// libwebrtc가 알려 온 일. 대부분의 시험은 읽지 않고 통로만 살려 둔다.
    pc: mpsc::UnboundedReceiver<(u64, PcEvent)>,
}

fn config() -> CallConfig {
    CallConfig {
        server_url: String::new(),
        room: "방".into(),
        ice_servers: vec![],
        audio: AudioMode::Synthetic,
        share: ShareSettings::default(),
        hide_ip: false,
    }
}

fn key() -> PublicKey {
    Identity::generate().unwrap().public_key()
}

impl Side {
    fn new() -> Self {
        Self::with(Identity::generate().unwrap(), config())
    }

    fn with(id: Identity, config: CallConfig) -> Self {
        let id = Arc::new(id);
        let (signaling, sent) = SignalingClient::detached(id.clone(), "방");
        let (pc_tx, pc) = mpsc::unbounded_channel();
        let (events_tx, events) = mpsc::unbounded_channel();
        let factory = PeerConnectionFactory::default();
        let encoders = encoder_info_from(&factory);
        let options = AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        };
        let source = NativeAudioSource::new(options, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, 100);
        let mut e = Engine::new(
            &id,
            Friends::default(),
            &config,
            EngineParts {
                factory,
                audio: EngineAudio::Synthetic(source),
                signaling,
                share: LocalShare::new(),
                camera: camera::LocalCamera::new(),
                encoders,
                tone_task: None,
                pc_tx,
                events: events_tx,
            },
        )
        .unwrap();
        e.order.push(e.me);
        e.announced_host = Some(e.me);
        Self {
            e,
            events,
            sent,
            pc,
        }
    }

    /// 방에 있는 새 친구.
    fn friend(&mut self, name: &str) -> PublicKey {
        self.friend_with(name, key())
    }

    fn friend_with(&mut self, name: &str, k: PublicKey) -> PublicKey {
        self.e.friends.add(name, k).unwrap();
        self.e.present.insert(k);
        self.e.order.push(k);
        k
    }

    /// 이어진 친구 (연결은 있지만 협상은 하지 않았다).
    fn connected(&mut self, name: &str) -> PublicKey {
        let k = self.friend(name);
        self.session(k, true);
        k
    }

    fn session(&mut self, k: PublicKey, connected: bool) {
        self.e.new_session(k, false).unwrap();
        self.s(&k).connected = connected;
    }

    fn s(&mut self, k: &PublicKey) -> &mut Session {
        self.e.sessions.get_mut(k).unwrap()
    }

    fn events(&mut self) -> Vec<CallEvent> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    /// 알림을 비교하기 쉬운 글로.
    fn log(&mut self) -> Vec<String> {
        self.events().iter().map(|e| format!("{e:?}")).collect()
    }

    /// 프레임 제한을 새로 시작하게 한 연결.
    fn resets(&mut self) -> Vec<PublicKey> {
        self.e.adaptation_resets.lock().unwrap().clone()
    }

    /// 보내려 한 제어 메시지.
    fn control(&mut self) -> Vec<(PublicKey, ControlMessage)> {
        std::mem::take(&mut *self.e.control_log.lock().unwrap())
    }

    fn signals(&mut self) -> Vec<SignedSignal> {
        std::iter::from_fn(|| self.sent.try_recv().ok())
            .map(|m| match m {
                ClientMessage::Relay { envelope, .. } => {
                    serde_json::from_str(&envelope.payload).unwrap()
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// 상대 엔진이 보낸 시그널을 모두 받는다.
    async fn take_from(&mut self, other: &mut Side) {
        for s in other.signals() {
            self.e
                .on_signaling(SignalingEvent::Signal {
                    from: s.from,
                    session: s.session,
                    body: s.body,
                })
                .await;
        }
    }

    async fn hear(&mut self, from: PublicKey, m: ControlMessage) {
        self.e
            .on_pc_event(from, PcEvent::ControlMessage(m.encode()))
            .await;
    }

    fn encoding(&mut self, k: &PublicKey) -> libwebrtc::rtp_parameters::RtpEncodingParameters {
        let sender = self.s(k).video_sender.as_ref().unwrap();
        sender.parameters().encodings[0].clone()
    }
}

/// 공개키가 작은 사람부터 `N`명.
fn identities<const N: usize>() -> [Identity; N] {
    let mut ids: Vec<_> = (0..N).map(|_| Identity::generate().unwrap()).collect();
    ids.sort_by_key(|i| i.public_key());
    ids.try_into().ok().unwrap()
}

/// 제안과 응답까지 주고받는다. `a`의 키가 더 작아야 한다.
async fn negotiate(a: &mut Side, b: &mut Side, names: (&str, &str)) {
    let (ka, kb) = (a.e.me, b.e.me);
    b.friend_with(names.0, ka);
    a.e.friends.add(names.1, kb).unwrap();
    a.e.on_signaling(SignalingEvent::PeerJoined(kb)).await;
    b.take_from(a).await;
    a.take_from(b).await;
    a.s(&kb).connected = true;
    b.s(&ka).connected = true;
}

/// 협상을 마친 두 사람. `가`의 키가 작다.
async fn pair_with(a: CallConfig, b: CallConfig) -> (Side, Side) {
    let [ia, ib] = identities();
    let (mut a, mut b) = (Side::with(ia, a), Side::with(ib, b));
    negotiate(&mut a, &mut b, ("가", "나")).await;
    (a, b)
}

fn control_share(sharing: bool) -> ControlMessage {
    ControlMessage::Share {
        sharing,
        since: None,
    }
}

fn uplink(mbps: u64, basis: UplinkBasis) -> ControlMessage {
    ControlMessage::Uplink {
        bps: mbps * 1_000_000,
        basis,
        relayed: false,
        turn: vec![],
    }
}

// ── 도우미 ──

#[test]
fn relay_candidates_are_recognized() {
    let relay = "candidate:1 1 udp 41885439 203.0.113.5 50000 typ relay raddr 0.0.0.0 rport 0";
    let host = "candidate:2 1 udp 2122260223 192.168.0.10 54321 typ host generation 0";
    let srflx =
        "candidate:3 1 udp 1686052607 198.51.100.7 6000 typ srflx raddr 192.168.0.10 rport 54321";
    assert!(is_relay_candidate(relay));
    assert!(!is_relay_candidate(host));
    assert!(!is_relay_candidate(srflx));
    assert!(!is_relay_candidate("garbage"));
}

#[test]
fn turn_server_is_required_to_hide_ip() {
    let server = |url: &str| IceServerConfig {
        urls: vec![url.into()],
        ..Default::default()
    };
    let (stun, turn) = (
        server("stun:example.com:3478"),
        server("turn:example.com:3478?transport=udp"),
    );
    assert!(!has_turn_server(&[]));
    assert!(!has_turn_server(std::slice::from_ref(&stun)));
    assert!(has_turn_server(&[stun, turn]));
    assert!(has_turn_server(&[server("turns:example.com:5349")]));
}

#[tokio::test]
async fn hiding_ip_without_turn_never_starts() {
    let mut c = config();
    c.hide_ip = true;
    let id = Arc::new(Identity::generate().unwrap());
    let e = match start_call(id, Friends::default(), c).await {
        Ok(_) => panic!("시작하면 안 됨"),
        Err(e) => e,
    };
    assert!(e.to_string().contains("TURN"), "{e}");
}

#[test]
fn hiding_ip_collects_only_relay_candidates() {
    let mut c = config();
    c.ice_servers = vec![IceServerConfig {
        urls: vec!["turn:a:1".into()],
        username: "u".into(),
        password: "p".into(),
    }];
    let open = rtc_config(&c);
    assert!(!matches!(open.ice_transport_type, IceTransportsType::Relay));
    let server = &open.ice_servers[0];
    assert_eq!(server.urls, ["turn:a:1"]);
    assert_eq!((&server.username[..], &server.password[..]), ("u", "p"));
    c.hide_ip = true;
    let hidden = rtc_config(&c).ice_transport_type;
    assert!(matches!(hidden, IceTransportsType::Relay));
}

#[test]
fn inbox_allows_a_burst_then_twenty_per_second() {
    let mut inbox = Inbox::new();
    let t0 = inbox.last;
    assert_eq!((0..50).filter(|_| inbox.allow(t0)).count(), 40);
    assert_eq!(inbox.dropped, 10);
    let count = |inbox: &mut Inbox, at| (0..50).filter(|_| inbox.allow(at)).count();
    assert_eq!(count(&mut inbox, t0 + Duration::from_secs(1)), 20);
    assert_eq!(count(&mut inbox, t0 + Duration::from_secs(100)), 40);
}

// ── 손잡이 ──

fn handle() -> (CallHandle, mpsc::UnboundedReceiver<Command>) {
    let (commands, rx) = mpsc::unbounded_channel();
    let handle = CallHandle {
        commands,
        local_audio: None,
        share: LocalShare::new(),
        camera: camera::LocalCamera::new(),
        encoders: EncoderInfo {
            software: vec!["VP8".into()],
            ..Default::default()
        },
        task: None,
    };
    (handle, rx)
}

#[tokio::test]
async fn handle_passes_orders_to_the_engine() {
    let (h, mut rx) = handle();
    let k = key();
    h.send_text("안녕").unwrap();
    assert!(matches!(rx.try_recv(), Ok(Command::SendText(t)) if t == "안녕"));
    h.set_muted(true).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Command::SetMuted(true))));
    h.kick(k).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Command::Kick(x)) if x == k));
    h.block(k).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Command::Block(x)) if x == k));
    h.add_friend("가", k).unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::AddFriend(f)) if f.name == "가" && f.key == k
    ));
    assert!(h.video_encoders().has("VP8"));
    assert!(h.local_audio().is_none());

    // 물어보는 것은 엔진이 답할 때까지 기다린다
    let (stats, ()) = tokio::join!(h.stats(), async {
        let Some(Command::Stats(reply)) = rx.recv().await else {
            panic!("통계 요청이어야 함");
        };
        reply.send(vec![PeerStats::default()]).unwrap();
    });
    assert_eq!(stats.unwrap().len(), 1);
    let (uplinks, ()) = tokio::join!(h.uplinks(), async {
        let Some(Command::Uplinks(reply)) = rx.recv().await else {
            panic!("업로드 요청이어야 함");
        };
        drop(reply);
    });
    assert!(uplinks.is_err());

    drop(rx);
    assert!(h.send_text("x").is_err() && h.set_muted(false).is_err());
    assert!(h.kick(k).is_err() && h.block(k).is_err());
    assert!(h.add_friend("가", k).is_err());
    assert!(h.stats().await.is_err() && h.uplinks().await.is_err());
}

#[tokio::test]
async fn handle_starts_and_stops_sharing() {
    let (h, mut rx) = handle();
    h.stop_share();
    assert!(rx.try_recv().is_err(), "공유 중이 아니면 알릴 것도 없다");
    let pattern = |fps| CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        fps,
        ..CaptureConfig::default()
    };
    assert!(h.start_share(pattern(0)).is_err());
    assert!(!h.is_sharing() && h.share_counters().is_none());
    h.start_share(pattern(5)).unwrap();
    assert!(h.is_sharing() && h.share_counters().is_some());
    // 첫 화면을 찍은 일도 엔진에 넘긴다. 그때까지 기다렸다가 멈춘다
    let mut changes = vec![];
    let mut captured = false;
    while changes.len() < 2 {
        match rx.recv().await {
            Some(Command::ShareChanged {
                sharing,
                fps,
                reason,
            }) => changes.push((sharing, fps, reason)),
            Some(Command::ShareOpening { picking: false }) => {}
            Some(Command::Capture(CaptureEvent::Started { width: 64, .. })) => {
                captured = true;
                h.stop_share();
            }
            _ => panic!("다른 명령은 없어야 함"),
        }
    }
    assert_eq!(changes, [(true, Some(5), None), (false, None, None)]);
    assert!(captured && !h.is_sharing());
    h.start_share(pattern(5)).unwrap();
    let share = h.share.clone();
    h.hang_up().await;
    assert!(!share.is_sharing(), "끊으면 캡처도 멈춘다");
}

#[tokio::test]
async fn dropping_the_handle_stops_the_capture() {
    let (h, _rx) = handle();
    let config = CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        fps: 5,
        ..CaptureConfig::default()
    };
    h.start_share(config).unwrap();
    let share = h.share.clone();
    assert!(share.is_sharing());
    drop(h);
    assert!(!share.is_sharing());
}

// ── 방 ──

#[tokio::test]
async fn first_person_in_the_room_is_the_host() {
    let mut s = Side::new();
    s.e.announced_host = None;
    s.e.announce_host();
    let a = s.friend("가");
    s.e.on_signaling(SignalingEvent::PeerJoined(a)).await;
    let log = s.log();
    assert_eq!(log[0], r#"Host { name: "나", me: true }"#);
    assert_eq!(log.iter().filter(|l| l.starts_with("Host")).count(), 1);
    // 두 번 들어왔다고 와도 순서에는 한 번만
    assert_eq!(s.e.order, [s.e.me, a]);
    // 내가 가장 먼저가 아니게 되면
    s.e.order = vec![a, s.e.me];
    s.e.announce_host();
    assert_eq!(s.log(), [r#"Host { name: "가", me: false }"#]);
    s.e.on_signaling(SignalingEvent::PeerLeft {
        peer: a,
        lost: false,
    })
    .await;
    assert!(s.log().contains(&r#"Host { name: "나", me: true }"#.into()));
    assert!(!s.e.present.contains(&a));
}

#[tokio::test]
async fn only_friends_are_connected() {
    let [small, me, big] = identities();
    let mut s = Side::with(me, config());
    let (small, big) = (small.public_key(), big.public_key());
    let (stranger, blocked) = (key(), key());
    s.e.friends.add("작은", small).unwrap();
    s.e.friends.add("큰", big).unwrap();
    s.e.friends.block_key("차단", blocked);
    let me = s.e.me;
    s.e.on_peer_present(me).await;
    assert!(!s.e.present.contains(&me));
    s.e.on_peer_present(blocked).await;
    assert_eq!(s.log(), Vec::<String>::new());
    s.e.on_peer_present(stranger).await;
    assert!(matches!(&s.events()[..], [CallEvent::StrangerIgnored { key }] if *key == stranger));
    // 키가 작은 쪽이 제안을 보낸다. 큰 쪽은 기다린다
    s.e.on_peer_present(small).await;
    assert_eq!(s.log(), [r#"Connecting { name: "작은" }"#]);
    assert!(s.signals().is_empty() && s.e.sessions.is_empty());
    s.e.on_peer_present(big).await;
    assert_eq!(s.log(), [r#"Connecting { name: "큰" }"#]);
    let sent = s.signals();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, big);
    assert!(matches!(
        &sent[0].body,
        SignalBody::Offer { prefer: None, .. }
    ));
    // 이미 잇는 중이면 다시 하지 않는다
    s.e.on_peer_present(big).await;
    assert!(s.log().is_empty() && s.signals().is_empty());
    assert_eq!(s.e.present.len(), 4);
}

#[tokio::test]
async fn ninth_person_is_not_connected() {
    let mut s = Side::new();
    for i in 0..6 {
        s.connected(&format!("친구{i}"));
    }
    let seventh = s.friend("일곱째");
    s.e.on_peer_present(seventh).await;
    assert_eq!(s.log(), [r#"Connecting { name: "일곱째" }"#]);
    if !s.e.sessions.contains_key(&seventh) {
        s.session(seventh, true);
    }
    let late = s.friend("늦은");
    s.e.on_peer_present(late).await;
    let log = s.log();
    assert!(log[0].contains("최대 8명"), "{log:?}");
    assert!(!s.e.sessions.contains_key(&late));
}

#[tokio::test]
async fn waiting_is_announced_when_everyone_left() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.e.on_signaling(SignalingEvent::PeerLeft {
        peer: a,
        lost: false,
    })
    .await;
    assert_eq!(s.log(), [r#"PeerLeft { name: "가" }"#]);
    s.e.on_signaling(SignalingEvent::PeerLeft {
        peer: b,
        lost: false,
    })
    .await;
    assert_eq!(
        s.log(),
        [r#"PeerLeft { name: "나나" }"#, "WaitingForFriend"]
    );
    s.e.on_signaling(SignalingEvent::PeerLeft {
        peer: b,
        lost: false,
    })
    .await;
    assert!(s.log().is_empty(), "이미 나간 사람은 다시 알리지 않는다");
}

// ── 내보내기와 차단 ──

#[tokio::test]
async fn only_the_host_can_kick() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.e.order = vec![a, s.e.me, b];
    s.e.kick(b).await;
    let log = s.log();
    assert!(
        log[0].contains("방장만") && log[0].contains("가"),
        "{log:?}"
    );
    assert!(s.e.sessions.contains_key(&b) && s.control().is_empty());

    s.e.order = vec![s.e.me, a, b];
    let me = s.e.me;
    s.e.kick(me).await;
    assert!(s.log().is_empty());
    s.e.kick(b).await;
    assert_eq!(s.log(), [r#"PeerKicked { name: "나나", by: "나" }"#]);
    let msg = ControlMessage::Kick { key: b.to_string() };
    let told = s.control();
    assert!(told.contains(&(a, msg.clone())) && told.contains(&(b, msg)));
    assert!(!s.e.sessions.contains_key(&b));
    // 다시 들어와도 잇지 않는다
    s.e.on_signaling(SignalingEvent::PeerJoined(b)).await;
    s.e.connect_to(b).await;
    assert!(!s.e.sessions.contains_key(&b));
    assert!(s.log().is_empty());
}

#[tokio::test]
async fn kick_is_followed_only_from_the_host() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.e.order = vec![a, s.e.me, b];
    let kick = |k: String| ControlMessage::Kick { key: k };
    s.hear(b, kick(a.to_string())).await;
    s.hear(a, kick("깨진 키".into())).await;
    assert!(s.log().is_empty() && s.e.sessions.len() == 2);
    s.hear(a, kick(b.to_string())).await;
    assert_eq!(s.log(), [r#"PeerKicked { name: "나나", by: "가" }"#]);
    assert!(s.e.banned.contains(&b) && !s.e.sessions.contains_key(&b));
    s.hear(a, kick(b.to_string())).await;
    assert!(s.log().is_empty(), "한 번만 알린다");
    let me = s.e.me.to_string();
    s.hear(a, kick(me)).await;
    assert!(s.e.quit.as_ref().unwrap().contains("가 님"));
}

#[tokio::test]
async fn blocking_ends_the_connection() {
    let mut s = Side::new();
    let a = s.connected("가");
    let me = s.e.me;
    s.e.block(me);
    assert!(s.log().is_empty());
    s.e.retry.insert(a, Instant::now());
    s.e.block(a);
    assert_eq!(
        s.log(),
        ["WaitingForFriend", r#"PeerBlocked { name: "가" }"#]
    );
    assert!(s.e.retry.is_empty());
    // 차단한 사람의 시그널은 버린다
    s.e.on_signaling(SignalingEvent::Signal {
        from: a,
        session: "s".into(),
        body: SignalBody::Candidate {
            mid: "0".into(),
            mline_index: 0,
            candidate: String::new(),
        },
    })
    .await;
    assert!(s.e.pending.is_empty() && s.e.held.is_empty());
}

// ── 통화 중에 친구 되기 ──

#[tokio::test]
async fn offer_from_a_stranger_is_used_once_we_are_friends() {
    let [ia, ib] = identities();
    let (mut a, mut b) = (Side::with(ia, config()), Side::with(ib, config()));
    let (ka, kb) = (a.e.me, b.e.me);
    a.friend_with("나", kb);
    b.e.on_signaling(SignalingEvent::PeerJoined(ka)).await;
    a.e.connect_to(kb).await;
    b.take_from(&mut a).await;
    assert!(b.signals().is_empty() && b.e.sessions.is_empty());
    assert_eq!(b.e.held[&ka].signals.len(), 1);
    let friend = |key| Friend {
        name: "가".into(),
        key,
        color: None,
    };
    let me = b.e.me;
    b.e.add_friend(friend(me)).await;
    let blocked = key();
    b.e.friends.block_key("나쁜이", blocked);
    b.e.add_friend(friend(blocked)).await;
    assert!(b.e.friends.friends.is_empty());
    b.e.add_friend(friend(ka)).await;
    assert!(b.e.friends.contains(&ka) && b.e.held.is_empty());
    let sent = b.signals();
    assert!(matches!(&sent[..], [s] if matches!(s.body, SignalBody::Answer { .. })));
    // 방에 없는 사람은 친구가 되어도 잇지 않는다
    let away = key();
    b.e.add_friend(friend(away)).await;
    assert!(b.e.friends.contains(&away) && !b.e.sessions.contains_key(&away));
    assert!(b.e.retry.is_empty() && !b.e.present.contains(&away));
    let friends = b.e.friends.friends.len();
    // 다시 알려 줘도 새로 잇지 않는다
    let generation = b.e.generation;
    b.e.add_friend(friend(ka)).await;
    assert_eq!(b.e.generation, generation);
    assert_eq!(b.e.friends.friends.len(), friends);
}

#[tokio::test]
async fn signals_of_strangers_are_held_within_limits() {
    let mut s = Side::new();
    let (a, away) = (key(), key());
    s.e.present.insert(a);
    let offer = |n: usize| SignalBody::Offer {
        sdp: "x".repeat(n),
        prefer: None,
    };
    let candidate = |n: usize| SignalBody::Candidate {
        mid: "0".into(),
        mline_index: 0,
        candidate: "x".repeat(n),
    };
    let held = |s: &Side| s.e.held.get(&a).map(|h| (h.signals.len(), h.bytes));
    s.e.hold_signal(away, "s".into(), offer(1));
    s.e.hold_signal(a, "s".into(), candidate(1));
    assert!(s.e.held.is_empty(), "방에 없거나 제안 없이 온 것은 버린다");
    s.e.hold_signal(a, "s".into(), offer(10));
    s.e.hold_signal(a, "s".into(), candidate(5));
    assert_eq!(held(&s), Some((2, 15)));
    s.e.hold_signal(a, "s".into(), offer(7));
    assert_eq!(held(&s), Some((1, 7)), "새 제안이 오면 앞의 것은 버린다");
    for _ in 0..100 {
        s.e.hold_signal(a, "s".into(), candidate(1));
    }
    assert_eq!(held(&s), Some((MAX_HELD_SIGNALS, 7 + 63)));
    s.e.hold_signal(a, "s".into(), offer(MAX_HELD_BYTES));
    s.e.hold_signal(a, "s".into(), candidate(1));
    assert_eq!(held(&s), Some((1, MAX_HELD_BYTES)));
    s.e.hold_signal(a, "s".into(), offer(MAX_HELD_BYTES + 1));
    assert_eq!(held(&s), Some((0, 0)));
    s.e.hold_signal(a, "s".into(), SignalBody::Bye);
    assert_eq!(held(&s), None);
}

// ── 협상 ──

#[tokio::test]
async fn offer_and_answer_set_up_everything() {
    let (mut a, mut b) = pair_with(config(), config()).await;
    let (ka, kb) = (a.e.me, b.e.me);
    assert_eq!(a.log(), [r#"Connecting { name: "나" }"#]);
    assert!(b.log().is_empty());
    for (s, other) in [(&mut a, kb), (&mut b, ka)] {
        let encoding = s.encoding(&other);
        // 기본 60fps, 크기를 모르면 1080p로 보고 자동 상한 6Mbps
        assert_eq!(encoding.max_bitrate, Some(6_000_000));
        assert_eq!(encoding.max_framerate, Some(60.0));
        let session = s.s(&other);
        assert!(session.remote_session.is_some());
        // 마이크 소리, 화면, 공유 소리 모두 암호화한다
        assert_eq!(session.sender_cryptors.len(), 4);
        assert_eq!(session.receiver_cryptors.len(), 4);
        // 공유 소리는 음악이 뭉개지지 않게 목소리(32kbps)보다 넉넉히 보낸다
        let share_audio = session.share_audio_sender.clone().expect("공유 소리 자리");
        assert_eq!(
            share_audio.parameters().encodings[0].max_bitrate,
            Some(crate::share_audio::SHARE_AUDIO_MAX_BITRATE)
        );
        assert_eq!(
            share_audio.track().map(|t| t.id()).as_deref(),
            Some(crate::share_audio::SHARE_AUDIO_TRACK)
        );
        assert!(session.video_sender_cryptor.is_some());
        assert!(session.local_track.is_some());
        assert!(session.control_channel.is_some() && session.probe_channel.is_some());
        s.e.attach_cryptors(&other);
        assert_eq!(s.s(&other).sender_cryptors.len(), 4, "한 번만 붙인다");
    }
    assert!(a.s(&kb).offerer && !b.s(&ka).offerer);
    // 이미 응답을 받은 뒤에 온 응답은 무시한다
    let session = a.s(&kb).remote_session.clone();
    a.e.on_signal(
        kb,
        "다른 세션".into(),
        SignalBody::Answer {
            sdp: "깨짐".into()
        },
    )
    .await
    .unwrap();
    assert_eq!(a.s(&kb).remote_session, session);
}

/// 엔진 여럿이 서로의 시그널과 libwebrtc 알림을 주고받으며 `d` 동안 돈다.
async fn run_together(sides: &mut [Side], d: Duration) {
    let until = Instant::now() + d;
    while Instant::now() < until {
        for i in 0..sides.len() {
            while let Ok((generation, ev)) = sides[i].pc.try_recv() {
                let of = |s: &&Session| s.generation == generation;
                let peer = sides[i].e.sessions.values().find(of).map(|s| s.peer);
                if let Some(peer) = peer {
                    sides[i].e.on_pc_event(peer, ev).await;
                }
            }
            for s in sides[i].signals() {
                let to = sides.iter_mut().find(|o| o.e.me == s.to).unwrap();
                let signal = SignalingEvent::Signal {
                    from: s.from,
                    session: s.session,
                    body: s.body,
                };
                to.e.on_signaling(signal).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// 한 친구의 인터넷이 느려 그 연결의 fps를 낮춰도, 나머지가 보는 화면과 얼굴은 그대로다 (#237).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_slow_friend_does_not_slow_the_others() {
    let mut sides = identities::<3>().map(|i| Side::with(i, config()));
    let keys = [0, 1, 2].map(|i| sides[i].e.me);
    for (i, side) in sides.iter_mut().enumerate() {
        for j in (0..3).filter(|j| *j != i) {
            side.friend_with(["가", "나", "다"][j], keys[j]);
        }
    }
    for (i, side) in sides.iter_mut().enumerate() {
        for j in (0..3).filter(|j| *j != i) {
            let joined = SignalingEvent::PeerJoined(keys[j]);
            side.e.on_signaling(joined).await;
        }
    }
    let all_connected = async {
        let both = |s: &Side| s.e.sessions.values().filter(|s| s.connected).count() == 2;
        while !sides.iter().all(both) {
            run_together(&mut sides, Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all_connected)
        .await
        .expect("연결");

    let screen = CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 320,
            height: 180,
        },
        fps: 30,
        ..CaptureConfig::default()
    };
    sides[0].e.share.start(screen, |_| {}, |_| {}).unwrap();
    let face = crate::camera::CameraTarget::Pattern {
        width: 320,
        height: 180,
        person: 0,
    };
    let face = Camera::open(face, |_| {}, |_| {}).unwrap();
    sides[0].e.camera.start(face, |_, _| {});
    sides[0].e.on_camera_on();
    for k in [keys[1], keys[2]] {
        let want = ControlMessage::CameraWant { height: 180 };
        sides[0].hear(k, want).await;
    }
    run_together(&mut sides, Duration::from_secs(2)).await;

    // libwebrtc가 느린 연결에서 하듯, 나에게 가는 영상만 1초에 1장으로 묶는다
    let slow = sides[0].s(&keys[1]);
    for sender in [&slow.video_sender, &slow.camera_sender] {
        let sender = sender.as_ref().unwrap();
        let mut params = sender.parameters();
        params.encodings[0].max_framerate = Some(1.0);
        sender.set_parameters(params).unwrap();
    }
    run_together(&mut sides, Duration::from_secs(2)).await;
    sides[0].e.read_stats().await;
    run_together(&mut sides, Duration::from_secs(3)).await;
    let stats = sides[0].e.read_stats().await;
    let fps = |name: &str| {
        let p = stats.iter().find(|p| p.name == name).unwrap();
        let of = |v: &Option<crate::quality::VideoSendStats>| v.as_ref().map_or(0.0, |v| v.fps);
        (of(&p.stats.video_send), of(&p.stats.camera_send))
    };
    let (slow, fine) = (fps("나"), fps("다"));
    // 시험 기계가 바쁘면 멀쩡한 쪽도 30장이 안 나온다. 묶은 1장과 뚜렷이 다르기만 하면 된다.
    assert!(slow.0 <= 2.5 && slow.1 <= 2.5, "느린 친구: {slow:?}");
    assert!(fine.0 >= 5.0 && fine.1 >= 5.0, "멀쩡한 친구: {fine:?}");
}

/// 암호화는 연결이 이어질 수 있기 전에 붙어 있어야 한다: 제안과 응답을 내보내기 전에 (#156).
#[tokio::test]
async fn encryption_is_attached_before_offer_and_answer_go_out() {
    let [ia, ib] = identities();
    let (mut a, mut b) = (Side::with(ia, config()), Side::with(ib, config()));
    let (ka, kb) = (a.e.me, b.e.me);
    b.friend_with("가", ka);
    a.e.friends.add("나", kb).unwrap();
    a.e.on_signaling(SignalingEvent::PeerJoined(kb)).await;
    // 소리와 화면 자리마다 하나씩
    let all = |s: &Session| {
        let n = s.pc.transceivers().len();
        n >= 2 && s.sender_cryptors.len() == n && s.receiver_cryptors.len() == n
    };
    assert!(all(a.s(&kb)), "제안하는 쪽");
    b.take_from(&mut a).await;
    assert!(all(b.s(&ka)), "응답하는 쪽");
    a.take_from(&mut b).await;
    assert!(all(a.s(&kb)), "응답을 받고 또 붙이지 않는다");
}

/// 엔진이 응답을 처리하다 늦어져 연결이 먼저 이어져도, 상대의 암호화된 화면이 디코더로 바로 들어가지
/// 않는다 (#156). 들어가면 디코더가 깨진 첫 화면을 받은 것으로 치고 3초쯤 멈춘다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pictures_wait_for_the_key_even_if_the_engine_is_late() {
    let [ia, ib] = identities();
    let (mut a, mut b) = (Side::with(ia, config()), Side::with(ib, config()));
    let (ka, kb) = (a.e.me, b.e.me);
    // 두 사람 모두 연결되기 전에 공유를 켰다
    for s in [&a, &b] {
        let capture = CaptureConfig {
            target: crate::capture::CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 15,
            ..CaptureConfig::default()
        };
        s.e.share.start(capture, |_| {}, |_| {}).unwrap();
    }
    b.friend_with("가", ka);
    a.e.friends.add("나", kb).unwrap();
    a.e.on_signaling(SignalingEvent::PeerJoined(kb)).await;
    b.take_from(&mut a).await;
    let answer = b.signals().into_iter().find_map(|s| match s.body {
        SignalBody::Answer { sdp } => Some(sdp),
        _ => None,
    });
    let answer = SessionDescription::parse(&answer.unwrap(), SdpType::Answer).unwrap();

    // 가의 엔진은 응답을 libwebrtc에 넣은 데서 멈춰 있고, 그 사이 연결이 이어진다
    let (pa, pb) = (a.s(&kb).pc.clone(), b.s(&ka).pc.clone());
    pa.set_remote_description(answer).await.unwrap();
    let alive = Alive::default();
    let mut videos = (None, None);
    let mut connected = (false, false);
    let all = async {
        while connected != (true, true) || videos.0.is_none() || videos.1.is_none() {
            let (ev, other, video, connected) = tokio::select! {
                Some((_, ev)) = a.pc.recv() => (ev, &pb, &mut videos.0, &mut connected.0),
                Some((_, ev)) = b.pc.recv() => (ev, &pa, &mut videos.1, &mut connected.1),
            };
            match ev {
                PcEvent::Candidate {
                    mid,
                    mline_index,
                    candidate,
                } => add_candidate(other, &mid, mline_index, &candidate).await,
                PcEvent::State(PeerConnectionState::Connected) => *connected = true,
                PcEvent::Track {
                    track: MediaStreamTrack::Video(v),
                    camera: false,
                    ..
                } => *video = Some(RemoteVideo::new(v, alive.life())),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .expect("연결");

    for (name, me, other, from, video) in [
        ("가", &a, &b, kb, videos.0.as_mut().unwrap()),
        ("나", &b, &a, ka, videos.1.as_mut().unwrap()),
    ] {
        // 암호화된 화면이 왔고, 키가 없어 풀지 못한다
        let state = || me.e.keys.state_of(&from.to_string());
        let until = Instant::now() + Duration::from_secs(10);
        while state() == MediaEncryption::Unknown && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(state(), MediaEncryption::MissingKey, "{name}");
        let early = tokio::time::timeout(Duration::from_millis(500), video.next_frame()).await;
        assert!(early.is_err(), "{name}: 풀지 못한 화면이 디코더로 들어감");

        // 키를 받으면 온전한 화면이 이어서 온다
        let (index, key) = other.e.keys.current();
        me.e.keys
            .set_peer_key(&from.to_string(), index as u8, &encode_hex(&key))
            .unwrap();
        let mut last = None;
        for _ in 0..5 {
            let frame = tokio::time::timeout(Duration::from_secs(10), video.next_frame()).await;
            let frame = frame.expect("키를 받은 뒤 화면이 오지 않음").unwrap();
            let (w, h) = (frame.buffer.width(), frame.buffer.height());
            let mut rgba = vec![0u8; crate::video::rgba_len(w, h)];
            crate::video::write_rgba(frame.buffer.as_ref(), &mut rgba);
            last = crate::video::TestPattern::read_counter(&rgba, w, h);
        }
        assert!(last.is_some(), "{name}: 화면이 깨져 번호를 읽지 못함");
        assert_eq!(state(), MediaEncryption::Ok, "{name}");
    }
    for s in [&mut a, &mut b] {
        s.e.share.stop();
        s.e.teardown_all();
    }
}

#[tokio::test]
async fn share_audio_problem_is_told_and_the_screen_goes_on() {
    let mut s = Side::new();
    s.e.on_share_audio_problem("이 운영체제에서는 컴퓨터 소리를 녹음할 수 없어요".into());
    assert_eq!(
        s.log(),
        [
            r#"Warning("컴퓨터 소리는 보내지 못해요 (이 운영체제에서는 컴퓨터 소리를 녹음할 수 없어요). 화면만 공유해요.")"#
        ]
    );
}

/// 컴퓨터 소리는 첫 화면을 찍은 뒤에 녹음한다. 맥 고르기 화면에서 창을 고르는 동안이나
/// 고르기를 취소했을 때 소리가 나가면 안 된다 (#155).
#[tokio::test]
async fn share_sound_starts_with_the_first_picture() {
    let mut s = Side::new();
    let capture = |audio| CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        fps: 15,
        audio,
        ..CaptureConfig::default()
    };
    let started = || CaptureEvent::Started {
        width: 64,
        height: 64,
    };
    // 첫 화면 전에는 녹음하지 않는다
    s.e.share.start(capture(true), |_| {}, |_| {}).unwrap();
    assert!(!s.e.share.sending_audio(), "첫 화면 전에 소리가 나감");
    s.e.on_capture_event(started());
    assert!(s.e.share.sending_audio(), "첫 화면과 함께 소리가 나가야 함");
    s.e.on_capture_event(CaptureEvent::Resized {
        width: 32,
        height: 32,
    });
    assert!(s.e.share.sending_audio());

    // 고르기를 취소하면(첫 화면 없이 끝남) 소리는 한 번도 나가지 않는다
    s.e.share.start(capture(true), |_| {}, |_| {}).unwrap();
    assert!(!s.e.share.sending_audio());
    s.e.on_capture_event(CaptureEvent::Failed("고르지 않음".into()));
    assert!(!s.e.share.sending_audio());
    s.e.on_capture_event(started());
    assert!(
        !s.e.share.sending_audio(),
        "끝난 공유의 늦은 알림으로 시작하지 않는다"
    );

    // 소리를 끄고 공유하면 첫 화면 뒤에도 녹음하지 않는다
    s.e.on_share_opening(false);
    s.e.share.start(capture(false), |_| {}, |_| {}).unwrap();
    s.e.on_capture_event(started());
    assert!(!s.e.share.sending_audio());
    s.e.share.stop();
}

#[tokio::test]
async fn codec_picked_by_one_side_is_used_by_both() {
    let codec = |s: &mut Side, k| {
        let sender = s.s(&k).video_sender.clone().unwrap();
        sender.parameters().codecs[0].mime_type.clone()
    };
    let vp8 = || {
        let mut c = config();
        c.share.codec = crate::quality::ShareCodec::Vp8;
        c
    };
    for (ca, cb) in [(vp8(), config()), (config(), vp8())] {
        let (mut a, mut b) = pair_with(ca, cb).await;
        let (ka, kb) = (a.e.me, b.e.me);
        assert_eq!(codec(&mut a, kb), "video/VP8");
        assert_eq!(codec(&mut b, ka), "video/VP8");
    }
}

#[tokio::test]
async fn wrong_offers_are_refused() {
    let [small, me, big] = identities();
    let mut s = Side::with(me, config());
    let (small, big) = (small.public_key(), big.public_key());
    s.friend_with("작은", small);
    s.friend_with("큰", big);
    let offer = || SignalBody::Offer {
        sdp: "깨짐".into(),
        prefer: None,
    };
    s.e.on_friend_signal(big, "s".into(), offer()).await;
    assert!(s.log()[0].contains("내가 제안하는 쪽"));
    assert!(s.e.sessions.is_empty());
    s.e.on_friend_signal(small, "s".into(), offer()).await;
    assert!(s.log()[0].contains("해석 실패"));
    for i in 0..7 - s.e.sessions.len() {
        s.connected(&format!("친구{i}"));
    }
    let [ia, _] = identities();
    let extra = ia.public_key();
    if extra < s.e.me {
        s.friend_with("더", extra);
        s.e.on_friend_signal(extra, "s".into(), offer()).await;
        assert!(s.log()[0].contains("이미 최대"));
    }
}

#[tokio::test]
async fn new_offer_replaces_the_old_connection() {
    let (mut a, mut b) = pair_with(config(), config()).await;
    let (ka, kb) = (a.e.me, b.e.me);
    let old = b.s(&ka).generation;
    b.events();
    a.e.teardown(&kb);
    a.e.connect_to(kb).await;
    b.take_from(&mut a).await;
    assert_ne!(b.s(&ka).generation, old);
    assert_eq!(b.log(), [r#"Connecting { name: "가" }"#]);
}

#[tokio::test]
async fn early_candidates_wait_for_the_answer() {
    let mut s = Side::new();
    let a = s.friend("가");
    let candidate = |session: &str, i: usize| SignalingEvent::Signal {
        from: a,
        session: session.into(),
        body: SignalBody::Candidate {
            mid: i.to_string(),
            mline_index: 0,
            candidate: String::new(),
        },
    };
    for i in 0..MAX_PENDING_CANDIDATES + 5 {
        s.e.on_signaling(candidate("s", i)).await;
    }
    let queue = &s.e.pending[&a];
    assert_eq!(queue.len(), MAX_PENDING_CANDIDATES);
    assert_eq!(queue[0].mid, "5", "오래된 것부터 버린다");
    s.session(a, false);
    s.e.flush_pending(&a).await;
    assert_eq!(s.e.pending.len(), 1, "원격 SDP를 받기 전에는 그대로 둔다");
    s.e.set_remote_session(&a, "s");
    s.e.flush_pending(&a).await;
    assert!(s.e.pending.is_empty());
    // 같은 세션이면 바로 쓰고, 다른 세션이면 들고 있는다
    s.e.on_signaling(candidate("s", 1)).await;
    assert!(s.e.pending.is_empty());
    s.e.on_signaling(candidate("t", 1)).await;
    assert_eq!(s.e.pending[&a].len(), 1);
}

// ── 끊김과 다시 잇기 ──

#[tokio::test]
async fn stuck_connections_start_over() {
    let [small, me, big] = identities();
    let mut s = Side::with(me, config());
    let (small, big) = (small.public_key(), big.public_key());
    s.friend_with("작은", small);
    s.friend_with("큰", big);
    let done = s.connected("이어짐");
    s.session(small, false);
    s.session(big, false);
    let started = s.s(&small).started;
    s.s(&big).started = started;
    s.e.expire_stuck(started + CONNECT_TIMEOUT - Duration::from_millis(1));
    assert_eq!(s.e.sessions.len(), 3);
    let at = started + CONNECT_TIMEOUT;
    s.e.expire_stuck(at);
    assert_eq!(s.e.sessions.keys().collect::<Vec<_>>(), [&done]);
    // 내가 제안하는 쪽인 사람에게만 다시 건다
    assert_eq!(s.e.retry, HashMap::from([(big, at)]));
}

#[tokio::test]
async fn failed_connection_is_retried_by_the_offering_side() {
    for offering in [true, false] {
        let [small, big] = identities();
        let (me, other) = if offering { (small, big) } else { (big, small) };
        let mut s = Side::with(me, config());
        let a = s.friend_with("가", other.public_key());
        s.session(a, false);
        let before = Instant::now();
        s.e.on_pc_event(a, PcEvent::State(PeerConnectionState::Failed))
            .await;
        if let Some(at) = s.e.retry.get(&a) {
            assert!(*at >= before + RETRY_DELAY, "잠시 쉬었다가 다시 건다");
        }
        let log = s.log();
        assert!(log[0].contains("직접 연결 실패"), "{log:?}");
        assert_eq!(s.e.retry.contains_key(&a), offering);
        assert_eq!(log.len(), if offering { 1 } else { 2 });

        s.session(a, false);
        s.e.on_pc_event(a, PcEvent::State(PeerConnectionState::Connected))
            .await;
        assert!(s.log()[0].contains("Connected { name: \"가\""));
        assert!(s.s(&a).connected);
        s.e.on_pc_event(a, PcEvent::State(PeerConnectionState::Failed))
            .await;
        assert!(s.log()[0].contains("연결이 끊김"));
        assert!(s.e.sessions.is_empty());
    }
}

fn joined(peer: PublicKey) -> SignalingEvent {
    SignalingEvent::PeerJoined(peer)
}

fn left(peer: PublicKey, lost: bool) -> SignalingEvent {
    SignalingEvent::PeerLeft { peer, lost }
}

#[tokio::test]
async fn call_goes_on_without_the_server() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.friend("나나"));
    s.session(b, false);
    s.e.order = vec![b, a, s.e.me];
    s.e.announced_host = Some(b);
    s.e.retry.insert(b, Instant::now());
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    let log = s.log();
    assert!(log[0].starts_with(r#"ConnectionLost { name: "나나""#));
    assert_eq!(log[1..], ["ServerLost"]);
    assert!(s.e.quit.is_none() && s.e.retry.is_empty());
    assert!(s.e.sessions.contains_key(&a) && !s.e.sessions.contains_key(&b));
    // 직접 끊은 사람은 서버가 알려 주지 못하므로 직접 뺀다
    s.hear(a, ControlMessage::Bye).await;
    let log = s.log();
    assert!(
        log.contains(&r#"PeerLeft { name: "가" }"#.into()),
        "{log:?}"
    );
    assert_eq!(s.e.order, [b, s.e.me]);
    assert!(!s.e.present.contains(&a));
    // 나나는 돌아올 수 있으므로 기다린다
    assert!(s.e.quit.is_none() && s.e.present.contains(&b));
}

/// 서버와 끊긴 동안 연결이 끝난 친구는, 서버에 다시 붙었을 때 잇는다 (#236).
#[tokio::test]
async fn friends_lost_without_the_server_are_met_again() {
    let [small, big] = identities();
    let mut s = Side::with(small, config());
    let a = s.friend_with("가", big.public_key());
    s.session(a, true);
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    s.e.on_pc_event(a, PcEvent::State(PeerConnectionState::Failed))
        .await;
    assert!(s.e.sessions.is_empty() && s.e.retry.is_empty());
    s.e.connect_to(a).await;
    assert!(
        s.signals().is_empty(),
        "보낼 길이 없는 제안을 만들지 않는다"
    );
    s.log();

    // 그사이 모르는 사람도 들어와 있다
    let stranger = key();
    s.e.on_signaling(SignalingEvent::Rejoined(vec![stranger, a]))
        .await;
    let sent = s.signals();
    assert!(
        matches!(&sent[..], [m] if m.to == a && matches!(m.body, SignalBody::Offer { .. })),
        "{sent:?}"
    );
    let log = s.log();
    assert_eq!(log[0], "ServerBack");
    assert!(log.contains(&r#"Connecting { name: "가" }"#.into()));
    assert!(log[1].starts_with("StrangerIgnored"));

    // 다시 끊겼다 붙어도 같은 사람을 또 모르는 사람이라고 하지 않는다
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    s.e.on_signaling(SignalingEvent::Rejoined(vec![stranger]))
        .await;
    let log = s.log();
    assert!(!log.iter().any(|l| l.starts_with("Stranger")), "{log:?}");
    assert!(!s.e.present.contains(&a), "방에 없는 사람은 뺀다");
    assert_eq!(log.last().unwrap(), "WaitingForFriend");
}

/// 서버에 다시 붙어도 이어진 통화와 방장은 그대로다.
#[tokio::test]
async fn coming_back_keeps_calls_and_the_host() {
    let mut s = Side::new();
    let (host, here, slow) = (s.connected("방장"), s.connected("가"), s.connected("나"));
    let gone = s.friend("간사람");
    s.e.order = vec![host, gone, s.e.me, here, slow];
    s.e.announced_host = Some(host);
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    let new = key();
    s.e.friends.add("새사람", new).unwrap();
    // 서버가 다시 켜져서 차례가 뒤바뀌었고, '나'는 아직 안 돌아왔다
    s.e.on_signaling(SignalingEvent::Rejoined(vec![here, new, host]))
        .await;
    assert_eq!(s.e.order, [host, s.e.me, here, slow, new]);
    let left: Vec<PublicKey> = vec![host, here, slow];
    assert!(left.iter().all(|p| s.e.sessions.contains_key(p)));
    assert!(s.s(&slow).away && !s.s(&here).away);
    let log = s.log();
    assert!(!log.iter().any(|l| l.contains("Host")), "{log:?}");
    s.e.on_signaling(joined(slow)).await;
    assert!(!s.s(&slow).away);
    assert_eq!(s.e.order.iter().filter(|p| **p == slow).count(), 1);
}

/// 서버에도 못 붙고 혼자 남았으면 얼마 동안 기다리다 끝낸다. 모두 스스로 나갔으면 바로 끝낸다.
#[tokio::test]
async fn a_call_without_anyone_and_the_server_ends_after_a_while() {
    let t0 = Instant::now();
    let mut s = Side::new();
    let a = s.connected("가");
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    // 이어진 친구가 있으면 아무리 오래여도 끝내지 않는다
    s.e.quit_if_stranded(t0);
    s.e.quit_if_stranded(t0 + STRANDED_FOR * 2);
    assert!(s.e.quit.is_none());
    s.e.on_pc_event(a, PcEvent::State(PeerConnectionState::Failed))
        .await;
    // 기다리는 시간은 혼자가 된 때부터 센다
    let alone = t0 + STRANDED_FOR * 2;
    s.e.quit_if_stranded(alone);
    s.e.quit_if_stranded(alone + STRANDED_FOR - Duration::from_secs(1));
    assert!(s.e.quit.is_none());
    s.e.quit_if_stranded(alone + STRANDED_FOR);
    assert!(s.e.quit.is_some());

    // 그 전에 서버에 다시 붙으면 처음부터 다시 센다
    let mut s = Side::new();
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    assert!(
        s.e.quit.is_none(),
        "혼자 기다리던 중에도 바로 끝내지 않는다"
    );
    s.e.quit_if_stranded(t0);
    s.e.on_signaling(SignalingEvent::Rejoined(vec![])).await;
    s.e.quit_if_stranded(t0 + STRANDED_FOR);
    assert!(s.e.quit.is_none() && s.e.stranded.is_none());

    let mut s = Side::new();
    let a = s.connected("가");
    s.e.on_signaling(SignalingEvent::Retrying("꺼짐".into()))
        .await;
    s.hear(a, ControlMessage::Bye).await;
    assert!(s.e.quit.is_some());
}

/// 폐기된 키이거나 다른 기기가 자리를 대신하면 통화를 끝낸다.
#[tokio::test]
async fn being_removed_by_the_server_ends_the_call() {
    let mut s = Side::new();
    s.connected("가");
    s.e.on_signaling(SignalingEvent::Disconnected("다른 기기".into()))
        .await;
    assert_eq!(s.e.quit.as_deref(), Some("다른 기기"));
}

/// 서버가 그냥 "나감"이라고 하면 (스스로 나갔거나 폐기된 키) 연결이 살아 있어도 바로 끊는다.
#[tokio::test]
async fn only_a_lost_friend_is_kept() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나"));
    let order = s.e.order.clone();
    s.e.on_signaling(left(a, true)).await;
    assert!(
        s.log().is_empty(),
        "통화가 이어져 있으면 아무 말도 하지 않는다"
    );
    assert!(s.s(&a).away && !s.e.present.contains(&a));
    assert_eq!(s.e.order, order, "방장이 바뀌지 않는다");
    s.e.on_signaling(left(b, false)).await;
    assert!(s.log().contains(&r#"PeerLeft { name: "나" }"#.into()));
    assert!(!s.e.sessions.contains_key(&b));
    // 그 뒤에 스스로 끊으면 바로 사라진다
    s.hear(a, ControlMessage::Bye).await;
    assert!(s.e.sessions.is_empty());
    assert_eq!(s.e.order, [s.e.me]);

    // 아직 이어지지 않았으면 지킬 통화가 없다
    let c = s.friend("다");
    s.session(c, false);
    s.e.on_signaling(left(c, true)).await;
    assert!(s.e.sessions.is_empty());
}

/// 조용해진 연결: 서버도 끊겼다고 한 친구는 나간 것으로 하고, 방에 있는 친구와는 새로 잇는다.
#[tokio::test]
async fn a_silent_friend_is_let_go_or_called_again() {
    let mut ids = identities::<3>();
    ids.sort_by_key(|i| i.public_key());
    let [small, me, big] = ids;
    let mut s = Side::with(me, config());
    let (small, big) = (small.public_key(), big.public_key());
    let fourth = key();
    for (name, k) in [("작은", small), ("큰", big), ("간", fourth)] {
        s.friend_with(name, k);
        s.session(k, true);
    }
    s.e.on_signaling(left(fourth, true)).await;
    s.e.on_signaling(joined(small)).await;
    s.e.on_signaling(joined(big)).await;
    s.signals();
    s.log();

    // 마지막으로 패킷이 온 때부터 얼마나 지났는지에 따라
    let heard_at = Instant::now();
    for k in [small, big, fourth] {
        let pulse = &mut s.s(&k).pulse;
        *pulse = Pulse::new(heard_at - Duration::from_secs(2));
        pulse.read(heard_at - Duration::from_secs(1), 1);
        pulse.read(heard_at, 51);
    }
    let after = |ms| heard_at + Duration::from_millis(ms);
    s.e.judge_links(after(1400)).await;
    assert!(s.log().is_empty());
    s.e.judge_links(after(1600)).await;
    assert_eq!(s.log(), [r#"PeerLeft { name: "간" }"#]);
    assert!(!s.e.order.contains(&fourth));
    // 방에 있으면 와이파이가 바뀌는 시간만큼 더 기다린다
    s.e.judge_links(after(6400)).await;
    assert!(s.log().is_empty() && s.signals().is_empty());
    s.e.judge_links(after(6600)).await;
    let sent = s.signals();
    assert!(
        matches!(&sent[..], [m] if m.to == big && matches!(m.body, SignalBody::Offer { .. })),
        "키가 작은 쪽인 나만 제안한다: {sent:?}"
    );
    assert!(s.s(&small).connected, "상대가 제안하기를 기다린다");
}

/// 서버에 다시 붙은 친구에게는, 끊겨 있는 동안 보내서 사라진 제안을 다시 보낸다.
#[tokio::test]
async fn an_offer_sent_while_the_friend_was_away_is_sent_again() {
    for offering in [true, false] {
        let [small, big] = identities();
        let (me, other) = if offering { (small, big) } else { (big, small) };
        let mut s = Side::with(me, config());
        let a = s.friend_with("가", other.public_key());
        if offering {
            s.e.connect_to(a).await;
        } else {
            s.session(a, false);
        }
        let before = s.s(&a).generation;
        s.signals();
        s.e.on_signaling(joined(a)).await;
        assert_eq!(s.signals().len(), usize::from(offering));
        assert_eq!(s.s(&a).generation != before, offering);
    }
}

/// 소리를 계속 넣는다. 그래야 실제 통화처럼 패킷이 끊이지 않는다.
fn keep_talking(s: &Side) -> JoinHandle<()> {
    let EngineAudio::Synthetic(source) = &s.e.audio else {
        panic!("시험은 코드로 소리를 넣는다");
    };
    let input = LocalAudio {
        source: source.clone(),
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        loop {
            tick.tick().await;
            if input.push(&[0; 480]).await.is_err() {
                break;
            }
        }
    })
}

/// 실제 연결로: 서버와만 끊긴 친구와는 통화가 이어지고, 앱이 꺼진 친구는 3초 안에 사라진다 (#236).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_friend_stays_only_while_packets_come() {
    let mut sides = identities::<2>().map(|i| Side::with(i, config()));
    let (ka, kb) = (sides[0].e.me, sides[1].e.me);
    sides[0].friend_with("나", kb);
    sides[1].friend_with("가", ka);
    let talking: Vec<_> = sides.iter().map(keep_talking).collect();
    for (i, k) in [(0, kb), (1, ka)] {
        sides[i].e.on_signaling(joined(k)).await;
    }
    let all = async {
        while !(sides[0].s(&kb).connected && sides[1].s(&ka).connected) {
            run_together(&mut sides, Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .expect("연결");
    sides[0].log();
    sides[0].e.on_signaling(left(kb, true)).await;
    // run()이 하듯 0.5초마다 본다
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        sides[0].e.watch_links().await;
        run_together(&mut sides, WATCH_INTERVAL).await;
    }
    assert!(sides[0].e.sessions.contains_key(&kb), "통화가 끊김");
    assert!(sides[0].log().is_empty());

    // 상대의 앱이 꺼진다
    let off = Instant::now();
    for s in sides[1].e.sessions.values() {
        s.pc.close();
    }
    while sides[0].e.sessions.contains_key(&kb) {
        sides[0].e.watch_links().await;
        run_together(&mut sides[..1], WATCH_INTERVAL).await;
        assert!(
            off.elapsed() < Duration::from_secs(4),
            "너무 오래 남아 있음"
        );
    }
    talking.iter().for_each(|t| t.abort());
}

#[tokio::test]
async fn bye_removes_the_friend_only_from_the_call() {
    let mut s = Side::new();
    let a = s.connected("가");
    let bye = SignalingEvent::Signal {
        from: a,
        session: "s".into(),
        body: SignalBody::Bye,
    };
    s.e.on_signaling(bye).await;
    assert_eq!(s.log(), [r#"PeerLeft { name: "가" }"#, "WaitingForFriend"]);
    assert!(
        s.e.present.contains(&a),
        "방에서 나갔는지는 서버가 알려 준다"
    );
}

/// 소리와 영상 자리는 모두 한 길로 묶여 가므로 첫 자리의 후보만 쓰인다 (#239). 나머지까지 보내면
/// 8명 방에서 서버로 나가는 줄이 밀려, 새로 들어온 사람에게 줄 제안이 몇 초씩 늦는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_candidates_of_the_first_line_go_to_the_server() {
    let [ia, ib] = identities();
    let (mut a, b) = (Side::with(ia, config()), ib.public_key());
    a.friend_with("나", b);
    a.e.on_signaling(SignalingEvent::PeerJoined(b)).await;
    a.signals();
    // 자리마다 후보가 나올 때까지 모아 그대로 엔진에 넘긴다
    let (mut first, mut rest) = (0, 0);
    let gather = async {
        while first == 0 || rest < 2 {
            let (_, ev) = a.pc.recv().await.unwrap();
            if let PcEvent::Candidate { mline_index, .. } = &ev {
                *(if *mline_index == 0 {
                    &mut first
                } else {
                    &mut rest
                }) += 1;
                a.e.on_pc_event(b, ev).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), gather)
        .await
        .expect("후보");
    let lines: Vec<i32> = a
        .signals()
        .into_iter()
        .filter_map(|s| match s.body {
            SignalBody::Candidate { mline_index, .. } => Some(mline_index),
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        vec![0; first],
        "첫 자리 {first}개, 나머지 {rest}개가 나옴"
    );
}

#[tokio::test]
async fn hiding_ip_never_sends_other_candidates() {
    for hide_ip in [false, true] {
        let mut c = config();
        c.hide_ip = hide_ip;
        let mut s = Side::with(Identity::generate().unwrap(), c);
        let a = s.connected("가");
        for kind in ["host", "relay"] {
            let candidate = format!("candidate:1 1 udp 1 192.168.0.10 1 typ {kind}");
            s.e.on_pc_event(
                a,
                PcEvent::Candidate {
                    mid: "0".into(),
                    mline_index: 0,
                    candidate,
                },
            )
            .await;
        }
        let sent = s.signals();
        assert_eq!(sent.len(), if hide_ip { 1 } else { 2 });
        assert!(matches!(
            &sent.last().unwrap().body,
            SignalBody::Candidate { candidate, .. } if candidate.ends_with("relay")
        ));
    }
}

// ── 키 ──

#[tokio::test]
async fn keys_change_when_someone_comes_or_goes() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.e.on_pc_event(a, PcEvent::ControlOpen).await;
    let (index, key) = s.e.keys.current();
    let as_message = |index: i32, key: &[u8]| ControlMessage::Key {
        index: index as u8,
        key: encode_hex(key),
    };
    assert_eq!(s.control(), [(a, as_message(index, &key))]);
    assert!(s.e.rekey);
    s.e.process_keys();
    let (next, next_key) = s.e.keys.upcoming().unwrap();
    let told = s.control();
    assert_eq!(told.len(), 2);
    for k in [a, b] {
        assert!(told.contains(&(k, as_message(next, &next_key))));
    }
    s.e.process_keys();
    assert_eq!(s.control(), [], "오간 사람이 없으면 바꾸지 않는다");
    // 새 키를 나눠 준 뒤에 이어진 사람에게는 두 키를 모두 준다
    s.e.on_pc_event(b, PcEvent::ControlOpen).await;
    assert_eq!(s.control().len(), 2);
    s.e.rekey = false;
    s.e.teardown(&a);
    assert!(s.e.rekey, "나간 사람은 새 키를 모른다");
    // 잇지 못한 사람은 키를 받은 적이 없다
    s.e.rekey = false;
    let c = s.friend("다");
    s.session(c, false);
    s.e.teardown(&c);
    assert!(!s.e.rekey);
    // 제안만 보내고 응답을 받지 못한 사람도 마찬가지
    let [mine, other] = identities();
    let mut s = Side::with(mine, config());
    let d = other.public_key();
    s.e.friends.add("라", d).unwrap();
    s.e.on_signaling(SignalingEvent::PeerJoined(d)).await;
    assert!(s.s(&d).offerer);
    s.e.teardown(&d);
    assert!(!s.e.rekey);
    // 응답까지 받았으면 이어진 것을 알기 전에 끝나도 바꾼다
    let (mut a, b) = pair_with(config(), config()).await;
    a.s(&b.e.me).connected = false;
    a.e.teardown(&b.e.me);
    assert!(a.e.rekey);
}

#[tokio::test]
async fn friends_learn_my_state_when_they_connect() {
    let mut s = Side::new();
    let a = s.connected("가");
    s.e.sharing = true;
    let up = Uplink {
        bps: 5,
        basis: UplinkBasis::Set,
        relayed: true,
    };
    let turn = key();
    s.e.announced_uplink = Some((up, Instant::now()));
    s.e.announced_turn = vec![turn];
    s.e.on_pc_event(a, PcEvent::ControlOpen).await;
    let told: Vec<_> = s.control().into_iter().map(|(_, m)| m).collect();
    assert_eq!(told[1], control_share(true));
    assert_eq!(
        told[2],
        ControlMessage::Uplink {
            bps: 5,
            basis: UplinkBasis::Set,
            relayed: true,
            turn: vec![turn.to_string()],
        }
    );
}

#[tokio::test]
async fn broken_keys_are_ignored() {
    let mut s = Side::new();
    let a = s.connected("가");
    for (index, key) in [(0, "ab".to_owned()), (99, "00".repeat(32))] {
        s.hear(a, ControlMessage::Key { index, key }).await;
    }
    s.hear(
        a,
        ControlMessage::Key {
            index: 1,
            key: "00".repeat(32),
        },
    )
    .await;
    assert!(s.log().is_empty());
}

// ── 채팅 ──

#[tokio::test]
async fn chat_is_checked_both_ways() {
    let mut s = Side::new();
    s.e.send_text(&"x".repeat(4097));
    s.e.send_text(&"x".repeat(4096));
    let log = s.log();
    assert!(log[0].contains("너무 김") && log[1].contains("연결되지 않아"));
    let a = s.connected("가");
    s.e.on_pc_event(a, PcEvent::Message("안녕".into())).await;
    s.e.on_pc_event(a, PcEvent::Message(vec![b'x'; MAX_CHAT_BYTES + 1]))
        .await;
    s.e.on_pc_event(a, PcEvent::Message(vec![0xff])).await;
    assert!(matches!(
        &s.events()[..],
        [CallEvent::Chat { name, text }, CallEvent::Chat { .. }] if name == "가" && text == "안녕"
    ));
    s.e.on_pc_event(a, PcEvent::Message(vec![b'x'; MAX_CHAT_BYTES]))
        .await;
    s.e.on_pc_event(a, PcEvent::DataChannelOpen).await;
    let log = s.log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1], r#"ChatReady { name: "가" }"#);
}

#[tokio::test]
async fn flood_is_dropped_with_one_warning() {
    let mut s = Side::new();
    let a = s.connected("가");
    // 시간이 흘러 통이 차지 않게 시각을 앞으로 당겨 둔다
    s.s(&a).inbox.last = Instant::now() + Duration::from_secs(3600);
    let allowed = (0..100).filter(|_| s.e.allow_message(&a)).count();
    // 첫 호출에서 시각이 지금으로 돌아오므로 그 뒤 흐른 시간만큼은 더 들어올 수 있다
    assert!((40..=75).contains(&allowed), "{allowed}");
    let log = s.log();
    assert_eq!(log.len(), 1);
    assert!(log[0].contains("너무 많이"), "{log:?}");
    assert!(!s.e.allow_message(&key()));
    // 채팅과 제어 메시지가 모두 막힌다
    s.s(&a).inbox.tokens = 0.0;
    s.s(&a).inbox.last = Instant::now() + Duration::from_secs(3600);
    s.e.on_pc_event(a, PcEvent::Message(b"x".to_vec())).await;
    s.s(&a).inbox.tokens = 0.0;
    s.s(&a).inbox.last = Instant::now() + Duration::from_secs(3600);
    s.hear(a, control_share(true)).await;
    assert!(s.log().is_empty() && !s.e.turn.has(&a));
}

#[tokio::test]
async fn mute_is_kept_for_later_connections() {
    let (mut a, b) = pair_with(config(), config()).await;
    let kb = b.e.me;
    let on = |a: &mut Side| a.s(&kb).local_track.as_ref().unwrap().enabled();
    assert!(on(&mut a));
    a.e.set_muted(true);
    assert!(!on(&mut a));
    a.e.teardown(&kb);
    a.e.connect_to(kb).await;
    assert!(!on(&mut a));
    a.e.set_muted(false);
    assert!(on(&mut a));
}

// ── 화면 공유 ──

#[tokio::test]
async fn sharing_is_announced_and_cleaned_up() {
    let mut s = Side::new();
    let a = s.connected("가");
    s.e.on_share_changed(false, None);
    assert!(s.control().is_empty() && s.log().is_empty());
    s.e.on_share_changed(true, None);
    let since = s.e.turn.mine();
    assert!(since.is_some());
    let sharing = true;
    let share = ControlMessage::Share { sharing, since };
    assert_eq!(s.control(), [(a, control_sound(false)), (a, share)]);
    assert!(s.e.share_started.is_some());
    s.e.probed.insert(a);
    s.e.probing = Some((a, Instant::now()));
    s.e.capacity_forward = true;
    s.e.limited_since = Some(Instant::now());
    s.e.on_capture_event(CaptureEvent::Failed("창이 닫힘".into()));
    assert_eq!(s.control(), [(a, control_share(false))]);
    assert_eq!(s.log(), [r#"ShareStopped { reason: Some("창이 닫힘") }"#]);
    assert!(s.e.share_started.is_none() && s.e.probed.is_empty() && s.e.probing.is_none());
    assert!(!s.e.capacity_forward && s.e.limited_since.is_none());
    assert!(s.e.planner.current().is_none());
}

#[tokio::test]
async fn turn_viewers_get_a_smaller_picture() {
    let mut c = config();
    // 상한을 직접 정하면 그대로 쓴다 (자동이면 크기와 fps에 따라 바뀐다).
    c.share.max_bitrate_bps = 2_000_000;
    c.share.max_bitrate_auto = false;
    let (mut a, b) = pair_with(c, config()).await;
    let kb = b.e.me;
    a.events();
    a.e.share_fps = 12;
    a.e.apply_video_params_all();
    let e = a.encoding(&kb);
    assert_eq!(
        (e.max_bitrate, e.max_framerate),
        (Some(2_000_000), Some(12.0))
    );
    a.e.on_capture_event(CaptureEvent::Started {
        width: 1920,
        height: 1080,
    });
    assert_eq!(a.log(), ["ShareStarted { width: 1920, height: 1080 }"]);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    a.s(&kb).relayed = true;
    a.e.on_capture_event(CaptureEvent::Resized {
        width: 1920,
        height: 1080,
    });
    assert_eq!(a.log(), ["ShareResized { width: 1920, height: 1080 }"]);
    let e = a.encoding(&kb);
    assert_eq!(e.max_bitrate, Some(1_500_000));
    assert_eq!(e.scale_resolution_down_by, Some(1.5));
    // 이미 720p보다 작으면 키우지 않는다
    a.e.on_capture_event(CaptureEvent::Resized {
        width: 640,
        height: 360,
    });
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
}

#[tokio::test]
async fn friends_share_state_is_shown() {
    let mut s = Side::new();
    let a = s.connected("가");
    s.hear(a, control_share(true)).await;
    assert_eq!(s.log(), [r#"RemoteShare { name: "가", sharing: true }"#]);
    assert!(s.e.turn.has(&a));
    s.e.remote_plans.insert(a, 3);
    s.hear(a, control_share(false)).await;
    assert_eq!(s.log(), [r#"RemoteShare { name: "가", sharing: false }"#]);
    assert!(!s.e.turn.has(&a) && s.e.remote_plans.is_empty());
}

#[tokio::test]
async fn leaving_friend_is_forgotten_everywhere() {
    let mut s = Side::new();
    let a = s.connected("가");
    s.hear(a, control_share(true)).await;
    s.hear(a, uplink(5, UplinkBasis::Rough)).await;
    s.e.remote_plans.insert(a, 1);
    s.e.probing = Some((a, Instant::now()));
    s.e.teardown(&a);
    assert!(!s.e.turn.has(&a) && s.e.remote_plans.is_empty());
    assert!(s.e.peer_uplinks.is_empty() && s.e.peer_turn.is_empty());
    assert!(s.e.probing.is_none());
    let b = s.connected("나나");
    s.e.probing = Some((a, Instant::now()));
    s.e.teardown(&b);
    assert!(s.e.probing.is_some(), "다른 사람을 재는 중이면 그대로");
    s.connected("다");
    s.e.teardown_all();
    assert!(s.e.closing && s.e.sessions.is_empty());
}

#[tokio::test]
async fn stats_and_uplinks_are_sorted_by_name() {
    let mut s = Side::new();
    let (b, a) = (s.connected("나나"), s.connected("가"));
    s.hear(b, uplink(5, UplinkBasis::Measured)).await;
    let me = s.e.me;
    let turn = [a.to_string(), "깨짐".into()];
    s.hear(
        a,
        ControlMessage::Uplink {
            bps: 7,
            basis: UplinkBasis::Rough,
            relayed: true,
            turn: turn.to_vec(),
        },
    )
    .await;
    assert_eq!(s.e.peer_turn[&a], [a], "읽을 수 없는 키는 뺀다");
    let ups = s.e.uplinks();
    let names: Vec<_> = ups.iter().map(|u| (u.name.as_str(), u.me)).collect();
    assert_eq!(names, [("나", true), ("가", false), ("나나", false)]);
    assert_eq!(ups[0].uplink, None);
    assert_eq!(ups[1].uplink.map(|u| (u.bps, u.relayed)), Some((7, true)));
    assert_eq!(ups[2].uplink.map(|u| u.bps), Some(5_000_000));
    let stats = s.e.read_stats().await;
    let names: Vec<_> = stats.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["가", "나나"]);
    assert_eq!(s.e.who(&me), "나");
    assert_eq!(s.e.who(&a), "가");
}

// ── 포워딩 계획 ──

/// 업로드를 직접 정한 사람이 두 명에게 공유하는 중.
async fn sharer(my_mbps: Option<u64>) -> (Side, PublicKey, PublicKey) {
    let mut c = config();
    c.share.upload_bps = my_mbps.map(|m| m * 1_000_000);
    // 포워딩 시험은 화면 한 줄을 3Mbps로 본다 (자동 상한이면 fps에 따라 바뀐다).
    c.share.max_bitrate_auto = false;
    let mut s = Side::with(Identity::generate().unwrap(), c);
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.e.on_share_changed(true, None);
    s.control();
    (s, a, b)
}

/// `k`에게서 소리가 오다가 `heard_at` 뒤로 아무것도 오지 않는 것처럼 만든다.
fn goes_quiet(s: &mut Side, k: &PublicKey, heard_at: Instant) {
    let pulse = &mut s.s(k).pulse;
    *pulse = Pulse::new(heard_at - Duration::from_secs(2));
    pulse.read(heard_at - Duration::from_secs(1), 1);
    pulse.read(heard_at, 51);
}

fn forwarder(s: &Side) -> Option<PublicKey> {
    s.e.planner.current()?.1.forwarder().copied()
}

/// 내 화면을 대신 보내던 친구의 인터넷이 끊기면 연결이 실패하기를 기다리지 않고 바꾼다 (#240).
#[tokio::test]
async fn a_silent_forwarder_is_replaced_before_the_connection_fails() {
    let (mut s, a, b) = sharer(Some(4)).await;
    s.hear(b, uplink(8, UplinkBasis::Measured)).await;
    s.hear(a, uplink(20, UplinkBasis::Measured)).await;
    s.e.planner.reset();
    s.e.replan();
    assert_eq!(forwarder(&s), Some(a));

    let heard_at = Instant::now();
    goes_quiet(&mut s, &a, heard_at);
    goes_quiet(&mut s, &b, heard_at + Duration::from_secs(60));
    // 1~2초 끊긴 것으로는 바꾸지 않는다
    s.e.replace_silent_forwarder(heard_at + Duration::from_millis(2400));
    assert_eq!(forwarder(&s), Some(a));
    s.e.replace_silent_forwarder(heard_at + Duration::from_millis(2600));
    assert_eq!(forwarder(&s), Some(b));
    assert!(s.s(&a).connected, "연결은 돌아올 수 있으므로 그대로 둔다");

    // 막 돌아온 사람에게 바로 다시 맡기지 않는다. 한참 괜찮으면 맡길 수 있다.
    s.e.planner.reset();
    s.e.replan();
    assert_eq!(forwarder(&s), Some(b));
    s.s(&a).unsteady_until = Some(Instant::now());
    s.e.planner.reset();
    s.e.replan();
    assert_eq!(forwarder(&s), Some(a));
}

/// 서버가 전달자와 끊겼다고 하면, 앱이 꺼진 것일 수 있으므로 기다리지 않고 바꾼다.
#[tokio::test]
async fn a_forwarder_the_server_lost_is_replaced_at_once() {
    let (mut s, a, b) = sharer(Some(4)).await;
    s.hear(a, uplink(20, UplinkBasis::Measured)).await;
    s.hear(b, uplink(8, UplinkBasis::Measured)).await;
    assert_eq!(forwarder(&s), Some(a));
    s.e.on_signaling(left(a, true)).await;
    assert_eq!(forwarder(&s), Some(b));
    assert!(s.e.sessions.contains_key(&a));
}

#[tokio::test]
async fn plan_is_told_to_everyone() {
    let (mut s, a, b) = sharer(Some(4)).await;
    s.hear(a, uplink(10, UplinkBasis::Measured)).await;
    let log = s.log();
    assert!(
        log[0].contains(r#"forwarder: Some("가"), via: ["나나"]"#)
            && log[0].contains("me_sharing: true"),
        "{log:?}"
    );
    let plan = ControlMessage::Relay {
        epoch: 1,
        forwarder: Some(a.to_string()),
        via: vec![b.to_string()],
        short: false,
    };
    let told = s.control();
    assert!(told.contains(&(a, plan.clone())) && told.contains(&(b, plan)));
    assert!(s.e.capacity_forward);
    s.e.replan();
    assert!(s.control().is_empty(), "그대로면 다시 알리지 않는다");
    // 포워더가 자기 화면을 공유하기 시작하면 맡기지 않는다
    s.hear(a, control_share(true)).await;
    s.hear(b, uplink(20, UplinkBasis::Measured)).await;
    assert!(s
        .log()
        .iter()
        .any(|l| l.contains(r#"forwarder: Some("나나")"#)));
}

#[tokio::test]
async fn upload_is_enough_until_shown_otherwise() {
    // 재서 안 값만 있으면, 실제로 화질을 낮추는 것이 이어질 때만 포워딩한다
    let (mut s, a, _) = sharer(None).await;
    s.hear(a, uplink(50, UplinkBasis::Measured)).await;
    assert!(
        s.e.planner.current().is_none(),
        "내 업로드를 모르면 정하지 않는다"
    );
    s.e.uplink.probed(Instant::now(), 4e6);
    s.e.replan();
    assert!(s.log()[0].contains("forwarder: None"));
    let now = Instant::now();
    s.e.limited_since = Some(now);
    s.e.replan();
    assert!(s.log().is_empty());
    s.e.limited_since = Some(now - LIMITED_FOR);
    s.e.replan();
    assert!(s.log()[0].contains(r#"forwarder: Some("가")"#));
    // 한 번 포워딩을 쓰면 나아져도 이번 공유 동안 이어 간다
    s.e.limited_since = None;
    s.e.replan();
    assert!(s.log().is_empty());
}

#[tokio::test]
async fn rough_value_is_not_trusted_at_first() {
    let (mut s, a, _) = sharer(None).await;
    s.hear(a, uplink(50, UplinkBasis::Measured)).await;
    let link = crate::relay::LinkSample {
        available_bps: 4e6,
        ..Default::default()
    };
    s.e.uplink.update(Instant::now(), &[link]);
    s.e.replan();
    assert!(s.e.planner.current().is_none());
    s.e.share_started = Some(Instant::now() - PLAN_WARMUP);
    s.e.replan();
    assert!(s.e.planner.current().is_some());
}

#[test]
fn shortage_is_timed_from_its_start() {
    let t0 = Instant::now();
    let later = t0 + Duration::from_secs(5);
    assert_eq!(limited_since(false, None, t0), None);
    assert_eq!(limited_since(true, None, t0), Some(t0));
    assert_eq!(limited_since(true, Some(t0), later), Some(t0));
    assert_eq!(limited_since(false, Some(t0), later), None);
}

#[tokio::test]
async fn my_upload_is_announced_when_it_changes() {
    let mut c = config();
    c.share.upload_bps = Some(9_000_000);
    let mut s = Side::with(Identity::generate().unwrap(), c);
    s.e.measure_uplink().await;
    assert!(
        s.e.announced_uplink.is_none(),
        "들을 사람이 없으면 알리지 않는다"
    );
    let a = s.connected("가");
    s.e.measure_uplink().await;
    assert_eq!(s.control(), [(a, uplink(9, UplinkBasis::Set))]);
    s.e.measure_uplink().await;
    assert!(s.control().is_empty());
    // 20초마다, 또는 TURN으로 이어진 사람이 바뀌면 다시 알린다
    let (up, at) = s.e.announced_uplink.unwrap();
    s.e.announced_uplink = Some((up, at - UPLINK_REFRESH));
    s.e.measure_uplink().await;
    assert_eq!(s.control().len(), 1);
    s.s(&a).relayed = true;
    s.e.measure_uplink().await;
    assert!(matches!(
        &s.control()[..],
        [(_, ControlMessage::Uplink { turn, .. })] if *turn == [a.to_string()]
    ));
    assert!(s.e.limited_since.is_none());
    s.e.sharing = true;
    s.e.measure_uplink().await;
    assert!(s.e.limited_since.is_none(), "공유만으로 모자란 것은 아니다");
}

#[tokio::test]
async fn remote_plan_is_followed_only_while_sharing_and_newer() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    let me = s.e.me;
    let plan = |epoch, forwarder: Option<String>, via: &[PublicKey]| ControlMessage::Relay {
        epoch,
        forwarder,
        via: via.iter().map(|v| v.to_string()).collect(),
        short: true,
    };
    s.hear(a, plan(1, Some(b.to_string()), &[me])).await;
    assert!(s.log().is_empty(), "공유 중이 아닌 사람의 계획");
    s.hear(a, control_share(true)).await;
    s.log();
    s.hear(a, plan(1, Some("깨짐".into()), &[me])).await;
    assert!(s.log().is_empty() && s.e.remote_plans.is_empty());
    s.hear(a, plan(2, Some(b.to_string()), &[me])).await;
    assert_eq!(
        s.log(),
        [
            r#"RelayPlan { sharer: "가", me_sharing: false, forwarder: Some("나나"), via: ["나"], me_forwarding: false, short: true }"#
        ]
    );
    s.hear(a, plan(2, None, &[])).await;
    s.hear(a, plan(1, None, &[])).await;
    assert!(s.log().is_empty(), "같거나 옛 번호");
    s.hear(a, plan(3, Some(me.to_string()), &[b])).await;
    assert!(s.log()[0].contains("me_forwarding: true"));
    s.hear(a, plan(4, None, &[])).await;
    assert!(s.log()[0].contains("forwarder: None"));
}

#[tokio::test]
async fn direct_video_pauses_once_the_forwarder_started() {
    let (mut a, mut b) = {
        let mut c = config();
        c.share.upload_bps = Some(4_000_000);
        pair_with(c, config()).await
    };
    let (viewer, forwarder) = (b.e.me, a.connected("포워더"));
    a.e.on_share_changed(true, None);
    a.hear(forwarder, uplink(50, UplinkBasis::Measured)).await;
    let (epoch, _) = a.e.planner.current().unwrap();
    let ack = |epoch, refused: &[PublicKey]| ControlMessage::Forwarding {
        epoch,
        refused: refused.iter().map(|r| r.to_string()).collect(),
    };
    let active = |a: &mut Side| a.encoding(&viewer).active;
    assert!(active(&mut a));
    a.hear(forwarder, ack(epoch + 1, &[])).await;
    a.hear(viewer, ack(epoch, &[])).await;
    a.hear(forwarder, ack(epoch, &[viewer])).await;
    assert!(active(&mut a), "옛 계획, 포워더 아닌 사람, 거절한 시청자");
    a.hear(forwarder, ack(epoch, &[])).await;
    assert!(!active(&mut a) && a.s(&viewer).direct_paused);
    // 포워더가 나가면 바로 다시 직접 보낸다
    a.e.teardown(&forwarder);
    assert!(active(&mut a) && !a.s(&viewer).direct_paused);
    // 공유를 멈춰도 다음 공유는 직접부터
    a.e.set_direct_video(&viewer, false);
    a.e.on_share_changed(false, None);
    assert!(active(&mut a));
    b.events();
}

#[tokio::test]
async fn plan_change_resumes_only_who_is_left_out() {
    let (mut a, b) = pair_with(config(), config()).await;
    let (viewer, f, g) = (b.e.me, key(), key());
    let plan = |forwarder, via: &[PublicKey]| RelayPlan::Forward {
        forwarder,
        via: via.to_vec(),
        short: false,
    };
    for (previous, next, resumed) in [
        (Some(f), plan(f, &[viewer]), false),
        (Some(f), plan(f, &[g]), true),
        (Some(g), plan(f, &[viewer]), true),
        (Some(f), RelayPlan::Direct, true),
    ] {
        a.e.set_direct_video(&viewer, false);
        a.e.on_plan_adopted(previous, &next);
        assert_eq!(a.encoding(&viewer).active, resumed, "{next:?}");
    }
}

#[tokio::test]
async fn keyframes_are_made_only_for_the_forwarder() {
    let (mut a, b) = {
        let mut c = config();
        c.share.upload_bps = Some(4_000_000);
        pair_with(c, config()).await
    };
    let (forwarder, other) = (b.e.me, a.connected("다"));
    a.e.on_share_changed(true, None);
    a.hear(forwarder, uplink(50, UplinkBasis::Measured)).await;
    a.hear(other, ControlMessage::KeyFrame).await;
    assert!(a.e.last_keyframe.is_none());
    a.hear(forwarder, ControlMessage::KeyFrame).await;
    let first = a.e.last_keyframe.expect("포워더의 부탁은 들어준다");
    a.e.on_keyframe_request(forwarder);
    let again = a.e.last_keyframe.unwrap();
    assert!(again == first || again - first >= Duration::from_millis(300));
    a.e.last_keyframe = Some(first - Duration::from_millis(300));
    a.e.on_keyframe_request(forwarder);
    assert!(a.e.last_keyframe.unwrap() >= first);
    a.e.last_keyframe = None;
    a.e.sharing = false;
    a.e.on_keyframe_request(forwarder);
    assert!(a.e.last_keyframe.is_none(), "공유를 멈춘 뒤에 온 부탁");
}

// ── 업로드 재기 ──

#[tokio::test]
async fn best_rough_candidate_is_probed_one_at_a_time() {
    let (mut s, a, b) = sharer(Some(4)).await;
    let c = s.connected("다");
    let d = s.connected("라");
    s.hear(d, control_share(true)).await;
    // 한 줄(3.75Mbps)도 못 되는 대략 값들: 포워딩 계획은 아직 없다
    for (k, mbps) in [(d, 3), (a, 1), (b, 2), (c, 1)] {
        s.e.peer_uplinks.insert(
            k,
            Uplink {
                bps: mbps * 1_000_000,
                basis: UplinkBasis::Rough,
                relayed: false,
            },
        );
    }
    let asked = |s: &mut Side| -> Vec<PublicKey> {
        s.control()
            .into_iter()
            .filter(|(_, m)| *m == ControlMessage::ProbeRequest)
            .map(|(k, _)| k)
            .collect()
    };
    s.e.replan();
    assert_eq!(asked(&mut s), [b], "공유 중인 사람 말고 가장 큰 값");
    s.e.replan();
    assert_eq!(asked(&mut s), [], "끝날 때까지 기다린다");
    let (_, at) = s.e.probing.unwrap();
    s.hear(b, ControlMessage::ProbeStart { bytes: 100 }).await;
    assert!(s.s(&b).probe_rx.is_some());
    s.e.probing = Some((b, at - Duration::from_secs(15)));
    s.e.replan();
    let next = asked(&mut s);
    assert_eq!(next, [a.min(c)], "값이 같으면 키가 앞선 사람");
    assert!(s.s(&b).probe_rx.is_none(), "늦은 재기는 버린다");
    // 이번 공유에서 잰 사람은 다시 재지 않는다
    s.e.probing = None;
    s.e.replan();
    assert_eq!(asked(&mut s), [a.max(c)]);
    s.e.probing = None;
    s.e.replan();
    assert_eq!(asked(&mut s), []);
}

#[tokio::test]
async fn probe_is_timed_after_the_warm_up() {
    let (mut s, a, b) = sharer(Some(4)).await;
    s.hear(a, ControlMessage::ProbeStart { bytes: 4000 }).await;
    assert!(
        s.s(&a).probe_rx.is_none(),
        "부탁하지 않은 재기는 받지 않는다"
    );
    s.e.on_probe_data(a, 10);
    s.e.probing = Some((a, Instant::now()));
    s.hear(b, ControlMessage::ProbeStart { bytes: 4000 }).await;
    assert!(s.s(&b).probe_rx.is_none());
    s.hear(a, ControlMessage::ProbeStart { bytes: 4000 }).await;
    s.control();
    s.e.on_pc_event(a, PcEvent::ProbeData(999)).await;
    s.e.on_pc_event(a, PcEvent::ProbeData(1)).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    s.e.on_pc_event(a, PcEvent::ProbeData(2999)).await;
    assert!(s.control().is_empty(), "다 받아야 끝난다");
    s.e.on_pc_event(a, PcEvent::ProbeData(1)).await;
    let told = s.control();
    let Some((to, ControlMessage::ProbeResult { bps })) = told.first() else {
        panic!("{told:?}");
    };
    // 몸풀기 1000바이트 뒤의 3000바이트를 20ms 넘게 받았다: 1.2Mbps 이하
    assert_eq!(*to, a);
    assert!((1..=1_200_000).contains(bps), "{bps}");
    let up = s.e.peer_uplinks[&a];
    assert_eq!((up.bps, up.basis), (*bps, UplinkBasis::Measured));
    assert!(s.e.probing.is_none() && s.s(&a).probe_rx.is_none());
    // 상대가 말한 크기를 그대로 믿지 않는다
    s.e.probing = Some((a, Instant::now()));
    s.hear(a, ControlMessage::ProbeStart { bytes: u64::MAX })
        .await;
    s.e.on_probe_data(a, 2 * 1024 * 1024);
    assert!(s.s(&a).probe_rx.is_none());
}

#[tokio::test]
async fn probe_result_is_used_only_if_i_was_measured() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    let result = ControlMessage::ProbeResult { bps: 8_000_000 };
    s.hear(a, result.clone()).await;
    assert!(s.e.uplink.current(Instant::now()).is_none());
    let now = Instant::now();
    s.e.last_probe = Some((a, now));
    s.hear(b, result.clone()).await;
    assert!(s.e.uplink.current(Instant::now()).is_none());
    s.e.last_probe = Some((a, now - Duration::from_secs(20)));
    s.hear(a, result.clone()).await;
    assert!(s.e.uplink.current(Instant::now()).is_none(), "너무 늦은 답");
    s.e.last_probe = Some((a, now));
    let up = Uplink::default();
    s.e.announced_uplink = Some((up, now));
    s.hear(a, result).await;
    let mine = s.e.uplink.current(now).unwrap();
    assert_eq!((mine.bps, mine.basis), (8_000_000, UplinkBasis::Measured));
    assert!(s.e.announced_uplink.is_none(), "바로 다시 알린다");
    // 공유 중이 아닌 사람의 부탁으로는 업로드를 쓰지 않는다
    s.e.last_probe = None;
    s.hear(a, ControlMessage::ProbeRequest).await;
    assert!(s.e.last_probe.is_none());
}

// ── 보내는 코덱 (#199) ──

impl Side {
    /// 하드웨어 인코더가 없고 CPU 스레드가 `threads`개인 컴퓨터로 만든다.
    fn software_encoder(&mut self, threads: usize) {
        self.e.encoders.hardware.clear();
        self.e.threads = threads;
    }

    /// 이 연결에서 쓸 수 있게 협상한 화면 코덱인지.
    fn negotiated(&mut self, peer: &PublicKey, mime: &str) -> bool {
        let sender = self.s(peer).video_sender.clone().unwrap();
        let codecs = sender.parameters().codecs;
        codecs
            .iter()
            .any(|c| c.mime_type.eq_ignore_ascii_case(mime))
    }

    /// 이 친구에게 내 화면을 보내는 코덱 이름.
    fn sends_with(&mut self, k: &PublicKey) -> String {
        let params = self.s(k).video_sender.as_ref().unwrap().parameters();
        let wanted = params.encodings[0].codec_payload_type;
        params
            .codecs
            .iter()
            .find(|c| wanted.is_none_or(|pt| pt == c.payload_type))
            .unwrap()
            .mime_type
            .clone()
    }
}

fn started() -> CaptureEvent {
    CaptureEvent::Started {
        width: 1920,
        height: 1080,
    }
}

#[tokio::test]
async fn the_sharer_without_a_hardware_encoder_sends_vp9() {
    let (mut a, mut b) = pair_with(config(), config()).await;
    let (ka, kb) = (a.e.me, b.e.me);
    // 제안한 쪽이든 응답한 쪽이든 보내는 사람이 혼자 정한다. 상대는 하드웨어 인코더가 있어도 된다.
    a.software_encoder(12);
    a.e.on_capture_event(started());
    assert_eq!(a.sends_with(&kb), "video/VP9");
    b.e.encoders.hardware = vec!["H264".into()];
    b.e.on_capture_event(started());
    assert_eq!(b.sends_with(&ka), "video/H264");
    b.software_encoder(12);
    b.e.on_capture_event(started());
    assert_eq!(b.sends_with(&ka), "video/VP9");
}

#[tokio::test]
async fn a_codec_picked_by_hand_is_kept() {
    for (mine, theirs) in [
        (ShareCodec::H264, ShareCodec::Auto),
        // 상대가 고르면 협상에 그 코덱만 남는다
        (ShareCodec::Auto, ShareCodec::H264),
    ] {
        let with = |codec| {
            let mut c = config();
            c.share.codec = codec;
            c
        };
        let (mut a, b) = pair_with(with(mine), with(theirs)).await;
        let (ka, kb) = (a.e.me, b.e.me);
        a.software_encoder(12);
        a.e.on_capture_event(started());
        assert_eq!(a.sends_with(&kb), "video/H264", "{mine:?} {theirs:?}");
        let (mut b2, mut a2) = (a, b);
        a2.software_encoder(12);
        a2.e.on_capture_event(started());
        assert_eq!(a2.sends_with(&ka), "video/H264", "{mine:?} {theirs:?}");
        b2.events();
    }
}

#[tokio::test]
async fn the_codec_follows_the_number_of_viewers() {
    let (mut a, b) = pair_with(config(), config()).await;
    let kb = b.e.me;
    a.software_encoder(8);
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(started());
    assert_eq!(a.sends_with(&kb), "video/VP9");
    let second = a.connected("둘째");
    a.e.refresh_share_codec();
    assert_eq!(a.sends_with(&kb), "video/VP9", "8스레드로 두 명까지");
    let third = a.connected("셋째");
    a.e.refresh_share_codec();
    assert_eq!(a.sends_with(&kb), "video/H264");
    // 아직 이어지지 않은 사람은 세지 않는다
    a.s(&third).connected = false;
    a.e.refresh_share_codec();
    assert_eq!(a.sends_with(&kb), "video/VP9");
    // 비트레이트나 크기 같은 다른 설정은 그대로다
    let e = a.encoding(&kb);
    assert_eq!((e.max_bitrate, e.active), (Some(6_000_000), true));
    a.e.teardown(&second);
}

#[tokio::test]
async fn the_codec_stays_while_someone_forwards_my_screen() {
    let mut c = config();
    c.share.upload_bps = Some(4_000_000);
    c.share.max_bitrate_auto = false;
    let (mut a, b) = pair_with(c, config()).await;
    let kb = b.e.me;
    a.software_encoder(8);
    let viewer = a.connected("시청자");
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(started());
    assert_eq!(a.sends_with(&kb), "video/VP9");
    a.hear(kb, uplink(50, UplinkBasis::Measured)).await;
    assert!(a.e.planner.current().unwrap().1.forwarder() == Some(&kb));
    // 포워더는 첫 키프레임의 코덱으로 시청자 자리를 끼운다. 도중에 바꾸면 넘기지 못한다.
    let third = a.connected("셋째");
    a.e.refresh_share_codec();
    a.e.apply_video_params_all();
    assert_eq!(a.sends_with(&kb), "video/VP9");
    // 넘기기가 끝나면 다시 정한다
    a.e.planner.reset();
    a.e.refresh_share_codec();
    assert_eq!(a.sends_with(&kb), "video/H264");
    a.e.teardown(&viewer);
    a.e.teardown(&third);
}

// ── 포워더와 시청자 ──

/// 세 사람: 공유하는 사람, 포워더, 시청자. 포워더는 두 사람과 협상을 마쳤다.
async fn three() -> (Side, Side, Side) {
    let [i1, i2, i3] = identities();
    let (mut sharer, mut forwarder, mut viewer) = (
        Side::with(i1, config()),
        Side::with(i2, config()),
        Side::with(i3, config()),
    );
    negotiate(&mut sharer, &mut forwarder, ("공유", "포워더")).await;
    negotiate(&mut forwarder, &mut viewer, ("포워더", "시청자")).await;
    for s in [&mut sharer, &mut forwarder, &mut viewer] {
        s.events();
        s.control();
    }
    (sharer, forwarder, viewer)
}

fn forward_plan(epoch: u64, forwarder: Option<PublicKey>, via: &[PublicKey]) -> ControlMessage {
    ControlMessage::Relay {
        epoch,
        forwarder: forwarder.map(|f| f.to_string()),
        via: via.iter().map(|v| v.to_string()).collect(),
        short: false,
    }
}

#[tokio::test]
async fn forwarder_passes_the_picture_on() {
    use libwebrtc::video_frame::EncodedVideoCodec as Codec;
    let (sharer, mut f, viewer) = three().await;
    let (ks, kf, kv) = (sharer.e.me, f.e.me, viewer.e.me);
    let gone = key();
    f.hear(ks, control_share(true)).await;
    f.hear(ks, forward_plan(1, Some(kf), &[kv, gone])).await;
    // 첫 키프레임이 오기 전에는 시청자 자리를 바꾸지 않는다
    assert_eq!(f.control(), [(ks, ControlMessage::KeyFrame)]);
    assert!(f.e.forward.is_some() && f.s(&ks).tap.is_some());
    assert!(!f.s(&kv).forwarding_to);
    f.e.on_forward_started(kv, Codec::VP8);
    assert!(f.control().is_empty(), "공유하는 사람의 화면만 넘긴다");

    // 포워더에게 하드웨어 인코더가 있는 경우(Mac)를 본다: 시청자에게는 H.264로 보내던 자리다.
    f.e.encoders.hardware = vec!["H264".into()];
    f.e.apply_video_params_all();
    let first = f.sends_with(&kv);
    assert_eq!(first, "video/H264");
    // 시청자와 협상하지 않은 코덱이면 넘기지 못한다고 알린다. 협상한 코덱이면 첫 번째가 아니어도 된다.
    let (same, other) = (Codec::VP9, Codec::H265);
    let ack = |refused: &[PublicKey]| ControlMessage::Forwarding {
        epoch: 1,
        refused: refused.iter().map(|r| r.to_string()).collect(),
    };
    // Mac은 하드웨어 H.265까지 협상하므로 이 경우가 없다 (Windows와 Linux에서 본다).
    if !f.negotiated(&kv, "video/H265") {
        f.e.on_forward_started(ks, other);
        assert_eq!(
            f.control(),
            [(ks, ControlMessage::KeyFrame), (ks, ack(&[kv]))]
        );
        assert!(!f.s(&kv).forwarding_to);
    }
    f.e.on_forward_started(ks, same);
    assert_eq!(
        f.control(),
        [(ks, ControlMessage::KeyFrame), (ks, ack(&[]))]
    );
    assert!(f.s(&kv).forwarding_to);
    assert_eq!(f.sends_with(&kv), "video/VP9");
    assert!(f.s(&ks).video_sender.is_some() && !f.s(&ks).forwarding_to);

    // 시청자가 빠지면 되돌린다
    f.hear(ks, forward_plan(2, Some(kf), &[])).await;
    assert!(!f.s(&kv).forwarding_to && f.e.forward.is_some());
    assert_eq!(f.sends_with(&kv), first, "내 화면은 다시 첫 코덱으로");
    f.hear(ks, forward_plan(3, Some(kf), &[kv])).await;
    assert!(f.s(&kv).forwarding_to);
    f.hear(ks, control_share(false)).await;
    assert!(f.e.forward.is_none() && !f.s(&kv).forwarding_to);
    // 넘기던 트랙과 소스는 통화가 끝날 때까지 살려 둔다
    assert_eq!(f.e.retired.len(), 2);
    f.e.teardown_all();
    assert!(f.e.retired.is_empty());
}

/// 첫 키프레임을 만들어 달라는 부탁이나 그 프레임이 빠져도, 올 때까지 다시 부탁한다.
#[tokio::test]
async fn forwarder_keeps_asking_for_the_first_keyframe() {
    let (sharer, mut f, viewer) = three().await;
    let (ks, kf, kv) = (sharer.e.me, f.e.me, viewer.e.me);
    f.hear(ks, control_share(true)).await;
    f.hear(ks, forward_plan(1, Some(kf), &[kv])).await;
    while f.pc.try_recv().is_ok() {}
    let asked = |f: &mut Side| {
        std::iter::from_fn(|| f.pc.try_recv().ok())
            .filter(|(_, e)| matches!(e, PcEvent::ForwardKeyFrameWanted))
            .count()
    };
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(asked(&mut f), 2, "1초마다 한 번");
    f.e.forward_sink.on_first_keyframe();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(asked(&mut f), 0, "받은 뒤에는 부탁하지 않는다");
}

#[tokio::test]
async fn busy_forwarder_says_no() {
    let (sharer, mut f, viewer) = three().await;
    let (ks, kf, kv) = (sharer.e.me, f.e.me, viewer.e.me);
    f.hear(ks, control_share(true)).await;
    f.e.sharing = true;
    f.hear(ks, forward_plan(1, Some(kf), &[kv])).await;
    let no = |epoch| ControlMessage::Forwarding {
        epoch,
        refused: vec![kv.to_string()],
    };
    assert_eq!(f.control(), [(ks, no(1))]);
    assert!(f.e.forward.is_none());
    // 다른 사람 화면을 넘기는 중일 때도 마찬가지
    f.e.sharing = false;
    f.hear(ks, forward_plan(2, Some(kf), &[kv])).await;
    f.control();
    f.hear(kv, control_share(true)).await;
    f.hear(kv, forward_plan(1, Some(kf), &[kv])).await;
    assert_eq!(f.control(), [(kv, no(1))]);
    assert_eq!(f.e.forward.as_ref().map(|x| x.sharer), Some(ks));
    // 다른 사람이 포워더가 되면 멈춘다
    f.hear(ks, forward_plan(3, Some(kv), &[])).await;
    assert!(f.e.forward.is_none());
}

#[tokio::test]
async fn viewer_gets_the_picture_through_the_forwarder() {
    let (_, forwarder, mut v) = three().await;
    let kf = forwarder.e.me;
    let me = v.e.me;
    let ks = v.connected("공유");
    v.hear(ks, control_share(true)).await;
    v.events();
    v.hear(ks, forward_plan(1, Some(kf), &[me])).await;
    let log = v.log();
    assert_eq!(
        log[0],
        r#"RemoteVideo { name: "공유", video: RemoteVideo }"#
    );
    assert!(log[1].contains("RelayPlan"));
    assert_eq!(v.s(&kf).receiving_via, Some(ks));
    assert_eq!(v.s(&kf).retired_cryptors.len(), 1);
    v.hear(ks, forward_plan(2, Some(kf), &[me])).await;
    assert_eq!(
        v.log().len(),
        1,
        "이미 그렇게 받는 중이면 화면을 또 만들지 않는다"
    );
    v.hear(ks, forward_plan(3, Some(kf), &[])).await;
    assert_eq!(v.s(&kf).receiving_via, None);
    assert_eq!(v.s(&kf).retired_cryptors.len(), 2);
    v.hear(ks, forward_plan(4, Some(kf), &[me])).await;
    v.e.teardown(&ks);
    assert_eq!(
        v.s(&kf).receiving_via,
        None,
        "공유하던 사람이 나가면 되돌린다"
    );
}

/// 이 연결의 공유 소리를 보내고 있는지 (인코딩이 켜져 있는지).
fn share_audio_on(s: &mut Side, k: &PublicKey) -> bool {
    let sender = s.s(k).share_audio_sender.clone().expect("공유 소리 자리");
    sender.parameters().encodings[0].active
}

fn tone_share() -> CaptureConfig {
    CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        fps: 15,
        audio: true,
        ..CaptureConfig::default()
    }
}

#[tokio::test]
async fn share_sound_is_sent_only_while_it_is_recorded() {
    let (mut a, mut b) = pair_with(config(), config()).await;
    let (ka, kb) = (a.e.me, b.e.me);
    // 공유하지 않을 때는 조용한 소리도 압축해 보내지 않는다
    assert!(!share_audio_on(&mut a, &kb));
    assert!(!share_audio_on(&mut b, &ka));

    a.e.share.start(tone_share(), |_| {}, |_| {}).unwrap();
    a.e.on_share_changed(true, None);
    assert!(!share_audio_on(&mut a, &kb), "첫 화면 전에는 아직 안 보냄");
    a.e.on_capture_event(CaptureEvent::Started {
        width: 64,
        height: 64,
    });
    assert!(share_audio_on(&mut a, &kb));
    // 상한은 그대로
    let sender = a.s(&kb).share_audio_sender.clone().unwrap();
    assert_eq!(
        sender.parameters().encodings[0].max_bitrate,
        Some(crate::share_audio::SHARE_AUDIO_MAX_BITRATE)
    );

    a.e.share.stop();
    a.e.on_share_changed(false, None);
    assert!(!share_audio_on(&mut a, &kb));

    // 소리를 끄고 공유하면 켜지 않는다
    a.e.share
        .start(
            CaptureConfig {
                audio: false,
                ..tone_share()
            },
            |_| {},
            |_| {},
        )
        .unwrap();
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(CaptureEvent::Started {
        width: 64,
        height: 64,
    });
    assert!(!share_audio_on(&mut a, &kb));
}

#[tokio::test]
async fn a_friend_who_joins_mid_share_gets_the_sound() {
    let [ia, ib] = identities();
    let (mut a, mut b) = (Side::with(ia, config()), Side::with(ib, config()));
    a.e.share.start(tone_share(), |_| {}, |_| {}).unwrap();
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(CaptureEvent::Started {
        width: 64,
        height: 64,
    });
    negotiate(&mut a, &mut b, ("가", "나")).await;
    let kb = b.e.me;
    assert!(share_audio_on(&mut a, &kb));
}

// ── 신호가 약하면 해상도를 낮추기 (#167) ──

/// 대역폭 때문에 fps가 떨어진 연결 숫자
fn weak_link() -> CallStats {
    use crate::quality::VideoSendStats;
    CallStats {
        video_send: Some(VideoSendStats {
            width: 1920,
            height: 1080,
            fps: 8.0,
            bitrate_bps: 2e6,
            bitrate_known: true,
            limited_by: "대역폭".into(),
            ..VideoSendStats::default()
        }),
        // 720p(6Mbps × 4/9 = 2.67Mbps)는 감당하고 1080p는 못 한다
        available_outgoing_bps: Some(3e6),
        ..CallStats::default()
    }
}

/// 여유가 넉넉한 연결 숫자
fn roomy_link() -> CallStats {
    let mut s = weak_link();
    let v = s.video_send.as_mut().unwrap();
    v.fps = 60.0;
    v.limited_by.clear();
    s.available_outgoing_bps = Some(20e6);
    s
}

/// 공유를 시작한 두 사람 (`가`가 1080p 화면을 `나`에게 보낸다).
async fn sharing_pair() -> (Side, Side, PublicKey) {
    let (mut a, b) = pair_with(config(), config()).await;
    let kb = b.e.me;
    a.e.share_fps = 60;
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(CaptureEvent::Started {
        width: 1920,
        height: 1080,
    });
    a.events();
    a.control();
    (a, b, kb)
}

/// 2초마다 같은 숫자를 `secs`초 동안 넣는다.
fn feed(a: &mut Side, peer: PublicKey, t0: Instant, from: u64, secs: u64, stats: &CallStats) {
    for t in from..from + secs {
        a.e.on_share_link(peer, stats, None, t0 + Duration::from_secs(t));
    }
}

fn lowered(height: Option<u32>) -> ControlMessage {
    ControlMessage::ShareLowered { height }
}

#[tokio::test]
async fn a_weak_link_lowers_the_picture_and_says_so_on_both_sides() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    feed(&mut a, kb, t0, 0, 2, &weak_link());
    assert_eq!(
        a.encoding(&kb).scale_resolution_down_by,
        Some(1.0),
        "아직 4초가 안 됨"
    );
    assert!(a.control().is_empty());
    feed(&mut a, kb, t0, 2, 1, &weak_link());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.5));
    // libwebrtc가 그동안 깎아 둔 프레임 제한을 새로 시작하게 한다 (망이 풀려도 묶여 있는 일이 있다)
    assert_eq!(a.resets(), [kb]);
    assert_eq!(a.control(), [(kb, lowered(Some(720)))]);
    assert_eq!(
        a.log(),
        [r#"ShareLowered { name: "나", height: Some(720) }"#]
    );
    // 여유가 돌아오면 3초 뒤 원래대로, 안내는 그 4초 뒤에 사라진다
    feed(&mut a, kb, t0, 3, 3, &roomy_link());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.5));
    feed(&mut a, kb, t0, 6, 1, &roomy_link());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert!(a.control().is_empty(), "안내는 아직");
    feed(&mut a, kb, t0, 7, 4, &roomy_link());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert_eq!(a.control(), [(kb, lowered(None))]);
    assert_eq!(a.log(), [r#"ShareLowered { name: "나", height: None }"#]);
}

/// 업로드 여유가 `mbps`인 연결 숫자. 화면은 제대로 나가고 있다.
fn link_with(mbps: f64) -> CallStats {
    let mut s = roomy_link();
    s.available_outgoing_bps = Some(mbps * 1e6);
    s
}

#[tokio::test]
async fn a_few_viewers_get_a_sharper_video() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    let mbps = |a: &mut Side| a.encoding(&kb).max_bitrate.unwrap() as f64 / 1e6;
    assert_eq!(mbps(&mut a), 6.0, "여유를 아직 모름");
    feed(&mut a, kb, t0, 0, 1, &link_with(50.0));
    assert_eq!(mbps(&mut a), 10.0);
    // 여유가 줄면 바로 따라 내려가지만 6Mbps 아래로는 내려가지 않는다 (그 아래는 혼잡 제어가 맡는다)
    feed(&mut a, kb, t0, 1, 1, &link_with(9.5));
    assert_eq!(mbps(&mut a), 7.5);
    feed(&mut a, kb, t0, 2, 1, &link_with(3.0));
    assert_eq!(mbps(&mut a), 6.0);
    // 화면 크기나 낮추기 같은 다른 것은 그대로다
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert!(a.control().is_empty() && a.resets().is_empty());
    // 보는 사람이 늘면 나눈다
    let mut at = 0;
    for (name, want) in [("둘", 10.0), ("셋", 8.0), ("넷", 6.0), ("다섯", 6.0)] {
        a.connected(name);
        at += 70;
        feed(&mut a, kb, t0, at, 1, &link_with(50.0));
        assert_eq!(mbps(&mut a), want, "{name}");
    }
    // 아직 이어지지 않은 사람은 세지 않는다
    for s in a.e.sessions.values_mut().filter(|s| s.peer != kb) {
        s.connected = false;
    }
    feed(&mut a, kb, t0, at + 1, 1, &link_with(50.0));
    assert_eq!(mbps(&mut a), 10.0);
}

#[tokio::test]
async fn the_camera_keeps_its_part_of_the_upload() {
    let (mut a, _b, kb) = sharing_pair().await;
    a.s(&kb).camera_sending = Some((
        Some(crate::camera::plan::Sending {
            height: 360,
            max_bps: 500_000,
        }),
        (640, 360),
    ));
    feed(&mut a, kb, Instant::now(), 0, 1, &link_with(10.0));
    // 카메라 몫을 빼지 않으면 8Mbps가 된다
    assert_eq!(a.encoding(&kb).max_bitrate, Some(7_500_000));
}

#[tokio::test]
async fn the_extra_waits_a_minute_after_it_was_too_much() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    let roomy = link_with(50.0);
    feed(&mut a, kb, t0, 0, 1, &roomy);
    // 여유가 모자라면 들어가는 만큼으로, 압축할 CPU가 모자라면 늘 쓰던 만큼으로
    let mut busy = link_with(50.0);
    busy.video_send.as_mut().unwrap().limited_by = "CPU".into();
    for (from, short, cap) in [(1, link_with(9.5), 7_500_000), (101, busy, 6_000_000)] {
        feed(&mut a, kb, t0, from, 1, &short);
        assert_eq!(a.encoding(&kb).max_bitrate, Some(cap));
        // 풀리자마자 다시 올리면 또 모자라서 오르내리기만 한다
        feed(&mut a, kb, t0, from + 1, 59, &roomy);
        assert_eq!(a.encoding(&kb).max_bitrate, Some(cap));
        feed(&mut a, kb, t0, from + 60, 1, &roomy);
        assert_eq!(a.encoding(&kb).max_bitrate, Some(10_000_000));
    }
}

#[tokio::test]
async fn a_short_cpu_holds_the_extra_back_until_the_next_share() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    // 아직 올리지 않았을 때 모자라도 올리지 않는다
    let mut busy = link_with(50.0);
    busy.video_send.as_mut().unwrap().limited_by = "CPU".into();
    feed(&mut a, kb, t0, 0, 1, &busy);
    feed(&mut a, kb, t0, 1, 5, &link_with(50.0));
    assert_eq!(a.encoding(&kb).max_bitrate, Some(6_000_000));
    let share_again = |a: &mut Side| {
        a.e.on_share_changed(false, None);
        a.e.on_share_changed(true, None);
        a.e.on_capture_event(started());
    };
    // 공유를 새로 켜면 지난 일은 잊는다: 기다리지 않고, 지난 상한으로 시작하지도 않는다
    share_again(&mut a);
    feed(&mut a, kb, t0, 6, 1, &link_with(50.0));
    assert_eq!(a.encoding(&kb).max_bitrate, Some(10_000_000));
    share_again(&mut a);
    assert_eq!(a.encoding(&kb).max_bitrate, Some(6_000_000));
}

#[tokio::test]
async fn nothing_extra_is_sent_where_it_would_hurt() {
    let t0 = Instant::now();
    // 앞에서 내린 것이 남지 않게 2분씩 띄워서 본다
    let mut at = 0;
    let mut most = |a: &mut Side, kb| {
        at += 120;
        feed(a, kb, t0, at, 1, &link_with(50.0));
        a.encoding(&kb).max_bitrate
    };
    let (mut a, _b, kb) = sharing_pair().await;
    // 여유를 모름
    let mut unknown = link_with(50.0);
    unknown.available_outgoing_bps = None;
    feed(&mut a, kb, t0, 121, 1, &unknown);
    assert_eq!(a.encoding(&kb).max_bitrate, Some(6_000_000));
    // 서버 PC를 거침
    a.s(&kb).relayed = true;
    assert_eq!(most(&mut a, kb), Some(1_500_000));
    // 친구가 대신 넘겨 주는 중
    a.s(&kb).relayed = false;
    let (c, _) = (a.connected("다"), ());
    assert_eq!(most(&mut a, kb), Some(10_000_000));
    let viewers = [kb, c].map(|key| Viewer {
        key,
        uplink: Some(crate::relay::Uplink {
            bps: 50_000_000,
            basis: UplinkBasis::Measured,
            relayed: false,
        }),
        can_forward: true,
        turn_to_sharer: false,
        turn_peers: vec![],
    });
    a.e.planner.update(t0, 9_000_000, 6_000_000, &viewers);
    assert!(a.e.planner.current().unwrap().1.forwarder().is_some());
    assert_eq!(most(&mut a, kb), Some(6_000_000));
    // 상한을 직접 정함
    let mut c = config();
    c.share.max_bitrate_bps = 2_000_000;
    c.share.max_bitrate_auto = false;
    let (mut a, b) = pair_with(c, config()).await;
    let kb = b.e.me;
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(started());
    assert_eq!(most(&mut a, kb), Some(2_000_000));
}

#[tokio::test]
async fn extra_bitrate_does_not_change_when_the_picture_shrinks_or_someone_forwards() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    feed(&mut a, kb, t0, 0, 1, &link_with(50.0));
    assert_eq!(a.encoding(&kb).max_bitrate, Some(10_000_000));
    // 여유 7Mbps면 1080p(6Mbps)를 감당한다. 10Mbps를 못 보낸다고 작게 하지 않는다.
    let mut slow = link_with(7.0);
    slow.video_send.as_mut().unwrap().fps = 30.0;
    feed(&mut a, kb, t0, 1, 6, &slow);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert!(a.control().is_empty());
    // 포워딩과 업로드 모자람을 따지는 값은 그대로다
    assert_eq!(a.e.share_max_bitrate(), 6_000_000);
    assert_eq!(a.e.link_cap(&kb), 6_000_000);
}

#[tokio::test]
async fn a_turn_link_starts_its_steps_below_720() {
    let (mut a, _b, kb) = sharing_pair().await;
    a.s(&kb).relayed = true;
    a.e.apply_video_params(&kb);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.5));
    // TURN 상한(1.5Mbps)도 감당하지 못하는 여유
    let mut weak = weak_link();
    weak.available_outgoing_bps = Some(1e6);
    feed(&mut a, kb, Instant::now(), 0, 6, &weak);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(2.0));
    assert_eq!(a.control(), [(kb, lowered(Some(540)))]);
}

#[tokio::test]
async fn nothing_is_lowered_when_not_sharing_or_asked_to_keep_sharpness() {
    let (mut a, _b, kb) = sharing_pair().await;
    a.e.on_share_changed(false, None);
    a.control();
    a.events();
    feed(&mut a, kb, Instant::now(), 0, 10, &weak_link());
    assert!(a.control().is_empty() && a.events().is_empty());

    let mut c = config();
    c.share.quality = ShareQuality::Sharp;
    let (mut a, b) = pair_with(c, config()).await;
    let kb = b.e.me;
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(CaptureEvent::Started {
        width: 1920,
        height: 1080,
    });
    a.control();
    feed(&mut a, kb, Instant::now(), 0, 10, &weak_link());
    assert!(a.control().is_empty());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
}

#[tokio::test]
async fn a_new_share_starts_at_full_size_again() {
    let (mut a, _b, kb) = sharing_pair().await;
    feed(&mut a, kb, Instant::now(), 0, 6, &weak_link());
    a.control();
    a.events();
    a.e.on_share_changed(false, None);
    a.e.on_share_changed(true, None);
    a.e.on_capture_event(CaptureEvent::Started {
        width: 1920,
        height: 1080,
    });
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
}

#[tokio::test]
async fn the_viewer_hears_when_the_picture_is_lowered() {
    let mut s = Side::new();
    let a = s.connected("가");
    let other = s.connected("다");
    // 공유하지 않는 사람이 보낸 것은 버린다
    s.hear(other, lowered(Some(720))).await;
    assert!(s.events().is_empty());
    s.hear(a, control_share(true)).await;
    s.events();
    s.hear(a, lowered(Some(720))).await;
    assert_eq!(
        s.log(),
        [r#"RemoteShareLowered { name: "가", height: Some(720) }"#]
    );
    s.hear(a, lowered(None)).await;
    assert_eq!(
        s.log(),
        [r#"RemoteShareLowered { name: "가", height: None }"#]
    );
}

#[test]
fn old_apps_skip_the_new_message() {
    // 새 메시지는 새 종류 이름으로 나간다
    assert_eq!(
        String::from_utf8(lowered(Some(720)).encode()).unwrap(),
        r#"{"type":"share_lowered","height":720}"#
    );
    // 옛 앱처럼 모르는 종류를 받으면 버린다 (통화는 그대로)
    assert_eq!(
        ControlMessage::decode(br#"{"type":"share_future","height":720}"#),
        None
    );
}

#[tokio::test]
async fn a_resized_share_drops_the_old_notice() {
    let (mut a, _b, kb) = sharing_pair().await;
    feed(&mut a, kb, Instant::now(), 0, 6, &weak_link());
    a.control();
    a.events();
    a.e.on_capture_event(CaptureEvent::Resized {
        width: 2560,
        height: 1440,
    });
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert_eq!(a.control(), [(kb, lowered(None))]);
    assert_eq!(
        a.log(),
        [
            r#"ShareLowered { name: "나", height: None }"#,
            "ShareResized { width: 2560, height: 1440 }"
        ]
    );
}

#[tokio::test]
async fn the_picture_comes_back_when_the_upload_recovers() {
    let (mut a, _b, kb) = sharing_pair().await;
    let t0 = Instant::now();
    feed(&mut a, kb, t0, 0, 6, &weak_link());
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.5));
    a.control();
    // 망이 풀려 여유는 넉넉한데 libwebrtc는 아직 "대역폭 때문에" 2fps로 묶여 있다
    let mut stuck = weak_link();
    stuck.video_send.as_mut().unwrap().fps = 2.0;
    stuck.available_outgoing_bps = Some(20e6);
    feed(&mut a, kb, t0, 6, 30, &stuck);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    let resets = a.resets();
    assert!(
        resets.len() >= 2 && resets.iter().all(|k| *k == kb),
        "올릴 때도 새로 시작"
    );
    // 화질 설정은 원래대로 돌아와 있다
    let sender = a.s(&kb).video_sender.clone().unwrap();
    assert_eq!(
        format!("{:?}", sender.parameters().degradation_preference()),
        format!("{:?}", Some(ShareQuality::Balanced.degradation()))
    );
    assert_eq!(a.control(), [(kb, lowered(None))]);
}

#[tokio::test]
async fn a_stuck_frame_limit_is_restarted_without_changing_size() {
    let (mut a, _b, kb) = sharing_pair().await;
    // 여유는 넉넉한데 libwebrtc가 "대역폭 때문"이라며 20fps에 묶어 둔다
    let mut stuck = weak_link();
    stuck.video_send.as_mut().unwrap().fps = 20.0;
    stuck.available_outgoing_bps = Some(20e6);
    feed(&mut a, kb, Instant::now(), 0, 12, &stuck);
    assert_eq!(a.resets(), [kb]);
    assert_eq!(a.encoding(&kb).scale_resolution_down_by, Some(1.0));
    assert!(
        a.control().is_empty() && a.events().is_empty(),
        "안내는 없음"
    );
}

fn control_sound(on: bool) -> ControlMessage {
    ControlMessage::ShareSound { on }
}

/// 시험 영상을 공유한다. 소리는 시험음이다.
fn test_share(s: &Side, audio: bool) {
    let config = CaptureConfig {
        target: crate::capture::CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        audio,
        ..CaptureConfig::default()
    };
    s.e.share.start(config, |_| {}, |_| {}).unwrap();
}

/// 공유 소리 크기 4 (이슈 #209)
#[tokio::test]
async fn watchers_are_told_whether_a_share_has_sound() {
    let mut s = Side::new();
    let a = s.connected("가");
    for on in [true, false, false, true] {
        test_share(&s, on);
        s.e.on_share_changed(true, None);
        // 소리가 있는지를 먼저 알려야 받는 쪽 버튼이 깜빡이지 않는다.
        let since = s.e.turn.mine();
        let sharing = true;
        let share = ControlMessage::Share { sharing, since };
        assert_eq!(s.control(), [(a, control_sound(on)), (a, share.clone())]);
        // 나중에 들어온 사람에게도 같은 차례로 알린다.
        s.e.on_pc_event(a, PcEvent::ControlOpen).await;
        let told: Vec<_> = s.control().into_iter().map(|(_, m)| m).collect();
        assert!(told.ends_with(&[control_sound(on), share]), "{told:?}");
        s.e.share.stop();
        s.e.on_share_changed(false, None);
        assert_eq!(s.control(), [(a, control_share(false))]);
    }
}

/// 공유 소리 크기 4: 공유를 멈추지 않고 소리만 켜거나 끄고, 녹음이 도중에 멈춘다.
#[tokio::test]
async fn a_change_of_sound_is_told_once() {
    let mut s = Side::new();
    let a = s.connected("가");
    test_share(&s, false);
    s.e.on_share_changed(true, None);
    s.control();
    test_share(&s, true);
    s.e.on_share_changed(true, None);
    assert_eq!(s.control(), [(a, control_sound(true))]);
    s.e.on_share_changed(true, None);
    assert_eq!(s.control(), []);
    s.e.on_share_audio_problem("장치가 빠졌어요".into());
    assert_eq!(s.control(), [(a, control_sound(false))]);
    assert_eq!(s.log().len(), 1, "까닭은 나에게만 알린다");
    // 다시 공유하면 다시 켜진 것으로 알린다.
    test_share(&s, true);
    s.e.on_share_changed(true, None);
    assert_eq!(s.control(), [(a, control_sound(true))]);
}

/// 공유 소리 크기 4
#[tokio::test]
async fn a_friends_share_says_whether_it_has_sound() {
    let mut s = Side::new();
    let a = s.connected("가");
    let on = r#"RemoteShareSound { name: "가", on: true }"#;
    let off = r#"RemoteShareSound { name: "가", on: false }"#;
    let shares = r#"RemoteShare { name: "가", sharing: true }"#;
    s.hear(a, control_sound(false)).await;
    assert!(s.log().is_empty(), "공유하기 전에는 기억만 한다");
    s.hear(a, control_share(true)).await;
    assert_eq!(s.log(), [off, shares]);
    s.hear(a, control_sound(true)).await;
    assert_eq!(s.log(), [on]);
    // 옛 앱은 알려 주지 않는다. 앞 공유의 것을 이어 쓰지도 않는다.
    s.hear(a, control_share(false)).await;
    s.log();
    s.hear(a, control_share(true)).await;
    assert_eq!(s.log(), [shares]);
    s.hear(a, control_sound(false)).await;
    s.e.teardown(&a);
    s.log();
    s.session(a, true);
    s.hear(a, control_share(true)).await;
    assert_eq!(s.log(), [shares], "나갔다 온 사람도 새로 시작한다");
}

/// 공유 소리 크기 1
#[tokio::test]
async fn share_volume_stays_in_range() {
    let mut s = Side::new();
    assert_eq!(s.e.share_volume, 1.0);
    for (asked, got) in [
        (0.35, 0.35),
        (-1.0, 0.0),
        (9.0, 2.0),
        (f32::NAN, 2.0),
        (f32::INFINITY, 2.0),
        (0.0, 0.0),
    ] {
        s.e.set_share_volume(asked);
        assert_eq!(s.e.share_volume, got, "{asked}");
    }
}
