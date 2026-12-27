//! M5: 포워더가 받은 화면을 풀지 않고(공유한 사람의 키로 암호화된 그대로) 넘길 수 있는지.
//! 통화 엔진 없이 libwebrtc와 패치(vendor/PATCHES.md)만으로 확인한다.
//!
//! 솔(공유) → 민(포워더) → 하(시청자). 셋 다 이 프로세스 안의 피어 연결이고 시그널링 서버 없이
//! SDP를 바로 주고받는다.
//!
//! - 솔은 화면을 인코딩해 자기 키로 암호화해 민에게 보낸다.
//! - 민은 복호화 앞에서 암호문 프레임을 꺼내(패치한 webrtc-sys의 EncodedTap), 인코더 없이
//!   그대로 하에게 보낸다(libwebrtc의 PreEncoded 소스). 민도 원래대로 풀어서 본다.
//! - 하는 솔의 키로 풀어서 본다. 솔의 키가 없으면 하는 아무것도 못 본다 (민이 푼 것을 보낸 게 아니라는 증거).
//! - 하에게 키프레임이 필요하면 민이 솔에게 대신 요청한다(여기서는 함수 호출, 실제로는 제어 메시지).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::native::encoded_tap::{generate_key_frame, EncodedTap};
use libwebrtc::native::frame_cryptor::{
    EncryptionAlgorithm, FrameCryptor, KeyDerivationAlgorithm, KeyProvider, KeyProviderOptions,
};
use libwebrtc::peer_connection::{OfferOptions, PeerConnection};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::rtp_receiver::RtpReceiver;
use libwebrtc::rtp_sender::{RtpSender, VideoEncoderBackend};
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::video_frame::{
    EncodedFrameType, EncodedVideoCodec, EncodedVideoFrame, I420Buffer, VideoFrame, VideoRotation,
};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_stream::native::NativeVideoStream;
use libwebrtc::MediaType;
use tokio::sync::mpsc;

const W: u32 = 640;
const H: u32 = 360;
const SHARER: &str = "sol";

fn key_provider() -> KeyProvider {
    KeyProvider::new(KeyProviderOptions {
        shared_key: false,
        ratchet_window_size: 0,
        ratchet_salt: b"jojal-probe".to_vec(),
        failure_tolerance: -1,
        key_ring_size: 16,
        key_derivation_algorithm: KeyDerivationAlgorithm::HKDF,
    })
}

/// 두 피어 연결을 잇는다 (`a`가 제안). ICE 후보는 SDP를 다 주고받은 뒤 넘긴다.
async fn link(a: &PeerConnection, b: &PeerConnection) {
    let (to_b, mut for_b) = mpsc::unbounded_channel::<IceCandidate>();
    let (to_a, mut for_a) = mpsc::unbounded_channel::<IceCandidate>();
    a.on_ice_candidate(Some(Box::new(move |c| {
        let _ = to_b.send(c);
    })));
    b.on_ice_candidate(Some(Box::new(move |c| {
        let _ = to_a.send(c);
    })));
    let offer = a.create_offer(OfferOptions::default()).await.unwrap();
    a.set_local_description(offer.clone()).await.unwrap();
    let offer = SessionDescription::parse(&offer.to_string(), SdpType::Offer).unwrap();
    b.set_remote_description(offer).await.unwrap();
    let answer = b
        .create_answer(libwebrtc::peer_connection::AnswerOptions::default())
        .await
        .unwrap();
    b.set_local_description(answer.clone()).await.unwrap();
    let answer = SessionDescription::parse(&answer.to_string(), SdpType::Answer).unwrap();
    a.set_remote_description(answer).await.unwrap();
    let (a2, b2) = (a.clone(), b.clone());
    tokio::spawn(async move {
        while let Some(c) = for_b.recv().await {
            let _ = b2.add_ice_candidate(c).await;
        }
    });
    tokio::spawn(async move {
        while let Some(c) = for_a.recv().await {
            let _ = a2.add_ice_candidate(c).await;
        }
    });
}

/// 받을 수 있는 영상 코덱 중 `mime`(예: "video/VP8")을 맨 앞으로.
fn prefer(pc: &PeerConnection, factory: &PeerConnectionFactory, sender: &RtpSender, mime: &str) {
    let mut codecs = factory
        .get_rtp_receiver_capabilities(MediaType::Video)
        .codecs;
    codecs.sort_by_key(|c| !c.mime_type.eq_ignore_ascii_case(mime));
    let id = sender.track().unwrap().id();
    let t = pc
        .transceivers()
        .into_iter()
        .find(|t| t.sender().track().is_some_and(|tr| tr.id() == id))
        .unwrap();
    t.set_codec_preferences(codecs).unwrap();
}

/// 원격 영상 트랙의 받는 쪽(receiver)을 기다린다.
fn on_video(pc: &PeerConnection) -> mpsc::UnboundedReceiver<(RtpReceiver, MediaStreamTrack)> {
    let (tx, rx) = mpsc::unbounded_channel();
    pc.on_track(Some(Box::new(move |ev| {
        if matches!(ev.track, MediaStreamTrack::Video(_)) {
            let _ = tx.send((ev.receiver, ev.track));
        }
    })));
    rx
}

