//! 카메라를 누구에게 얼마나 크게 보낼지 (#198). 실제로 얼굴이 오가는 것은
//! `crates/core/tests/camera.rs`가 본다.

use super::*;
use crate::camera::plan::{Sending, DEFAULT_VIEW};
use crate::camera::CameraTarget;

fn camera(width: u32, height: u32) -> Camera {
    let target = CameraTarget::Pattern {
        width,
        height,
        person: 0,
    };
    Camera::open(target, |_| {}, |_| {}).unwrap()
}

fn control_camera(on: bool) -> ControlMessage {
    ControlMessage::Camera { on }
}

fn want(height: u32) -> ControlMessage {
    ControlMessage::CameraWant { height }
}

impl Side {
    fn turn_camera_on(&mut self, width: u32, height: u32) {
        self.e.camera.start(camera(width, height), |_, _| {});
        self.e.on_camera_on();
    }

    /// 이 친구에게 보내는 카메라: 세로 크기를 몇 분의 1로, 최대 비트레이트. 보내지 않으면 `None`.
    fn face_to(&mut self, k: &PublicKey) -> Option<(f64, u64)> {
        let sender = self.s(k).camera_sender.as_ref().expect("카메라 자리");
        let e = sender.parameters().encodings[0].clone();
        e.active
            .then(|| (e.scale_resolution_down_by.unwrap(), e.max_bitrate.unwrap()))
    }

    fn told(&mut self) -> Vec<ControlMessage> {
        self.control().into_iter().map(|(_, m)| m).collect()
    }
}

/// 협상을 마친 `나`(키가 가장 작다)와 친구 `N`명.
async fn meet<const N: usize>() -> (Side, [PublicKey; N]) {
    let mut ids: Vec<_> = (0..=N).map(|_| Identity::generate().unwrap()).collect();
    ids.sort_by_key(|i| i.public_key());
    let mut ids = ids.into_iter();
    let mut me = Side::with(ids.next().unwrap(), config());
    let mut friends = Vec::new();
    for (i, id) in ids.enumerate() {
        let mut friend = Side::with(id, config());
        negotiate(&mut me, &mut friend, ("나", &format!("친구{i}"))).await;
        friends.push(friend.e.me);
    }
    me.events();
    me.control();
    (me, friends.try_into().unwrap())
}

#[tokio::test]
async fn the_handle_holds_the_camera() {
    let (h, mut rx) = handle();
    h.stop_camera();
    assert!(rx.try_recv().is_err(), "꺼져 있으면 알릴 것도 없다");
    assert!(!h.is_camera_on());
    h.start_camera(camera(640, 360)).unwrap();
    assert!(h.is_camera_on());
    assert!(matches!(rx.try_recv(), Ok(Command::CameraOn)));
    assert_eq!(h.camera.size(), Some((640, 360)));
    h.start_camera(camera(320, 180)).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Command::CameraOn)));
    assert_eq!(h.camera.size(), Some((320, 180)), "새로 켠 것으로 바뀐다");
    h.stop_camera();
    assert!(!h.is_camera_on() && h.camera.size().is_none());
    assert!(matches!(rx.try_recv(), Ok(Command::CameraOff)));

    let k = key();
    h.set_camera_view(k, 300);
    assert!(matches!(rx.try_recv(), Ok(Command::CameraView(x, 360)) if x == k));

    // 끊으면 엔진이 마무리하는 동안 기다리지 않고 바로 꺼진다
    h.start_camera(camera(320, 180)).unwrap();
    let local = h.camera.clone();
    let mut h = h;
    h.task = Some(tokio::spawn(async move {
        while !matches!(rx.recv().await, Some(Command::HangUp)) {}
        assert!(!local.is_on());
    }));
    let (done, was_off) = tokio::sync::oneshot::channel();
    let task = h.task.take().unwrap();
    h.task = Some(tokio::spawn(async move {
        let _ = done.send(task.await.is_ok());
    }));
    h.hang_up().await;
    assert!(was_off.await.unwrap(), "끊으면 카메라도 꺼진다");
    let (h, _rx) = handle();
    h.start_camera(camera(320, 180)).unwrap();
    let local = h.camera.clone();
    drop(h);
    assert!(!local.is_on(), "손잡이를 버려도 꺼진다");
}

