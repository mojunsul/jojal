//! 보내는 코덱이나 크기가 바뀌면 libwebrtc는 보내는 영상 줄을 새로 만든다. 그 순간 암호화를 마치고
//! 넘어가던 프레임이 있어도 프로그램이 꺼지지 않는지 본다 (이슈 #223, vendor/PATCHES.md).
//!
//! 순간이 아주 짧아서 고치지 않은 코드도 여러 번에 한 번만 걸린다. 그 순간을 일부러 늘려 확인한 방법은
//! PATCHES.md에 있다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::native::frame_cryptor::{
    EncryptionAlgorithm, FrameCryptor, KeyDerivationAlgorithm, KeyProvider, KeyProviderOptions,
};
use libwebrtc::peer_connection::{AnswerOptions, OfferOptions, PeerConnection};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use tokio::sync::mpsc;

const TRACKS: usize = 8;

/// 두 피어 연결을 잇는다. ICE 후보는 SDP를 다 주고받은 뒤 넘긴다.
async fn link(a: &PeerConnection, b: &PeerConnection) {
    let (to_b, mut for_b) = mpsc::unbounded_channel();
    a.on_ice_candidate(Some(Box::new(move |c| {
        let _ = to_b.send(c);
    })));
    let offer = a.create_offer(OfferOptions::default()).await.unwrap();
    a.set_local_description(offer.clone()).await.unwrap();
    b.set_remote_description(offer).await.unwrap();
    let answer = b.create_answer(AnswerOptions::default()).await.unwrap();
    b.set_local_description(answer.clone()).await.unwrap();
    a.set_remote_description(answer).await.unwrap();
    let b = b.clone();
    tokio::spawn(async move {
        while let Some(c) = for_b.recv().await {
            let _ = b.add_ice_candidate(c).await;
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_restart_while_frames_are_on_their_way() {
    let factory = PeerConnectionFactory::default();
    let pc = || {
        factory
            .create_peer_connection(RtcConfiguration::default())
            .unwrap()
    };
    let (a, b) = (pc(), pc());
    let keys = KeyProvider::new(KeyProviderOptions {
        shared_key: false,
        ratchet_window_size: 0,
        ratchet_salt: b"jojal-test".to_vec(),
        failure_tolerance: -1,
        key_ring_size: 16,
        key_derivation_algorithm: KeyDerivationAlgorithm::HKDF,
    });
    keys.set_key("sol".into(), 0, vec![7; 32]);
    let source = NativeVideoSource::new(
        VideoResolution {
            width: 160,
            height: 96,
        },
        false,
    );
    let sending: Vec<_> = (0..TRACKS)
        .map(|i| {
            let track = factory.create_video_track(&format!("v{i}"), source.clone());
            let sender = a
                .add_track(MediaStreamTrack::Video(track), &["jojal"])
                .unwrap();
            let cryptor = FrameCryptor::new_for_rtp_sender(
                &factory,
                "sol".into(),
                EncryptionAlgorithm::AesGcm,
                keys.clone(),
                sender.clone(),
            );
            cryptor.set_enabled(true);
            (sender, cryptor)
        })
        .collect();
    link(&a, &b).await;

    let stop = Arc::new(AtomicBool::new(false));
    let frames = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut n = 0i64;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                let mut buffer = I420Buffer::new(160, 96);
                buffer.data_mut().0.fill(n as u8);
                source.capture_frame(&VideoFrame {
                    rotation: VideoRotation::VideoRotation0,
                    timestamp_us: n * 5000,
                    frame_metadata: None,
                    buffer,
                });
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // 코덱을 바꿀 때마다 줄이 새로 생긴다.
    let number = |mime: &str| {
        let all = sending[0].0.parameters().codecs;
        let codec = all.iter().find(|c| c.mime_type.eq_ignore_ascii_case(mime));
        codec.unwrap().payload_type
    };
    let numbers = [number("video/VP8"), number("video/VP9")];
    for round in 0..60 {
        for (sender, _) in &sending {
            let mut params = sender.parameters();
            params.encodings[0].codec_payload_type = Some(numbers[round % 2]);
            sender.set_parameters(params).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    stop.store(true, Ordering::Relaxed);
    frames.join().unwrap();
    a.close();
    b.close();
}