/// 디코딩된 프레임 수를 센다.
fn count_frames(track: MediaStreamTrack) -> Arc<AtomicUsize> {
    let n = Arc::new(AtomicUsize::new(0));
    let MediaStreamTrack::Video(video) = track else {
        panic!("영상 트랙이 아님")
    };
    let c = n.clone();
    tokio::spawn(async move {
        let mut stream = NativeVideoStream::new(video);
        while stream.next().await.is_some() {
            c.fetch_add(1, Ordering::Relaxed);
        }
    });
    n
}

struct Outcome {
    /// 민이 꺼낸 프레임 수
    tapped: usize,
    /// 민이 풀어서 본 프레임 수
    forwarder_saw: usize,
    /// 하가 본 프레임 수
    viewer_saw: usize,
    /// 민이 솔에게 대신 요청한 키프레임 수
    keyframe_requests: u64,
}

async fn run(codec: EncodedVideoCodec, mime: &str, viewer_has_key: bool) -> Outcome {
    let factory = PeerConnectionFactory::default();
    let sol_key = [7u8; 32].to_vec();
    let config = RtcConfiguration::default;
    let sol_to_min = factory.create_peer_connection(config()).unwrap();
    let min_from_sol = factory.create_peer_connection(config()).unwrap();
    let min_to_ha = factory.create_peer_connection(config()).unwrap();
    let ha_from_min = factory.create_peer_connection(config()).unwrap();

    // 솔: 화면을 인코딩하고 자기 키로 암호화해 보낸다.
    let sol_keys = key_provider();
    sol_keys.set_key(SHARER.into(), 0, sol_key.clone());
    let source = NativeVideoSource::new(
        VideoResolution {
            width: W,
            height: H,
        },
        true,
    );
    let track = factory.create_video_track("screen", source.clone());
    let sol_sender = sol_to_min
        .add_track(MediaStreamTrack::Video(track), &["jojal"])
        .unwrap();
    prefer(&sol_to_min, &factory, &sol_sender, mime);
    let sol_cryptor = FrameCryptor::new_for_rtp_sender(
        &factory,
        SHARER.into(),
        EncryptionAlgorithm::AesGcm,
        sol_keys,
        sol_sender.clone(),
    );
    sol_cryptor.set_key_index(0);
    sol_cryptor.set_enabled(true);

    // 민 → 하: 인코더 없이 받은 그대로 보내는 트랙.
    let forward_source = NativeVideoSource::new_encoded(VideoResolution {
        width: W,
        height: H,
    });
    let forward_track = factory.create_video_track("forwarded", forward_source.clone());
    let min_sender = min_to_ha
        .add_track(MediaStreamTrack::Video(forward_track), &["jojal"])
        .unwrap();
    min_sender.set_video_encoder_backend(VideoEncoderBackend::PreEncoded);
    prefer(&min_to_ha, &factory, &min_sender, mime);

    let mut min_tracks = on_video(&min_from_sol);
    let mut ha_tracks = on_video(&ha_from_min);
    link(&sol_to_min, &min_from_sol).await;
    link(&min_to_ha, &ha_from_min).await;

    // 민: 솔의 키로 풀어서 보고, 풀기 전 암호문은 꺼내서 하에게 넘긴다.
    let (receiver, track) = tokio::time::timeout(Duration::from_secs(10), min_tracks.recv())
        .await
        .expect("민이 솔의 트랙을 받지 못함")
        .unwrap();
    let forwarder_saw = count_frames(track);
    let min_keys = key_provider();
    min_keys.set_key(SHARER.into(), 0, sol_key.clone());
    let min_cryptor = FrameCryptor::new_for_rtp_receiver(
        &factory,
        SHARER.into(),
        EncryptionAlgorithm::AesGcm,
        min_keys,
        receiver,
    );
    min_cryptor.set_enabled(true);
    let tapped = Arc::new(AtomicUsize::new(0));
    // 하가 키프레임을 원하는데 아직 키프레임이 안 왔으면 넘기지 않는다 (디코더가 못 풀 프레임).
    let waiting_key = Arc::new(Mutex::new(true));
    let tap = {
        let tapped = tapped.clone();
        let forward_source = forward_source.clone();
        let waiting_key = waiting_key.clone();
        EncodedTap::new(move |info, data| {
            // 이 콜백은 libwebrtc 스레드에서 불리므로 여기서 패닉하면 안 된다. 다른 코덱이면 세지 않는다.
            if info.codec != Some(codec) {
                return;
            }
            tapped.fetch_add(1, Ordering::Relaxed);
            let mut waiting = waiting_key.lock().unwrap();
            if *waiting && !info.keyframe {
                return;
            }
            *waiting = false;
            forward_source.capture_encoded_frame(&EncodedVideoFrame {
                codec,
                payload: data,
                timestamp_us: info.rtp_timestamp as i64 * 1000 / 90,
                frame_type: if info.keyframe {
                    EncodedFrameType::Key
                } else {
                    EncodedFrameType::Delta
                },
                resolution: VideoResolution {
                    width: if info.width > 0 { info.width } else { W },
                    height: if info.height > 0 { info.height } else { H },
                },
                frame_metadata: None,
            });
        })
    };
    assert!(
        tap.attach(&min_cryptor),
        "받는 쪽 FrameCryptor에 탭을 끼우지 못함"
    );

    // 하: 솔의 키로 푼다 (키가 없는 경우도 시험).
    let (receiver, track) = tokio::time::timeout(Duration::from_secs(10), ha_tracks.recv())
        .await
        .expect("하가 민의 트랙을 받지 못함")
        .unwrap();
    let viewer_saw = count_frames(track);
    let ha_keys = key_provider();
    ha_keys.set_key(
        SHARER.into(),
        0,
        if viewer_has_key {
            sol_key.clone()
        } else {
            [9u8; 32].to_vec()
        },
    );
    let ha_cryptor = FrameCryptor::new_for_rtp_receiver(
        &factory,
        SHARER.into(),
        EncryptionAlgorithm::AesGcm,
        ha_keys,
        receiver,
    );
    ha_cryptor.set_enabled(true);

    // 솔이 6초 동안 움직이는 화면을 보낸다. 민은 하의 키프레임 요청을 솔에게 넘긴다.
    let keyframe_requests = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let relay_keyframes = {
        let forward_source = forward_source.clone();
        let sol_sender = sol_sender.clone();
        let requests = keyframe_requests.clone();
        let waiting_key = waiting_key.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                if forward_source.take_keyframe_request() {
                    *waiting_key.lock().unwrap() = true;
                    generate_key_frame(&sol_sender);
                    requests.fetch_add(1, Ordering::Relaxed);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let mut tick = tokio::time::interval(Duration::from_millis(66));
    for i in 0..90u32 {
        tick.tick().await;
        let mut buf = I420Buffer::new(W, H);
        let (sy, _, _) = buf.strides();
        let (y, u, v) = buf.data_mut();
        for row in 0..H {
            for col in 0..W {
                y[(row * sy + col) as usize] = ((col + row + i * 8) % 256) as u8;
            }
        }
        u.fill(128);
        v.fill(((i * 3) % 256) as u8);
        source.capture_frame(&VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: i as i64 * 66_000,
            frame_metadata: None,
            buffer: buf,
        });
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    stop.store(true, Ordering::Relaxed);
    let _ = relay_keyframes.await;

    let out = Outcome {
        tapped: tapped.load(Ordering::Relaxed),
        forwarder_saw: forwarder_saw.load(Ordering::Relaxed),
        viewer_saw: viewer_saw.load(Ordering::Relaxed),
        keyframe_requests: keyframe_requests.load(Ordering::Relaxed),
    };
    eprintln!(
        "{mime} 하의 키 {viewer_has_key}: 민이 꺼냄 {}, 민이 봄 {}, 하가 봄 {}, 키프레임 대신 요청 {}",
        out.tapped, out.forwarder_saw, out.viewer_saw, out.keyframe_requests
    );
    for pc in [sol_to_min, min_from_sol, min_to_ha, ha_from_min] {
        pc.close();
    }
    drop((sol_cryptor, min_cryptor, ha_cryptor, tap));
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vp8_ciphertext_is_forwarded_without_decrypting() {
    let ok = run(EncodedVideoCodec::VP8, "video/VP8", true).await;
    assert!(ok.tapped >= 40, "민이 꺼낸 프레임이 적음: {}", ok.tapped);
    assert!(
        ok.forwarder_saw >= 40,
        "민이 풀어서 본 프레임이 적음: {}",
        ok.forwarder_saw
    );
    assert!(
        ok.viewer_saw >= 30,
        "하가 본 프레임이 적음: {}",
        ok.viewer_saw
    );

    let no_key = run(EncodedVideoCodec::VP8, "video/VP8", false).await;
    assert!(no_key.tapped >= 40);
    assert_eq!(no_key.viewer_saw, 0, "솔의 키 없이도 하가 화면을 봄");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h264_ciphertext_is_forwarded_without_decrypting() {
    if !jojal_core::quality::encoder_info().has("H264") {
        eprintln!("이 컴퓨터에는 H264 인코더가 없어 건너뜀");
        return;
    }
    let ok = run(EncodedVideoCodec::H264, "video/H264", true).await;
    assert!(ok.tapped >= 40, "민이 꺼낸 프레임이 적음: {}", ok.tapped);
    assert!(
        ok.forwarder_saw >= 40,
        "민이 풀어서 본 프레임이 적음: {}",
        ok.forwarder_saw
    );
    assert!(
        ok.viewer_saw >= 30,
        "하가 본 프레임이 적음: {}",
        ok.viewer_saw
    );

    let no_key = run(EncodedVideoCodec::H264, "video/H264", false).await;
    assert_eq!(no_key.viewer_saw, 0, "솔의 키 없이도 하가 화면을 봄");
}