#[tokio::test]
async fn a_camera_that_stops_by_itself_is_told_apart_from_the_next_one() {
    let (mut me, [a]) = meet().await;
    me.turn_camera_on(640, 360);
    me.turn_camera_on(640, 360);
    me.control();
    // 바꾸기 전에 쓰던 카메라의 늦은 알림
    me.e.on_camera_failed(1, CameraProblem::Unplugged);
    assert!(me.e.camera.is_on() && me.control().is_empty() && me.log().is_empty());
    me.e.on_camera_failed(2, CameraProblem::Unplugged);
    assert!(!me.e.camera.is_on());
    assert_eq!(me.control(), [(a, control_camera(false))]);
    assert_eq!(me.log(), ["CameraStopped { problem: Some(Unplugged) }"]);
}

/// 켜자마자 뽑히면, 켰다는 명령보다 멈췄다는 알림이 먼저 엔진에 닿을 수 있다.
#[tokio::test]
async fn a_camera_that_is_already_gone_is_never_announced() {
    let (mut me, [a]) = meet().await;
    me.hear(a, want(360)).await;
    me.e.camera.start(camera(640, 360), |_, _| {});
    me.e.on_camera_failed(1, CameraProblem::Unplugged);
    assert_eq!(me.log(), ["CameraStopped { problem: Some(Unplugged) }"]);
    me.e.on_camera_on();
    assert!(me.control().is_empty() && !me.e.camera_on);
    assert_eq!(me.face_to(&a), None);
}

#[tokio::test]
async fn both_sides_have_a_place_for_a_camera_and_nothing_goes_out_yet() {
    let (mut a, mut b) = pair_with(config(), config()).await;
    let (ka, kb) = (a.e.me, b.e.me);
    for (s, k) in [(&mut a, kb), (&mut b, ka)] {
        assert_eq!(s.face_to(&k), None);
        let session = s.s(&k);
        // 암호화를 바꿔 끼우는 자리(포워딩)는 카메라가 아니라 화면이어야 한다
        let tracks: Vec<_> = session.pc.transceivers();
        let screen = session.video_sender_cryptor.unwrap();
        assert_eq!(
            tracks[screen].sender().track().unwrap().id(),
            "jojal-screen"
        );
        let (index, _) = session.video_receiver.as_ref().unwrap();
        assert_eq!(*index, screen);
        let face = session.camera_mid.as_ref().unwrap();
        assert_ne!(tracks[screen].mid().as_ref(), Some(face));
        assert!(tracks.iter().any(|t| t.mid().as_ref() == Some(face)));
        // 받는 자리는 하나씩 넘긴다
        let mut kinds = vec![];
        while let Ok((_, ev)) = s.pc.try_recv() {
            if let PcEvent::Track { .. } = ev {
                s.e.on_pc_event(k, ev).await;
            }
        }
        for ev in s.events() {
            match ev {
                CallEvent::RemoteVideo { .. } => kinds.push("screen"),
                CallEvent::RemoteCameraVideo { .. } => kinds.push("camera"),
                _ => {}
            }
        }
        assert_eq!(kinds, ["screen", "camera"]);
        let sdp = s.s(&k).pc.current_local_description().unwrap();
        assert_eq!(clashing_formats(&sdp.to_string()), [""; 0]);
        let again =
            s.e.factory
                .create_video_track("x", s.e.share.pictures.outlet().source());
        s.e.on_remote_camera_track(k, again);
        assert!(s.log().is_empty(), "연결마다 한 번만 넘긴다");
    }
}

/// 영상 자리마다 다른 형식으로 적힌 코덱 번호들. 한 연결 안에서는 번호 하나가 한 형식이어야 한다.
fn clashing_formats(sdp: &str) -> Vec<String> {
    let (mut seen, mut clashing) = (HashMap::new(), vec![]);
    for section in sdp.split("m=").filter(|s| s.starts_with("video ")) {
        for line in section.lines() {
            let format = ["a=rtpmap:", "a=fmtp:"].iter().find_map(|kind| {
                let (number, format) = line.strip_prefix(kind)?.split_once(' ')?;
                Some(((*kind, number), format.trim()))
            });
            let Some((key, format)) = format else {
                continue;
            };
            if *seen.entry(key).or_insert(format) != format {
                clashing.push(line.trim().to_owned());
            }
        }
    }
    clashing
}

#[test]
fn a_number_with_two_formats_is_found() {
    // Mac에서 실제로 나왔던 것
    let video = |level: &str| {
        format!("m=video 9 X 98\r\na=rtpmap:98 H264/90000\r\na=fmtp:98 profile-level-id=42e0{level}\r\n")
    };
    assert_eq!(clashing_formats(&(video("34") + &video("34"))), [""; 0]);
    assert_eq!(
        clashing_formats(&(video("34") + &video("1f"))),
        ["a=fmtp:98 profile-level-id=42e01f"]
    );
}

/// 카메라가 생기기 전의 앱은 영상 자리를 하나만 제안한다.
#[tokio::test]
async fn an_old_app_is_called_without_a_camera() {
    let mut s = Side::new();
    let factory = PeerConnectionFactory::default();
    let pc = factory
        .create_peer_connection(RtcConfiguration::default())
        .unwrap();
    let audio = NativeAudioSource::new(Default::default(), AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, 100);
    let share = LocalShare::new();
    for (track, stream) in [
        (
            MediaStreamTrack::Audio(factory.create_audio_track("jojal-audio", audio)),
            "jojal",
        ),
        (
            MediaStreamTrack::Video(
                factory.create_video_track("jojal-screen", share.pictures.outlet().source()),
            ),
            "jojal",
        ),
        (
            MediaStreamTrack::Audio(
                factory.create_audio_track(SHARE_AUDIO_TRACK, share.audio_source.clone()),
            ),
            SHARE_AUDIO_STREAM,
        ),
    ] {
        pc.add_track(track, &[stream]).unwrap();
    }
    let offer = pc.create_offer(OfferOptions::default()).await.unwrap();
    // 제안을 받는 쪽이 되도록 나보다 작은 키의 친구를 고른다
    let old = std::iter::repeat_with(key).find(|k| *k < s.e.me).unwrap();
    s.friend_with("옛", old);
    s.e.on_signaling(SignalingEvent::Signal {
        from: old,
        session: "s".into(),
        body: SignalBody::Offer {
            sdp: offer.to_string(),
            prefer: None,
        },
    })
    .await;
    assert!(s.s(&old).video_sender.is_some() && s.s(&old).camera_sender.is_none());
    let answer = s
        .signals()
        .into_iter()
        .any(|m| matches!(m.body, SignalBody::Answer { .. }));
    assert!(answer, "통화는 이어진다: {:?}", s.log());
    s.s(&old).connected = true;
    s.turn_camera_on(640, 360);
    s.hear(old, want(360)).await;
    assert_eq!(s.e.camera_bps(&old), 0);
}

#[tokio::test]
async fn friends_hear_when_the_camera_turns_on_and_off() {
    let (mut me, [a, b]) = meet().await;
    me.turn_camera_on(1280, 720);
    let mut told = me.control();
    told.sort_by_key(|(k, _)| *k);
    assert_eq!(told, [(a, control_camera(true)), (b, control_camera(true))]);
    // 나중에 이어진 친구도 안다
    me.e.on_pc_event(b, PcEvent::ControlOpen).await;
    assert!(me.told().contains(&control_camera(true)));

    me.e.camera.stop();
    me.e.on_camera_off(None);
    assert_eq!(me.told(), [control_camera(false), control_camera(false)]);
    assert_eq!(me.log(), ["CameraStopped { problem: None }"]);
    me.e.on_camera_off(None);
    assert!(me.told().is_empty(), "친구에게는 한 번만 알린다");
    me.e.on_pc_event(b, PcEvent::ControlOpen).await;
    assert!(!me
        .told()
        .iter()
        .any(|m| matches!(m, ControlMessage::Camera { .. })));
}

#[tokio::test]
async fn a_face_goes_only_to_those_who_ask_and_as_large_as_they_ask() {
    let (mut me, [a, b]) = meet().await;
    me.hear(a, want(360)).await;
    assert_eq!(me.face_to(&a), None, "켜기 전에는 보내지 않는다");
    me.turn_camera_on(1280, 720);
    assert_eq!(me.face_to(&a), Some((2.0, 800_000)));
    assert_eq!(me.face_to(&b), None, "부탁하지 않은 친구에게는 가지 않는다");
    me.hear(b, want(720)).await;
    assert_eq!(me.face_to(&b), Some((1.0, 2_500_000)));
    me.hear(a, want(180)).await;
    assert_eq!(me.face_to(&a), Some((4.0, 150_000)));
    me.hear(a, want(u32::MAX)).await;
    assert_eq!(me.face_to(&a), Some((1.0, 2_500_000)));
    me.hear(a, want(0)).await;
    assert_eq!(me.face_to(&a), None, "보지 않으면 멈춘다");
    assert_eq!(me.e.camera_bps(&a), 0);
    assert_eq!(me.e.camera_bps(&b), 2_500_000);

    // 작은 카메라는 키우지 않는다
    me.turn_camera_on(640, 480);
    me.hear(b, want(180)).await;
    me.hear(b, want(720)).await;
    assert_eq!(me.face_to(&b), Some((1.0, 2_500_000)));
    me.hear(b, want(360)).await;
    let (scale, _) = me.face_to(&b).unwrap();
    assert!((scale - 480.0 / 360.0).abs() < 1e-9, "{scale}");

    me.e.camera.stop();
    me.e.on_camera_off(None);
    assert_eq!(me.face_to(&b), None);
}

#[tokio::test]
async fn a_face_is_sent_at_30_frames_with_a_light_codec() {
    let (mut me, [a]) = meet().await;
    let codec = move |me: &mut Side| {
        let p = me.s(&a).camera_sender.as_ref().unwrap().parameters();
        let e = p.encodings[0].clone();
        assert_eq!(e.max_framerate, Some(30.0));
        let codec = p
            .codecs
            .iter()
            .find(|c| Some(c.payload_type) == e.codec_payload_type);
        codec.expect("코덱을 정해 둔다").mime_type.to_lowercase()
    };
    me.e.encoders.hardware.clear();
    me.turn_camera_on(1280, 720);
    me.hear(a, want(360)).await;
    assert_eq!(codec(&mut me), "video/vp8");
    me.e.encoders.hardware = vec!["H264".into()];
    me.hear(a, want(720)).await;
    assert_eq!(codec(&mut me), "video/h264");
}

#[tokio::test]
async fn more_viewers_share_the_same_total() {
    let (mut me, friends) = meet::<5>().await;
    me.turn_camera_on(1280, 720);
    for k in friends {
        me.hear(k, want(720)).await;
    }
    for k in friends {
        assert_eq!(
            me.face_to(&k),
            Some((1.0, 2_000_000)),
            "먼저 부탁한 사람도 줄인다"
        );
    }
    // 한 명이 보지 않거나 나가면 다시 커진다
    me.hear(friends[4], want(0)).await;
    assert_eq!(me.face_to(&friends[0]), Some((1.0, 2_500_000)));
    me.hear(friends[4], want(720)).await;
    me.e.teardown(&friends[4]);
    for k in &friends[..4] {
        assert_eq!(me.face_to(k), Some((1.0, 2_500_000)));
    }
}

#[tokio::test]
async fn sharing_a_screen_comes_before_the_face() {
    let (mut me, [a]) = meet().await;
    me.turn_camera_on(1280, 720);
    me.hear(a, want(720)).await;
    me.e.on_share_changed(true, None);
    assert_eq!(me.face_to(&a), Some((2.0, 500_000)));
    me.e.on_camera_room(a, 2e6);
    assert_eq!(me.face_to(&a), Some((4.0, 150_000)));
    me.e.on_camera_room(a, 3e6);
    assert_eq!(me.face_to(&a), Some((4.0, 150_000)));
    me.e.on_camera_room(a, 9e6);
    assert_eq!(me.face_to(&a), Some((2.0, 500_000)));
    me.e.on_camera_room(a, 2e6);
    me.e.on_share_changed(false, None);
    assert_eq!(me.face_to(&a), Some((1.0, 2_500_000)));
    me.e.on_share_changed(true, None);
    assert_eq!(
        me.face_to(&a),
        Some((2.0, 500_000)),
        "여유는 공유마다 새로 본다"
    );
}

#[tokio::test]
async fn the_picture_steps_count_without_the_face() {
    let (mut a, _b, kb) = sharing_pair().await;
    a.turn_camera_on(1280, 720);
    a.hear(kb, want(360)).await;
    a.control();
    // 여유 3Mbps면 화면만 보낼 때는 720p(2.67Mbps)지만, 얼굴(0.5Mbps)도 가면 540p
    feed(&mut a, kb, Instant::now(), 0, 6, &weak_link());
    assert!(a.told().contains(&lowered(Some(540))));
}

#[tokio::test]
async fn low_room_while_sharing_reaches_the_camera() {
    let (mut a, _b, kb) = sharing_pair().await;
    a.turn_camera_on(1280, 720);
    a.hear(kb, want(360)).await;
    let mut link = weak_link();
    link.available_outgoing_bps = Some(1.2e6);
    feed(&mut a, kb, Instant::now(), 0, 1, &link);
    assert_eq!(a.face_to(&kb), Some((4.0, 150_000)));
    // 화면을 선명하게만 보내도 얼굴은 비켜 준다
    a.e.on_camera_room(kb, 9e6);
    a.e.share_settings.quality = ShareQuality::Sharp;
    feed(&mut a, kb, Instant::now(), 0, 1, &link);
    assert_eq!(a.face_to(&kb), Some((4.0, 150_000)));
}

/// 두 사람에게 공유하는데 업로드가 모자라 한 사람에게 대신 보내 달라고 하는지.
async fn asks_for_help(faces: bool) -> bool {
    let (mut s, a, b) = sharer(Some(8)).await;
    for k in [a, b] {
        let sending = Sending {
            height: 360,
            max_bps: 1_500_000,
        };
        s.s(&k).camera_sending = faces.then_some((Some(sending), (1280, 720)));
    }
    s.hear(a, uplink(20, UplinkBasis::Measured)).await;
    let forwarder =
        s.e.planner
            .current()
            .and_then(|(_, p)| p.forwarder().copied());
    forwarder == Some(a)
}

#[tokio::test]
async fn forwarding_is_planned_without_the_face() {
    // 업로드 8Mbps면 3Mbps 화면 두 줄을 직접 보내지만, 얼굴 3Mbps가 함께 가면 모자란다
    assert!(!asks_for_help(false).await);
    assert!(asks_for_help(true).await);
}

#[tokio::test]
async fn the_home_server_gets_a_small_face() {
    let (mut me, [a]) = meet().await;
    me.turn_camera_on(1280, 720);
    me.hear(a, want(720)).await;
    me.e.on_route_changed(a, true);
    assert_eq!(me.face_to(&a), Some((2.0, 500_000)));
    me.e.on_route_changed(a, false);
    assert_eq!(me.face_to(&a), Some((1.0, 2_500_000)));
}

#[tokio::test]
async fn i_ask_for_the_size_i_draw() {
    let (mut me, [a, b]) = meet().await;
    me.e.on_camera_view(a, 720);
    assert!(
        me.control().is_empty(),
        "친구가 켜기 전에는 부탁하지 않는다"
    );
    me.hear(a, control_camera(true)).await;
    me.hear(b, control_camera(true)).await;
    assert_eq!(me.control(), [(a, want(720)), (b, want(DEFAULT_VIEW))]);
    assert_eq!(
        me.log(),
        [
            r#"RemoteCamera { name: "친구0", on: true }"#,
            r#"RemoteCamera { name: "친구1", on: true }"#
        ]
    );
    me.e.on_camera_view(a, 720);
    assert!(me.control().is_empty(), "같은 크기를 또 부탁하지 않는다");
    me.e.on_camera_view(a, 180);
    me.e.on_camera_view(b, 0);
    assert_eq!(me.control(), [(a, want(180)), (b, want(0))]);

    // 끈 동안 바뀐 크기는 다시 켤 때 부탁한다
    me.hear(a, control_camera(false)).await;
    assert_eq!(me.log(), [r#"RemoteCamera { name: "친구0", on: false }"#]);
    me.e.on_camera_view(a, 540);
    assert!(me.control().is_empty());
    me.hear(a, control_camera(true)).await;
    assert_eq!(me.control(), [(a, want(540))]);
    me.log();
    // 같은 알림이 또 오면 알리지 않는다
    me.hear(a, control_camera(true)).await;
    assert!(me.log().is_empty());
}

#[tokio::test]
async fn a_friend_who_left_starts_over() {
    let (mut me, [a]) = meet().await;
    me.hear(a, control_camera(true)).await;
    me.e.on_camera_view(a, 540);
    me.e.teardown(&a);
    assert!(me.e.remote_camera.is_empty());
    me.session(a, true);
    me.log();
    me.control();
    me.e.on_camera_view(a, 720);
    assert!(me.control().is_empty(), "다시 켰다고 알려 주기 전");
    me.hear(a, control_camera(true)).await;
    assert_eq!(me.control(), [(a, want(720))], "정해 둔 크기는 잊지 않는다");
    assert_eq!(me.log(), [r#"RemoteCamera { name: "친구0", on: true }"#]);
}

#[test]
fn camera_place_is_read_from_the_offer() {
    let line = |kind: &str| format!("m={kind} 9 UDP/TLS/RTP/SAVPF 96\r\na=mid:x\r\n");
    let sdp = |kinds: &[&str]| kinds.iter().map(|k| line(k)).collect::<String>();
    assert!(!camera::offers_camera(&sdp(&["audio", "video", "audio"])));
    assert!(camera::offers_camera(&sdp(&[
        "audio", "video", "audio", "video"
    ])));
    assert!(!camera::offers_camera("a=m=video m=video"));
}

/// 소리만 오가던 연결은 혼잡 제어의 추정이 낮아서, 그대로 두면 얼굴이 20초쯤 흐리다.
#[tokio::test]
async fn a_new_face_starts_at_a_good_bitrate() {
    let (mut me, [a, b]) = meet().await;
    let starts = |me: &mut Side| std::mem::take(&mut *me.e.camera_starts.lock().unwrap());
    me.turn_camera_on(1280, 720);
    assert!(
        starts(&mut me).is_empty(),
        "보내지 않는 연결은 건드리지 않는다"
    );
    me.hear(a, want(360)).await;
    assert_eq!(starts(&mut me), [(a, 500_000)]);
    assert!(me.e.start_floor.pending(), "잠깐 뒤에 바닥을 푼다");
    // 잰 업로드가 없으면 1Mbps부터 (화면 공유와 같다)
    me.hear(a, want(720)).await;
    assert_eq!(starts(&mut me), [(a, 1_000_000)]);
    me.hear(a, want(360)).await;
    assert!(starts(&mut me).is_empty(), "줄일 때는 그대로");
    me.hear(b, want(180)).await;
    assert_eq!(starts(&mut me), [(b, 150_000)]);
    me.hear(b, want(540)).await;
    assert_eq!(starts(&mut me), [(b, 900_000)]);
    me.hear(b, want(180)).await;
    // 업로드를 알면 보는 사람과 나눈 몫만큼 바로 올린다
    me.e.uplink = UplinkMeter::new(Some(4_000_000));
    me.hear(a, want(720)).await;
    assert_eq!(starts(&mut me), [(a, 2_000_000)]);
    me.hear(a, want(360)).await;
    me.e.uplink = UplinkMeter::new(Some(20_000_000));
    me.hear(a, want(720)).await;
    assert_eq!(starts(&mut me), [(a, 2_500_000)]);
    // 화면을 공유하는 동안에는 화면이 정한 대로
    me.e.on_share_changed(true, None);
    me.hear(b, want(360)).await;
    assert!(starts(&mut me).is_empty());
}

#[tokio::test]
async fn a_full_call_starts_gently() {
    let (mut me, friends) = meet::<7>().await;
    me.turn_camera_on(1280, 720);
    for k in friends {
        me.hear(k, want(720)).await;
    }
    let starts = me.e.camera_starts.lock().unwrap().clone();
    // 처음에는 모두 합쳐 6Mbps까지만 건다
    assert_eq!(starts.last(), Some(&(friends[6], 857_142)));
}
